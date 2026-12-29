# Backup Recovery Lab

Run the [recovery test](../../bootstrap/native/tests/backup_recovery.rs) on a
disposable, non-root Linux or macOS account with Git, mise and a native build
toolchain. Start at the checkout root. Tool installation needs public downloads.
The test clears the child environment and uses a temporary home, a file-only Git
origin and a local encrypted Restic repository with a disposable fixture password.

```sh
cd bootstrap/native
pins=../../chezmoi/.chezmoitemplates/mise.toml
rust=$(sed -nE 's/^rust = "([^"]+)"$/rust[profile=default]@\1/p' "$pins")
restic=$(sed -nE 's/^restic = "([^"]+)"$/restic@\1/p' "$pins")
recall=$(sed -nE 's/^"(github:[^"]+\/recall)" = "([^"]+)"$/\1@\2/p' "$pins")
mise --no-config x "$rust" "$restic" "$recall" -- cargo test --locked --test backup_recovery -- --ignored
```

The test runs the candidate's scheduled history and archive commands before
and after `converge` advances a checkout to `verified`. The fixture launcher
fails maintenance once. A stand-in for fnox interrupts the history process at
upload and rejects an archive upload. Health must flag the uncovered export.
The retry must preserve interrupted files and all previous snapshot IDs. A
second scheduled pass must leave the repository unchanged.

Restic reads every pack and restores each snapshot by ID with `--verify`.
The test checks committed SQLite WAL rows and project mappings, verifies each
Recall generation and restores it to a fresh index. It checks restored files
for unexpected paths, links and synthetic markers planted in excluded data.

Repeat this test after changing the transcript commands, updater handoff,
Recall or Restic pins. Test actual scheduler enrollment, launcher selection,
credential delivery and remote storage separately. This fixture substitutes
mise trust and maintenance and invokes the jobs in sequence itself. It does
not run Topgrade or install services. Keep this opt-in exercise separate from
the [five-pair migration benchmark](../../CONTRIBUTING.md#measure-the-migration).
