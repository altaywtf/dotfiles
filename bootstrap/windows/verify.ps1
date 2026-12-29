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
$fragment = Join-Path $env:LOCALAPPDATA 'Microsoft\Windows Terminal\Fragments\Dotfiles\terminal.json'
$directory = Join-Path $env:LOCALAPPDATA 'Microsoft\Windows\Fonts'
$regular = Join-Path $directory 'OpenMonoNerd-Regular.ttf'
$files = @($fragment)
$fonts = Get-Item $key -ErrorAction SilentlyContinue
foreach ($style in 'Regular', 'Bold', 'Italic', 'Bold Italic') {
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

function Assert-Rejected([string[]]$Arguments, [string]$Expected) {
    $err = Join-Path $env:RUNNER_TEMP 'terminal-error.txt'
    $probe = Start-Process $exe -ArgumentList $Arguments -Wait -PassThru -NoNewWindow -RedirectStandardError $err
    if ($probe.ExitCode -ne 1 -or (Get-Content $err -Raw) -notmatch $Expected) {
        throw "Expected failure: $Expected"
    }
}

if ($First -eq 'Rust') {
    & $exe test-terminal
} else {
    node apply.ts test-terminal
}
$before = @(Get-InstalledState)
if ($First -eq 'Node') {
    node apply.ts test-terminal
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

[IO.File]::AppendAllText($regular, 'synthetic drift')
$drift = (Get-FileHash $regular).Hash
Assert-Rejected @('test-terminal', '--check') 'failed SHA-256 verification'
Assert-Rejected @('test-terminal') 'failed SHA-256 verification'
if ((Get-FileHash $regular).Hash -ne $drift) { throw 'Changed font overwritten' }
