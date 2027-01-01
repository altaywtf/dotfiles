# Backup Recovery Lab

Run the [recovery test](../../bootstrap/native/tests/backup_recovery.rs) on a
disposable, non-root Linux or macOS account with Git, mise, sqlite3 and a native build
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

Repeat after changing transcript commands, updater handoff or the pins for
Recall or Restic. The test runs scheduled backups across an update to `verified`:

- After failed maintenance, interrupted history upload and rejected archive
  upload, health flags the uncovered export. Retrying preserves interrupted
  files and previous snapshot IDs. Another scheduled pass adds no snapshots.
- Restic reads all packs and restores each snapshot by ID with `--verify`.
  Restores preserve committed SQLite WAL rows and project mappings. Each
  Recall generation verifies and restores to a fresh index. Unexpected paths,
  links or markers from excluded data fail the test.

The lab runs jobs in sequence with stand-ins for mise trust, maintenance
and fnox. It skips Topgrade and service installation. Test actual enrollment,
launcher selection, credential delivery and remote storage separately.
Keep this opt-in test separate from the [migration benchmark](../../CONTRIBUTING.md#measure-the-migration).

## Cached Native Commands

Run the [cached command test](cached.rs) in the same disposable checkout
after setting the tool variables above. It also needs chezmoi.

```sh
chezmoi=$(sed -nE 's/^chezmoi = "([^"]+)"$/chezmoi@\1/p' "$pins")
mise --no-config x "$rust" "$restic" "$recall" "$chezmoi" -- cargo test --locked --test backup_recovery -- --ignored cached_native::
```

The [cached commands](../../chezmoi/private_dot_config/topgrade.toml.tmpl)
must reach the updated launcher and save history and archive even while
maintenance fails with status 23. Check health, retry convergence without
duplicate uploads and restore both generations. Both revisions use the same
built CLI with different launch fixtures. The test skips Topgrade and host hygiene.

## Verified Predecessor

From the checkout root, run the separate [sandbox upgrade](../sandbox.sh)
in a fresh disposable account. **It applies a real profile.** Use a local origin
with `verified` as its default branch at the verified native
predecessor and `next` at a descendant. Both revisions need an executable
`dotfiles` that starts `bootstrap/native/launch.sh`. Supply
the matching trusted archives for the runner's platform by absolute path:

```sh
SANDBOX_ORIGIN="$origin" SANDBOX_PREVIOUS="$previous" SANDBOX_CANDIDATE="$candidate" \
  bash verify/sandbox.sh base
```

Use `workstation` on macOS. Use `SANDBOX_RELEASE` in place of
`SANDBOX_CANDIDATE` for an uninterrupted upgrade. It uses local archive hashes and a private
copy of the origin. Attestation and signature checks happen separately.

## Recall Upload Exclusions

From `bootstrap/native` with the original tool variables, run separately:

```sh
mise --no-config x "$rust" "$restic" "$recall" -- cargo test --locked --test backup_recovery -- --ignored --exact scheduled_archive_restores_only_recall_exports
```

An unrelated file must survive locally. The restored snapshot must contain
only the verified JSONL export. Uploading the whole directory also captures
the unrelated file and Recall's writer lock, which fails this test.
