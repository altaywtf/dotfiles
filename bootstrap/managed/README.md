# Mise Delegation

Chezmoi remains the only live file writer. The installer [backs up conflicts](../native/src/transaction/managed.rs),
preserving a replaced link and leaving its destination alone. Use mise to
preview the static inventory in a disposable home. Keep live previews with
chezmoi so they use the same profile and templates as apply.

Routine checks exercise chezmoi alone: `mise run check:static` applies the
base profile to a temporary home and checks modes, contents and repair.

## Reproduce the Comparison

Run this comparison when reconsidering the file owner or updating the
[static candidates](static.toml). `verify:fast` does not run it.
Use the mise version in [CI](../../.github/workflows/verify.yml) and the
[native prerequisites](../../CONTRIBUTING.md#test-a-native-candidate).
Run from the repository root:

```sh
mise run compare:static
cd bootstrap/native
pins=../../chezmoi/.chezmoitemplates/mise.toml
rust=$(sed -nE 's/^rust = "([^"]+)"$/rust[profile=default]@\1/p' "$pins")
chezmoi=$(sed -nE 's/^chezmoi = "([^"]+)"$/chezmoi@\1/p' "$pins")
mise --no-config x "$rust" "$chezmoi" -- cargo test --locked --features test-chezmoi --test mise_delegation -- --ignored
```

The first check compares the static candidates with chezmoi in separate
temporary homes. The [second check](../native/tests/mise_delegation.rs)
requires the exact CI pin, so it runs explicitly and in the CI package jobs.
It previews a base home installed by chezmoi, then exercises mise writes
in a different synthetic home.
Both run mise offline with an empty inherited environment. A separate
`bootstrap files apply` control confirms the unrelated file that `dot apply`
leaves alone can be written.

## Results and Limits

On Linux x86-64 with mise 2026.12.20:

- **Static preview:** `dot status --json` reported all 12 entries as applied.
  It identified an edited `.zprofile`, a loose `.ssh` mode and links at both
  paths. `dot status --missing` exited 1 on drift. Repeated status and
  `dot apply --dry-run` left the edits, permissions, links and linked content
  intact. Limit this check to copies and modes. Templates can
  [execute commands during inspection](https://github.com/jdx/mise/blob/v2026.12.20/docs/dotfiles/managed.md#templates).
- **Directory permissions:** `dot apply` repaired an existing directory from
  `0755` to `0700`. It skipped a symlink and left its destination at `0755`.
  Status flagged a linked `.ssh` but reported its matching child `config`
  as applied. Keep parent validation and permission repair with the installer.
- **Copies:** repeat apply preserved the file inode and mode. An edit made
  `status --missing` fail. Unattended apply refused the edit; `--yes` replaced
  it. A template edit was replaced even without `--yes`.
- **Links:** apply repointed a redirected link. Copy with `--yes` replaced
  a link with a regular file and preserved the referent. Neither the installer’s
  adjacent backups nor mise’s `dotfiles-backups` appeared in these cases.

Keep [tool pins](../../chezmoi/.chezmoitemplates/mise.toml) and the
[pinned repository with dirty-checkout protection](../../chezmoi/.chezmoitemplates/mise-tasks.toml)
in mise. Keep file replacement, backup and recovery together. This comparison
does not establish interrupted-write recovery or service enrollment behavior.
