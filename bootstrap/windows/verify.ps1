# Run each order in a separate GitHub-hosted Windows job. HKCU is shared
# even when LOCALAPPDATA is redirected.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Rust', 'Node')][string]$First,
    [Parameter(Mandatory)][string]$RunnerEnvironment
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (!$IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or
    $RunnerEnvironment -ne 'github-hosted' -or !$env:RUNNER_TEMP) {
    throw 'Use a disposable GitHub-hosted Windows runner'
}

Set-Location $PSScriptRoot
$pin = Select-String -Path ../../chezmoi/.chezmoitemplates/mise.toml -Pattern '^rust = "([^"]+)"$'
$version = $pin.Matches[0].Groups[1].Value
rustup toolchain install $version --profile minimal
$env:RUSTUP_TOOLCHAIN = $version
$arch = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
$hostTriple = @{ X64 = 'x86_64-pc-windows-msvc'; Arm64 = 'aarch64-pc-windows-msvc' }[$arch]
if (!$hostTriple -or (rustc -vV) -notcontains "host: $hostTriple") {
    throw 'Run with the native MSVC Rust toolchain'
}
cargo test --locked
cargo build --release --locked --target $hostTriple
$exe = (Resolve-Path "target/$hostTriple/release/dotfiles-windows.exe").Path

$key = 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Fonts'
$label = 'OpenMono Nerd Regular (TrueType)'
$fragmentPath = 'Microsoft\Windows Terminal\Fragments\Dotfiles\terminal.json'
$fontPath = 'Microsoft\Windows\Fonts'
$fragment = Join-Path $env:LOCALAPPDATA $fragmentPath
$directory = Join-Path $env:LOCALAPPDATA $fontPath
$regular = Join-Path $directory 'OpenMonoNerd-Regular.ttf'
$settings = Join-Path $env:LOCALAPPDATA 'Microsoft\Windows Terminal\settings.json'
$files = @($fragment)
$fonts = Get-Item $key -ErrorAction SilentlyContinue
$labels = @()
foreach ($style in 'Bold', 'Bold Italic', 'Italic', 'Regular') {
    $labels += "OpenMono Nerd $style (TrueType)"
    if ($fonts -and $null -ne $fonts.GetValue("OpenMono Nerd $style (TrueType)")) {
        throw 'Expected a clean user registry'
    }
    $files += Join-Path $directory "OpenMonoNerd-$($style.Replace(' ', '')).ttf"
}
foreach ($file in $files) {
    if (Test-Path -LiteralPath $file) { throw "Expected a clean install: $file" }
}

function Get-InstalledState {
    foreach ($file in $files) {
        (Get-FileHash -LiteralPath $file).Hash
        (Get-Item -LiteralPath $file).LastWriteTimeUtc.Ticks
    }
}

function Get-SettingsState {
    if (Test-Path -LiteralPath $settings) {
        (Get-FileHash -LiteralPath $settings).Hash
    }
}

function Get-FontState([switch]$Unrelated) {
    $registry = Get-Item $key -ErrorAction SilentlyContinue
    if ($registry) {
        foreach ($name in ($registry.GetValueNames() | Sort-Object)) {
            if ($Unrelated -and $name -in $labels) { continue }
            "$name|$($registry.GetValueKind($name))|$($registry.GetValue($name))"
        }
    }
}

function Assert-Rejected([string[]]$Arguments, [string]$Expected) {
    $err = Join-Path $env:RUNNER_TEMP 'terminal-error.txt'
    $probe = Start-Process $exe -ArgumentList $Arguments -Wait -PassThru -NoNewWindow -RedirectStandardError $err
    if ($probe.ExitCode -ne 1 -or (Get-Content $err -Raw) -notmatch $Expected) {
        throw "Expected failure: $Expected"
    }
}

# A registered font may be locked by Windows. Exercise both modes before
# registering anything, with a private fragment and the first font in pin order.
$unrelated = @(Get-FontState -Unrelated) -join "`n"
$originalSettings = Get-SettingsState
$local = $env:LOCALAPPDATA
try {
    $env:LOCALAPPDATA = (New-Item -ItemType Directory -Path (Join-Path $env:RUNNER_TEMP 'font-drift')).FullName
    $testFragment = Join-Path $env:LOCALAPPDATA $fragmentPath
    $testFont = Join-Path $env:LOCALAPPDATA "$fontPath\OpenMonoNerd-Bold.ttf"
    [IO.Directory]::CreateDirectory((Split-Path $testFragment)) | Out-Null
    [IO.Directory]::CreateDirectory((Split-Path $testFont)) | Out-Null
    $template = [IO.File]::ReadAllText((Resolve-Path 'src/terminal.json.tmpl').Path)
    [IO.File]::WriteAllText($testFragment, $template.Replace("`r`n", "`n").Replace('@NAME@', 'test-terminal'))
    [IO.File]::WriteAllText($testFont, 'synthetic drift')
    $drift = (Get-FileHash $testFont).Hash
    Assert-Rejected @('test-terminal', '--check') 'failed SHA-256 verification'
    Assert-Rejected @('test-terminal') 'failed SHA-256 verification'
    if ((Get-FileHash $testFont).Hash -ne $drift -or (@(Get-FontState) -join "`n") -cne $unrelated) {
        throw 'Drift probe changed the font or registry'
    }
} finally {
    $env:LOCALAPPDATA = $local
}

if ($First -eq 'Rust') {
    & $exe test-terminal
} else {
    node apply.ts test-terminal
}
$before = @(Get-InstalledState)
if ($First -eq 'Node') {
    node apply.ts test-terminal
    $registry = Get-Item $key -ErrorAction SilentlyContinue
    $missing = @($labels | Where-Object { !$registry -or $null -eq $registry.GetValue($_) })
    if ($missing.Count) {
        Write-Host "Legacy installer omitted: $($missing -join ', ')"
        $legacy = @(Get-FontState) -join "`n"
        Assert-Rejected @('test-terminal', '--check') ('^Missing registration: ' + [regex]::Escape($missing[0]))
        if ((@(Get-FontState) -join "`n") -cne $legacy) {
            throw 'Read-only probe changed legacy registrations'
        }
        & $exe test-terminal
    }
}
& $exe test-terminal --check
node apply.ts test-terminal --check
& $exe test-terminal
& $exe test-terminal --check
if (Compare-Object $before @(Get-InstalledState) -SyncWindow 0) {
    throw 'Repeat apply changed installed files'
}

# Remove only the value this job just created and verified.
if ((Get-Item $key).GetValue($label) -ne $regular) {
    throw 'Unexpected registration before drift test'
}
Remove-ItemProperty -LiteralPath $key -Name $label
Assert-Rejected @('test-terminal', '--check') '^Missing registration: OpenMono Nerd Regular \(TrueType\)'
if ($null -ne (Get-Item $key).GetValue($label)) {
    throw 'Check repaired the missing registration'
}
& $exe test-terminal
& $exe test-terminal --check
node apply.ts test-terminal --check
if (Compare-Object $before @(Get-InstalledState) -SyncWindow 0) {
    throw 'Registration repair changed installed files'
}

if ((@(Get-FontState -Unrelated) -join "`n") -cne $unrelated) {
    throw 'Unrelated font registrations changed'
}
if ((Get-SettingsState) -cne $originalSettings) { throw 'Terminal settings changed' }
