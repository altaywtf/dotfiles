# Windows Candidate

The [desktop installer](../../docs/profiles.md#windows-terminal) stays in use.
This separate Rust executable embeds the [font pins](../openmono.json) and
[fragment](src/terminal.json.tmpl). It needs PowerShell 7, `curl.exe` and
`tar.exe`. It reads `LOCALAPPDATA` and the current user's font registrations.
Redirecting `LOCALAPPDATA` alone **does not isolate the registry**.
The candidate refuses linked directories and reparse points along the
fragment and font paths starting at `LOCALAPPDATA`. Review these paths
before applying on a machine with redirected storage.

## Verify

From this directory with the [pinned Rust toolchain](../../chezmoi/.chezmoitemplates/mise.toml):

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The tests use temporary files, `tar` and simulated downloads and registrations.
On Windows the junction test also needs PowerShell 7. While the legacy
backup command ships, Windows tests need the [pinned Node version](../../.node-version)
for the [compatibility test](tests/portable/legacy.rs). On Linux run that
comparison with `cargo test --locked --test portable legacy_portable -- --ignored`.
It uses a synthetic home and checks both staging commands against the same
expected reports, database rows, files and rejection cases. The Rust command
also strips top-level `credentialID` from OpenCode parts; the legacy filter
only removes that field on messages.

For real downloads and registry writes, run [verify.ps1](verify.ps1) on fresh GitHub-hosted
Windows runners after checkout and the same Node setup as
[Windows verification](../../.github/workflows/windows.yml). From the checkout
root in a `pwsh` step with `matrix.first: [Rust, Node]`:

```powershell
./bootstrap/windows/verify.ps1 -First '${{ matrix.first }}' -RunnerEnvironment '${{ runner.environment }}'
```

Each job starts with a clean account, checks both installers against the
same files, removes one registration and verifies read-only detection and
repair. The drift control plants a private invalid font before installation.
The Node-first run checks and repairs any missing legacy registrations.
Never run this harness on a workstation.

### Native Windows CI

Run the [release executable test](tests/desktop.rs) in a separate fresh
GitHub-hosted Windows job with read-only checkout and no Node setup.
Use `pwsh` from `bootstrap/windows`:

```powershell
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$pin = Select-String -Path ../../chezmoi/.chezmoitemplates/mise.toml -Pattern '^rust = "([^"]+)"$'
$version = $pin.Matches[0].Groups[1].Value
rustup toolchain install $version --profile minimal
$env:RUSTUP_TOOLCHAIN = $version
cargo test --release --locked -- --skip legacy::
$env:DOTFILES_RUNNER_ENVIRONMENT = '${{ runner.environment }}'
cargo test --release --locked --test desktop -- --ignored
```

The first Cargo command excludes only the transitional Node comparison,
which still runs in both installer orders above. The second uses a private
`LOCALAPPDATA` under `RUNNER_TEMP` and the disposable runner's **real HKCU**
font key. It checks both drift modes before registering fonts, installs
twice, removes only its own Regular registration and verifies detection
and repair. It compares the entire font key and checks the bytes and
modification times of the installed files, synthetic personal settings
and an unrelated fragment. Registered files remain until runner disposal.
The [same checks](tests/support/terminal.rs) run with simulated registrations
in the ordinary Rust suite.

## Portable Sources

The candidate command is `dotfiles-windows.exe --portable-sources NEW_DIRECTORY`.
Use a new directory in private, encrypted storage outside the source trees.
Windows inherits its permissions from the parent. The command prints counts
only after staging succeeds. Discard failed attempts and retry in a new
directory. Transcript text and native Codex history can contain private data.
Keep using the [existing backup job](../../docs/software-updates.md#portable-windows-transcript-sources)
until a separate encrypted backup and Recall restore have been verified.

The [synthetic restore test](tests/portable.rs) stages twice during open
SQLite transactions, archives and extracts one copy, then reads the restored
databases and JSONL files. It checks the file inventory and searches the
restored bytes for planted account, credential and unrelated state values.
By default it uses `tar`. To exercise an encrypted local repository, set
`DOTFILES_TEST_RESTIC` to the absolute path of the pinned restic executable
and run `cargo test --locked --test portable restore_committed`. This backs
up only synthetic files and restores the returned snapshot ID with `--verify`.

### Recall Restore on Linux

In a disposable Linux account, use the [pinned tools](../../chezmoi/.chezmoitemplates/mise.toml)
and run this separate integration test from `bootstrap/windows`:

```sh
DOTFILES_TEST_RECALL="$(command -v recall)" DOTFILES_TEST_RESTIC="$(command -v restic)" \
  cargo test --locked --test portable encrypted_restore -- --ignored
```

The test checks both versions and creates two synthetic snapshots in a
temporary local repository. It indexes the second restore with Recall,
verifies the exported archive and restores it to a separate index. It checks
the identities of all four messages and sessions across OpenCode, Claude
and active and archived Codex rollouts. Finally it restores the first
snapshot by ID and compares every file to the original bytes.

### Hosted Windows Backup and Linux Restore

Use two fresh GitHub-hosted jobs on the same revision with read-only
checkout, no credentials, the pinned native Rust toolchain and
`bootstrap/windows` as the working directory. The [proof](tests/portable/recall.rs)
uses temporary synthetic homes, a local encrypted repository and a single
synthetic artifact. Never supply live backup or Recall configuration.

On Windows, use the MSVC toolchain as in [Native Windows CI](#native-windows-ci)
and the pinned `restic.exe` on `PATH`. In `pwsh`:

```powershell
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$env:DOTFILES_RUNNER_ENVIRONMENT = '${{ runner.environment }}'
$env:DOTFILES_TEST_RESTIC = (Get-Command restic.exe -CommandType Application).Source
cargo test --release --locked --test portable hosted_portable -- --ignored
```

The test verifies both restores, rejects a truncated third stage and
checks that both original snapshot IDs remain. Only after success, upload
`${{ runner.temp }}/windows-portable-v1.json` as a short-lived artifact.
Fail if the file is missing. Use a distinct artifact name per architecture.
This **unencrypted** file contains four hex-encoded synthetic files from
the verified restore. Keep the repository, staging trees and tool state
on the disposable runner.

On Linux, download only that artifact from the producing job into
`${{ runner.temp }}`. With pinned Recall on `PATH`, in `bash`:

```sh
set -euo pipefail
export DOTFILES_RUNNER_ENVIRONMENT='${{ runner.environment }}'
export DOTFILES_TEST_RECALL="$(command -v recall)"
cargo test --release --locked --test portable hosted_portable -- --ignored
```

The consumer limits input to 1 MiB, accepts no filenames and compares
every byte with its own fresh stage before passing the files to Recall.
Both jobs require a matching runner architecture and verify their tool
version against the repository pins. The Linux job needs no Windows Recall
build or restic password.

## ARM64 Qualification

Test native `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` builds
on matching runners with the Windows SDK and MSVC C tools for bundled SQLite.
For ARM64, confirm the runner, PowerShell, Rust host and restic build
are native before repeating both the Terminal and portable proofs.
Check the PE machine type (`0x8664` for x64 or `0xaa64` for ARM64) on the
extracted executable. An emulated x64 pass only qualifies x64.

## Signed Distribution

The [stable track](../../wax.json) currently lists only Unix assets. A future
Windows archive per architecture (`dotfiles-Windows-x86_64.tar.gz` and
`dotfiles-Windows-aarch64.tar.gz`) containing only `dotfiles-windows.exe`
would match the [release workflow](../../.github/workflows/release.yml)
checksum and attestation patterns. Verify the extracted executable on each
architecture before adding assets and any required pins to the track.
Adding required assets would couple publication to Windows availability.
Keep Unix activation independent while Windows qualification is pending.

Archive provenance and Windows Authenticode require separate verification.
The existing signing job handles macOS only. Windows signing would require
an approved signing identity and timestamp service. Build and test with
no signing credentials. In an isolated signing job with no checkout,
validate the tested executable's digest and architecture, sign and timestamp
it, and check the signer and trust chain. Package that signed executable,
repeat the native checks on the extracted bytes and attest the final archive.
