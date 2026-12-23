# Managed files

Keep private identities and secrets outside Git.

## Chezmoi

Edit tracked files under [chezmoi/](../chezmoi/), then preview and apply with the
intended profile:

```zsh
mise trust
mise run dotfiles:diff workstation
mise run dotfiles:apply workstation
```

- Pass the full saved selection as one argument, e.g. `mise run dotfiles:apply 'devbox personal'`.
  Use [the guarded installer](profiles.md#switch-or-recover) to change it.
- `./dotfiles apply` also runs the remaining
  [bootstrap steps](bootstrap.md).
- Apply backs up conflicting files, keeping the newest backup per target.
- Use `private_` for owner-only files. `exact_` at home-directory scope deletes
  unmanaged files; keep live app and auth state out of `chezmoi add`.

### Local Overrides

| Path                              | Use                                                       |
| --------------------------------- | --------------------------------------------------------- |
| `~/.ssh/config.local`             | Host-specific SSH directives                              |
| `~/.ssh/config.d/*.conf`          | Fragments written by other tools                          |
| `~/.config/dotfiles/zshenv.local` | Machine-specific, non-secret shell exports                |
| Agent settings fragments          | [Local settings](agents.md#local-settings)                |
| `~/.config/dotfiles/devbox.env`   | [Per-user devbox settings](devbox.md#local-configuration) |

- Point tools that write SSH config at their own `config.d` fragment, not
  `~/.ssh/config`.
- Create `zshenv.local` by hand with mode `0600`. The shell ignores it when it
  or its directory is a symlink.
- Apply replaces `~/.zshenv` and `~/.zshrc` except blocks between
  `# >>> NAME (managed) >>>` and `# <<< NAME (managed) <<<`. A start line
  without its end fails apply and leaves the file untouched.
- To stop Teleport adding keys to an incompatible SSH agent, export
  `TELEPORT_ADD_KEYS_TO_AGENT=no` in `zshenv.local`.

## Mise

[mise.toml](../mise.toml) owns repository tasks; keep them as command delegations
to domain code. Trust each checkout first, or task discovery fails:

```zsh
mise trust
mise tasks
```

Live checks inspect the current user's machine; run them only for the
installed profile:

```zsh
mise run verify:bootstrap workstation # the installed profile
mise run verify:devbox-services       # macOS only
mise run bootstrap:trust-agent-worktrees # re-trust existing agent worktrees
```

### Blood

Human profiles install [Blood](https://github.com/anomalyco/blood#get-started)
through mise on Apple Silicon, Linux x64 and Linux arm64. Use the managed
pin instead of `blood update`. Check a new
toolchain in a disposable directory with `blood new smoke`, then run
`blood test` and `blood run` inside `smoke`.

### Tear

Run `tear doctor` to check the toolchains available to [Tear](https://github.com/anomalyco/tear).
Run `tear skill` for the installed version's testing guide. TypeScript models
need Bun and a project dependency on `@anomaly/tear` for `@anomaly/tear/mbt`.

### Runtime Pins

Edit [the profile template](../chezmoi/.chezmoitemplates/mise.toml) or the
[darwin](../chezmoi/.chezmoitemplates/darwin/mise.toml) or
[linux](../chezmoi/.chezmoitemplates/linux/mise.toml) sibling that owns the pin,
preview with `mise run dotfiles:diff <profile>`, and run `mise run verify`.
[mise-tasks.toml](../chezmoi/.chezmoitemplates/mise-tasks.toml) owns packages
installed inside runtimes.

- Apply landed pin updates with `node maintenance/converge.ts`.
- [renovate.json](../renovate.json) owns holds and pins that move together.
- Package-only pin changes converge through `./dotfiles apply`; a plain
  `mise install` skips the `dotfiles:runtime-packages` task.
- `dotfiles:runtime-packages` installs Playwright's Chromium headless shell
  for scripts that need headless Chromium without launching the desktop
  Chrome app. On macOS, a headless launch of the Chrome app stops its Dock
  icon from opening windows. A Playwright revision bump downloads a new
  shell on the next converge. Bootstrap verification launches the shell on
  macOS only; Linux hosts provide its shared libraries.
- A checkout's `rust-toolchain.toml` overrides the rust pin; a project's
  `packageManager` or `devEngines` overrides the pnpm pin.
