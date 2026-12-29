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
mise --no-config x "$rust" "$restic" "$recall" -- cargo test --locked --test backup_recovery -- --ignored --exact restore_before_and_after_interrupted_update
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

## Cached Native Commands

Run the [cached command test](cached.rs) in the same disposable checkout
after setting the tool variables above. It also needs chezmoi.

```sh
chezmoi=$(sed -nE 's/^chezmoi = "([^"]+)"$/chezmoi@\1/p' "$pins")
mise --no-config x "$rust" "$restic" "$recall" "$chezmoi" -- cargo test --locked --test backup_recovery -- --ignored cached_native::
```

The test renders the [native commands](../../chezmoi/private_dot_config/topgrade.toml.tmpl)
once and saves both backups. It advances a private checkout through the cached
convergence command and fails maintenance with status 23. While maintenance
remains blocked, the same cached commands must reach the updated launcher and
save the new history and archive. The test checks health, retries convergence,
checks for duplicate uploads and restores both generations. Both revisions use
the same built CLI with different launch fixtures. The test never runs Topgrade
or host hygiene.

## Certified Predecessor

For a separate [sandbox upgrade](../sandbox.sh), use a fresh disposable account
and a local origin with `verified` as its default branch at the certified native
predecessor and `next` at a descendant. Both revisions must have the activation
marker and executable `dotfiles` matching `bootstrap/native/entry.sh`. Supply
the matching trusted archives for the runner's platform by absolute path:

```sh
SANDBOX_ORIGIN="$origin" SANDBOX_PREVIOUS="$previous" SANDBOX_CANDIDATE="$candidate" \
  bash verify/sandbox.sh base
```

Use `workstation` on macOS. Use `SANDBOX_RELEASE` in place of
`SANDBOX_CANDIDATE` for an uninterrupted upgrade. The sandbox applies a real
profile to the disposable account. It uses local archive hashes and a private
copy of the origin. Certification and signature verification happen separately.

## Recall Upload Exclusions

Using the same native tool variables, run the exclusion regression separately:

```sh
mise --no-config x "$rust" "$restic" "$recall" -- cargo test --locked --test backup_recovery -- --ignored --exact scheduled_archive_restores_only_recall_exports
```

An unrelated file must survive locally. The restored snapshot must contain
only the verified JSONL export. Uploading the whole directory also captures
the unrelated file and Recall's writer lock, which fails this test.
