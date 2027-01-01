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

The [native launcher](../bootstrap/native/launch.sh) needs mise. It installs the
CLI release named in [bootstrap/native/release](../bootstrap/native/release), in a
Git clone or a [source archive](bootstrap.md#source-archive-without-git).
`./dotfiles prepare` verifies the executable
without installing checkout packages. Profiles can still install Node for applications.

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
Keep persistent checkouts in place while installed jobs reference them.

### Automation Contract

Call the checkout's `dotfiles` by absolute path with `HOME` set and mise on
`PATH`. For the JSON commands, read the exit status, then parse stdout alone.
Keep stderr for diagnostics. Treat missing or invalid JSON as a failure and
ignore fields you do not use.

| Command                                         | Exit status                                                                                                             | Minimum JSON on stdout                                                                     |
| ----------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| `prepare`                                       | 0 the verified CLI is installed                                                                                         | Nothing                                                                                    |
| `cli-path`                                      | 0 installed and verified, 1 not, 2 usage                                                                                | Not JSON: the absolute path of the CLI on exit 0, otherwise nothing                        |
| `diff agent`                                    | 0 done, 1 failed, 2 invalid arguments or account, 3 profile busy or unreadable                                          | `changes` on exit 0                                                                        |
| `apply agent`                                   | 0 done, 1 busy or failed, 2 invalid arguments or account, 3 unreadable profile or pending switch                        | `changes` on exit 0                                                                        |
| `check agent`                                   | 0 current, 1 drift or failure, 2 invalid arguments, 3 no matching profile, busy or unreadable                           | `changes` on exit 0 or drift                                                               |
| `identity plan --json`, `identity apply --json` | 0 done, 1 failed                                                                                                        | `status` and `completed`; also `planned` and `pending` on exit 0, `error` on exit 1        |
| `identity doctor --json`                        | 0 no local drift, 1 drift or failure                                                                                    | `status` and `completed`; also `planned` and `pending`, or `error` if `status` is `failed` |
| `agents doctor --json`                          | See [Provisioning](#provisioning)                                                                                       | `profile`, `findings`, `failed` and `unverified`; `error` and `failed` if it cannot load   |
| `software-update -- COMMAND [ARGS...]`          | The command's status; 1 if processes survive a successful command, 2 usage, 124 timeout, 127 could not run, 130 stopped | Not a JSON interface; read the [receipt](software-updates.md#logs-and-alerts)              |

- `cli-path` never installs or downloads. It checks the CLI's bytes against the
  release each time. Run the printed path directly when `HOME` must differ from
  the one that holds the CLI. Start `diff agent` in the checkout.
- The `agent` commands need Linux and a dedicated account.
- `identity plan --json` exits 0 when changes are needed. Check for
  `changes_required` in `status`. `needs_authorization` means only external
  steps remain.
- Launcher failures can use other nonzero statuses.
- A finished update receipt has `version`, `job`, `state`, `startedAt`,
  `finishedAt` and `exitCode`. Accept it only if `state` is `finished` and
  `startedAt` is no earlier than your launch. A [failed launch](software-updates.md#inspect-a-failed-launch)
  keeps the previous receipt. So does a slot skipped on a sleeping Mac, which exits 0.
- Transcript options are in [Software Updates](software-updates.md#local-transcript-archives).

The first call for a CLI release downloads it. Later calls
use the cached copy without a network. If a download fails, restore access and
repeat the command. [entry.rs](../bootstrap/native/tests/entry.rs) tests the
cached CLI through this launcher after removing its release source.
Add a compatible replacement before removing an argument or field.

Other repositories can also rely on:

- The `verified` branch. It only moves forward, to commits that passed the
  [update test](software-updates.md#follow-a-commit-to-verified).
- [`xcode.json`](../chezmoi/.chezmoidata/xcode.json) on that branch, at this path:
  the required Xcode as `release` and `build`, with `version` 1. A change that
  breaks a reader raises `version`.
- Whether these paths exist. Use them when there is no checkout to ask, or when
  its launcher must not run because of local work. Their contents are private.
  A missing path does not prove that nothing is running.

| Path                                                                  | It exists while                                                |
| --------------------------------------------------------------------- | -------------------------------------------------------------- |
| `~/.config/dotfiles/profile`                                          | The account has a saved profile                                |
| `~/.config/dotfiles/profile.pending`                                  | A profile switch is running or unfinished                      |
| `~/.local/state/dotfiles/updates/software-update.pending`             | The updater is being turned on or off, or that stopped halfway |
| `dotfiles-converge.lock`, a directory in the checkout's Git directory | `converge` is running or was interrupted                       |

Everything else is private and can change without notice: the cache under
`~/.cache/dotfiles`, the version file, source files and other state files.

### Scheduled Command Handoff

Topgrade reads its command list before convergence can advance the checkout.
Wait for the current run to finish before upgrading an older checkout.
Updating the file on disk affects the next run. If the loaded job uses
a removed script, [repair the schedule](software-updates.md#recover-an-older-schedule).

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
  uses a separate Rust executable.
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
