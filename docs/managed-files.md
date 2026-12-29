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

- Pass the saved human selection as one argument, for example
  `mise run dotfiles:diff 'devbox personal'`. These tasks call
  `./dotfiles files diff --profile 'devbox personal'` and
  `./dotfiles files apply --profile 'devbox personal'` for that selection.
  Use [the guarded installer](profiles.md#switch-or-recover) to change it.
- To preview the profile steps and install the saved selection, run `./dotfiles diff` and
  `./dotfiles apply`. The file tasks alone do not install runtimes or sync
  agents. See [Bootstrap](bootstrap.md) for first-time setup.
- Close editors before applying. Apply backs up conflicts beside each target
  as `NAME.backup.YYYYMMDDhhmmss`. When it creates a new backup, a successful
  file apply prunes older backups for that target. To recover edits, copy the
  needed backup somewhere private before retrying, compare it with the new
  file and move local settings into [overrides](#local-overrides). A symlink
  backup preserves only the link. Back up its target separately.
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

Run [`./dotfiles prepare`](../dotfiles) to verify the native CLI for this
checkout. The [file tasks](../bootstrap/native/src/transaction/managed.rs)
and [audits](security-audits.md) use the same CLI. Keep the checkout in place
for [scheduled updates](software-updates.md#dotfiles-convergence). Before
removing old runtimes or scripts, check the [scheduled commands](#scheduled-command-handoff).

Live checks inspect the current user's machine; run them only for the
installed profile:

```zsh
mise run verify:bootstrap workstation # the installed profile
mise run verify:devbox-services       # macOS only
```

`mise run verify:bootstrap 'devbox personal'` passes the saved selection to
`./dotfiles check --profile 'devbox personal'`. For the same check, run
`./dotfiles check devbox --personal`. The macOS service task runs
`./dotfiles devbox-services`.

### Provisioning

The [native launcher](../bootstrap/native/launch.sh) needs mise. Use a full
Git clone or a stable [source archive](bootstrap.md#source-archive-without-git)
marked with `.release-tag`. `./dotfiles prepare` verifies the executable
without installing Node or checkout packages. It writes no revision marker
under `node_modules`. Update provisioners that depended on the old frozen
pnpm install. Profiles can still install Node for applications.

Test the native doctor in a disposable account before switching a provisioner.
Use the [mise tasks](../mise.toml) or call the CLI directly:

| Mise task                          | Native command                    |
| ---------------------------------- | --------------------------------- |
| `mise run maintenance:enable`      | `./dotfiles schedule enable`      |
| `mise run maintenance:disable`     | `./dotfiles schedule disable`     |
| `mise run maintenance:update`      | `./dotfiles schedule run`         |
| `mise run maintenance:status`      | `./dotfiles schedule status`      |
| `mise run agents:doctor -- --json` | `./dotfiles agents doctor --json` |

Run as the profile owner. Enroll only on request, after applying the profile
from a persistent checkout. Check status separately. If an old job still
calls a removed script, [repair the job](bootstrap.md#repair-an-obsolete-updater).

Pass a selection such as `--profile 'devbox personal'` to doctor as a flag
and one value. Omit the mise `--` separator when calling `./dotfiles`.
Keep stderr separate and preserve the exit status even when stdout contains
JSON. Native doctor reports `findings`, `failed` and `unverified`; a load
failure can return just `error` and `failed`. Exit 1 indicates failed checks
or a configuration error, 2 invalid arguments and 3 an unavailable or
mismatched profile. Usage errors can leave stdout empty.

For a disposable clone, pass `DOTFILES_TEMPORARY_SOURCE=1` to both `apply`
and `check` as described in [Bootstrap](bootstrap.md#apply-a-profile).
Keep persistent checkouts in place while installed jobs still reference
`maintenance/run.ts` or cached Topgrade commands.

### Scheduled Command Handoff

Topgrade reads its command list before convergence can advance the checkout.
Wait for the current run to finish before retiring any referenced script.
Updating the file on disk affects the next run. Ship the
[native entry point](../bootstrap/native/entry.sh) as `./dotfiles` and
`bootstrap/native/active` in the same revision. Never create the marker by hand.
Installed bridges use it to choose the launcher. Keep the old Node runtime,
checkout dependencies and scripts available while a loaded job or cached
command still calls them.

After applying from a persistent checkout, check all four commands in
`~/.config/topgrade.toml` against the [template](../chezmoi/private_dot_config/topgrade.toml.tmpl).
The native equivalents, relative to the persistent checkout, are:

| Topgrade step      | Native command                                 |
| ------------------ | ---------------------------------------------- |
| Managed dotfiles   | `./dotfiles converge`                          |
| Codex history      | `./dotfiles transcripts --history --scheduled` |
| Transcript archive | `./dotfiles transcripts --scheduled`           |
| Host hygiene       | `./dotfiles hygiene --apply --scheduled`       |

Keep `--scheduled` so transcript collection respects the owner's opt-in.
When changing the [user service](../chezmoi/private_dot_config/systemd/user/dotfiles-software-update.service.tmpl)
or [LaunchAgent](../chezmoi/private_Library/LaunchAgents/local.dotfiles.software-update.plist.tmpl),
replace the Node executable and runner together with the absolute path to
`dotfiles`. Preserve `software-update --`, the Topgrade executable and
arguments, the home working directory and the job environment. Verify the
[loaded job](bootstrap.md#repair-an-obsolete-updater) before retiring the
old runner. Host provisioning owns the separate system LaunchDaemon.

### Blood

Use the [mise pin](../chezmoi/.chezmoitemplates/mise.toml) for Blood.
`blood update` can install a second compiler outside mise.
Check [platform requirements](https://github.com/anomalyco/blood#get-started)
if the compiler is missing.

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
installed inside runtimes, the GitHub CLI extension and the Oh My Zsh pin.

- The [Linux agent](../bootstrap/native/src/agent.rs) reads its Node and pnpm
  pins from the profile template. [Windows Terminal](profiles.md#windows-terminal)
  still uses [.node-version](../.node-version), [package.json](../package.json)
  and a separate `pnpm install --frozen-lockfile`.
- Run `./dotfiles converge` to fast-forward a clean default branch to
  `verified` and maintain the saved profile. Check for a skipped update or
  failure before assuming the new pins are installed.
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
