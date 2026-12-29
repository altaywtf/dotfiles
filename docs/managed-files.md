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

Run [`./dotfiles prepare`](../dotfiles) in each checkout before using the
[file tasks](../bootstrap/apply-dotfiles.ts) or [audits](security-audits.md).
These run TypeScript with Node and the checkout dependencies. Testing a
[native candidate](../CONTRIBUTING.md#test-a-native-candidate) skips that setup.

Keep the checkout and its dependencies available to [scheduled updates](software-updates.md#dotfiles-convergence).
[Topgrade](../chezmoi/private_dot_config/topgrade.toml.tmpl) runs the checkout's
TypeScript commands for convergence, archives and cleanup.

Live checks inspect the current user's machine; run them only for the
installed profile:

```zsh
mise run verify:bootstrap workstation # the installed profile
mise run verify:devbox-services       # macOS only
```

### Provisioning

The [current launcher](../dotfiles) runs a frozen pnpm install on `prepare`.
It does not write a checkout revision marker. Provisioners that cache a revision
under `node_modules` own that marker. Keep the pinned Node path available for
[macOS setup](bootstrap.md#apply-a-profile), scheduled updates and
`agents:doctor -- --json`. The [maintenance tasks](../mise.toml) delegate
to the Rust scheduler without loading checkout packages.

For the [native candidate](../bootstrap/native/launch.sh), use a checkout with
full Git history or follow [Source Archive Without Git](bootstrap.md#source-archive-without-git)
to download a stable release and mark it with `.release-tag`. Unmarked branch
ZIPs are unsupported. Candidate `prepare` verifies the CLI without installing
Node or checkout packages.

The schedule commands work in the current launcher. Test the native doctor
in a disposable account with the candidate installed as `./dotfiles` before
switching a provisioner:

| Current command                    | Native candidate                  |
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
[`maintenance/run.ts`](../maintenance/run.ts) or cached Topgrade commands.

### Scheduled Command Handoff

Topgrade reads its command list before convergence can advance the checkout.
Wait for the current run to finish before retiring any referenced script.
Updating the file on disk affects the next run. For a native cutover, ship
the [candidate entry point](../bootstrap/native/entry.sh) as `./dotfiles`
and `bootstrap/native/active` in the same revision. The installed bridges
use the marker to choose the launcher. Keep the old Node runtime available
while a loaded job or cached command still calls it.

After activation, check all four commands in `~/.config/topgrade.toml`
against the [template](../chezmoi/private_dot_config/topgrade.toml.tmpl).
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

- Keep [.node-version](../.node-version) and the pnpm pin in
  [package.json](../package.json). The [Linux agent](../bootstrap/native/src/agent.rs)
  reads both. [Windows Terminal](profiles.md#windows-terminal) uses the same pins
  and a separate `pnpm install --frozen-lockfile`.
- Apply landed pin updates with [`node maintenance/converge.ts`](../maintenance/converge.ts).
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
