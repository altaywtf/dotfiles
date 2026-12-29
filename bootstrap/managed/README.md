# Mise Delegation

Chezmoi remains the only live file writer. The installer [backs up conflicts](../native/src/transaction/managed.rs),
including the destination of a replaced link. A successful clean install alone
cannot establish recovery after a conflict.

## Reproduce the Comparison

Use the mise version in [CI](../../.github/workflows/verify.yml) and the
[native prerequisites](../../CONTRIBUTING.md#test-a-native-candidate).
Run from the repository root:

```sh
mise run check:static
cargo test --locked --manifest-path bootstrap/native/Cargo.toml --test mise_delegation -- --ignored
```

The first check compares the [static candidates](static.toml) with chezmoi in
separate temporary homes. The [second check](../native/tests/mise_delegation.rs)
requires the exact CI pin, so it runs explicitly. It uses synthetic files,
offline mise and an empty inherited environment. A separate `bootstrap files apply`
control confirms the unrelated file that `dot apply` leaves alone can be written.

## Results and Limits

On Linux x86-64, mise 2026.12.19 and 2026.12.20 produced the same results:

- **Preview:** `dot status --json` listed the four fixtures. A dry run left
  content, permissions and a redirected link alone. Read-only inspection is a
  candidate for static entries. Templates can [execute commands during inspection](https://github.com/jdx/mise/blob/v2026.12.19/docs/dotfiles/managed.md#templates).
- **Directory permissions:** `dot apply` repaired an existing directory from
  `0755` to `0700`. It skipped a symlink and left its destination at `0755`.
  Mode repair is a candidate only after validating directory ownership, type
  and parents. The installer must still detect an unexpected link.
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
