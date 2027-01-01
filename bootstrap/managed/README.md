# Mise Delegation

Use chezmoi for live previews and writes so both use the same profile
and templates. The [installer](../native/src/transaction/managed.rs) backs
up replaced links and leaves their targets alone. Limit mise experiments
to disposable homes.

## Reproduce the Comparison

When changing [static candidates](static.toml) or evaluating a file manager,
run both checks below. `verify:fast` runs only the
[chezmoi check](../../CONTRIBUTING.md#verify) for managed files.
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

The first check compares separate temporary homes. The [second](../native/tests/mise_delegation.rs)
requires the exact CI mise pin. It previews a chezmoi base home and tests
writes elsewhere. Both isolate mise offline with an empty inherited environment.
`bootstrap files apply` confirms that an unrelated file left alone by
`dot apply` is writable.

## Results and Limits

The Linux x86-64 comparison found these limits:

- Preview only copies and modes. Templates can
  [execute commands during inspection](https://github.com/jdx/mise/blob/main/docs/dotfiles/managed.md#templates).
  `dot status --missing` exits 1 on drift, but a matching child can look
  applied under a linked `.ssh`.
- Keep parent validation and permission repair in the installer. `dot apply`
  repairs directory modes but skips linked directories and their targets.
- Unattended apply refuses edited copies unless given `--yes`. It can
  overwrite template edits without `--yes` and redirect links. With `--yes`,
  a copy can replace a link while leaving its target intact.
- Neither adjacent backups nor `dotfiles-backups` appeared. Keep replacement,
  backup and recovery together. Test interrupted writes and service enrollment separately.

Keep [tool pins](../../chezmoi/.chezmoitemplates/mise.toml) and
[dirty-checkout protection](../../chezmoi/.chezmoitemplates/mise-tasks.toml) in mise.
