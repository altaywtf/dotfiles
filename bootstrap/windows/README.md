# Windows Candidate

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

The tests use temporary files, `tar` and simulated downloads and registrations.
On Windows the junction test also needs PowerShell 7. For real downloads
and registry writes, run [verify.ps1](verify.ps1) on fresh GitHub-hosted
Windows runners after checkout and the same Node setup as
[Windows verification](../../.github/workflows/verify.yml). From the checkout
root in a `pwsh` step with `matrix.first: [Rust, Node]`:

```powershell
./bootstrap/windows/verify.ps1 -First '${{ matrix.first }}' -RunnerEnvironment '${{ runner.environment }}'
```

Each job starts with a clean account, checks both installers against the
same files, removes one registration and verifies read-only detection and
repair. The final drift control intentionally leaves a modified font on
the disposable runner. Never run this harness on a workstation.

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

## Distribution

Test native `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` builds
on matching runners with the Windows SDK and MSVC C tools for bundled SQLite.
The [stable track](../../wax.json) currently lists only Unix assets. A future
Windows archive per architecture (`dotfiles-Windows-x86_64.tar.gz` and
`dotfiles-Windows-aarch64.tar.gz`) containing only `dotfiles-windows.exe`
would match the [release workflow](../../.github/workflows/release.yml)
checksum and attestation patterns. Verify the extracted executable on each
architecture before adding assets and any required pins to the track.
Adding required assets would couple publication to Windows availability.
Keep Unix activation independent while Windows qualification is pending.
