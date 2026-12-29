# Windows Terminal Candidate

The [desktop installer](../../docs/profiles.md#windows-terminal) stays in use.
This separate Rust executable embeds the [font pins](../openmono.json) and
[fragment](src/terminal.json.tmpl). It needs PowerShell 7, `curl.exe` and
`tar.exe`. It reads `LOCALAPPDATA` and the current user's font registrations.
Redirecting `LOCALAPPDATA` alone **does not isolate the registry**.

## Verify

From this directory with the [pinned Rust toolchain](../../chezmoi/.chezmoitemplates/mise.toml):

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The tests use temporary files and simulated downloads and registrations.
For the real download and registry check, use a disposable Windows runner
with a clean user account and the MSVC build tools:

```powershell
$PSNativeCommandUseErrorActionPreference = $true
$ErrorActionPreference = 'Stop'
cargo build --release --locked
.\target\release\dotfiles-windows.exe test-terminal
.\target\release\dotfiles-windows.exe test-terminal
.\target\release\dotfiles-windows.exe test-terminal --check
node apply.ts test-terminal --check
```

The last command compares the resulting bytes and registrations with the
existing installer. It needs the checkout's Node dependencies. Use a fresh
runner for the reverse comparison: apply with Node and check with Rust.
For a drift control, change one installed font on the disposable runner.
Both Rust commands must fail and leave the changed bytes intact.

Check x64 and ARM64 executables on matching runners before distributing
either archive. Keep the Windows build independent of Unix activation.
