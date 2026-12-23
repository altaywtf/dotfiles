# Software Updates

Topgrade updates installed software and applies the enrolled profile, on a
launchd agent (macOS) or systemd user timer (Linux).
[schedule.ts](../maintenance/schedule.ts) routes the commands below;
the [Topgrade config](../chezmoi/private_dot_config/topgrade.toml.tmpl) selects
steps.

## Enable and Use

After [profile setup](bootstrap.md#apply-a-profile), run from the persistent
checkout as the logged-in user:

```sh
mise run maintenance:enable
mise run maintenance:status
mise run maintenance:update   # starts a run; check status and logs for the result
```

- Linux needs systemd lingering (`sudo loginctl enable-linger <user>`), or the
  timer stops at logout.
- Runs get no sudo or interactive input; privileged installers may need an
  operator run. OS installs, reboots, and [Xcode](mobile-and-tv-development.md)
  stay manual.
- Separate `topgrade` or `brew` processes can overlap a run; check for idle
  before interactive package work.

## Dotfiles Convergence

[converge.ts](../maintenance/converge.ts) skips a dirty, ahead, detached, or
diverged checkout, or [agent source](agents.md#local-settings) checkout, with
only a warning. Push or discard local work.

A retired marker or interrupted switch pauses managed profile changes.
Follow [Switch or Recover](profiles.md#switch-or-recover). Checkout updates,
mise trust, dependency preparation and independent Topgrade tasks can still run.

## Local Transcript Archives

After applying the profile, run a manual snapshot before enabling daily
collection with the [scheduled updater](#enable-and-use):

```sh
mise run maintenance:transcripts
dir="$HOME/.local/state/dotfiles/transcripts"
touch "$dir/enabled"
cass search "search terms"
```

[The job](../maintenance/transcripts.ts) indexes all local sources enabled in
[cass](https://github.com/Dicklesworthstone/coding_agent_session_search).
Use separate OS accounts for separate archives. Remove the `enabled` marker
to stop scheduled collection. Manual runs always refresh the archive.

All profiles use the [cass fork](https://github.com/altaywtf/coding_agent_session_search).
Its index includes Codex SQLite history when a rollout is missing, including
recovered threads. Run `cass index` to refresh the archive before a lookup.
Use `printf '%s\n' 'search terms' | cass recall --workspace "$PWD"` for original
prompts. Add `--all` to include delegated and synthetic prompts.

The two most recent verified snapshots (`latest.jsonl` and `previous.jsonl`)
contain private messages, tool output and metadata in plaintext. Keep them
outside Git. For device loss, include the directory in an encrypted backup.
These snapshots recover searchable conversations, not native agent state.

Restore to a new directory without scanning live sources:

```sh
dir="$HOME/.local/state/dotfiles/transcripts"
restore=$(mktemp -d)
cass archive verify "$dir/latest.jsonl"
cass archive import "$dir/latest.jsonl" --archive-id local --include-private \
  --output "$restore/agent_search.db" --rebuild-index
cass search "search terms" --data-dir "$restore"
```

### Encrypted Off-Device Backups

To opt in, configure `~/.config/fnox/transcripts.toml` with secret references
for `RESTIC_REPOSITORY`, `RESTIC_PASSWORD` and backend credentials. Use a
dedicated repository for each trust boundary. Keep the password in a vault
accessible during recovery. Initialize a new repository once:

```sh
config="$HOME/.config/fnox/transcripts.toml"
fnox -c "$config" exec -- restic init
```

The job uploads `latest.jsonl` after verification. The next scheduled run retries
a failed upload. Remove the config to stop uploads.

Remote snapshots have no expiry. The job never removes a remote snapshot.
Keep the repository free of object expiry rules. Losing the machine requires
the repository credentials and encryption password from the vault.

Codex can retain messages in SQLite after deleting its rollout files. To
include the entire local Codex thread history in a separate daily encrypted
snapshot, enable it only on a machine whose whole Codex store belongs in this
repository:

```sh
touch "$HOME/.local/state/dotfiles/transcripts/codex-history"
mise run maintenance:transcript-history
mise run maintenance:transcript-health
```

Remove the `codex-history` marker to stop that job. The `enabled` marker
controls both scheduled jobs. Health verifies local exports and checks live
per-host snapshots for gaps over 48 hours. It reports count drops and bytes
added by the latest snapshot. A snapshot listing does not test recovery.

List snapshots and recover one by ID into an empty directory:

```sh
config="$HOME/.config/fnox/transcripts.toml"
fnox -c "$config" exec -- restic snapshots --tag transcripts --tag codex-history --tag transcript-recovery
fnox -c "$config" exec -- restic restore "$id" --target "$(mktemp -d)" --verify
```

For `codex-history`, open the restored files together in an isolated directory.
Run this from the restored `history-staging` directory for each history file:

```sh
test -f thread_projects.sqlite && sqlite3 -readonly \
  'file:thread_history_1.sqlite?immutable=1' <<'SQL'
PRAGMA quick_check;
ATTACH 'file:thread_projects.sqlite?mode=ro' AS projects;
PRAGMA projects.quick_check;
SELECT p.cwd, p.source, count(DISTINCT h.thread_id)
FROM thread_items h LEFT JOIN projects.threads p ON p.id=h.thread_id
GROUP BY p.cwd, p.source;
SQL
```

Use `immutable=1` only on a standalone restored copy. `source='subagent'`
marks delegated sessions. A null path means missing or conflicting attribution.
Keep unknown sources and unmapped threads out of scoped results. Older
snapshots without `thread_projects.sqlite` still contain messages. Recover
attribution only from a trusted matching state database. Never install the
project map as a live state database.

## Host Hygiene

Preview before deleting anything:

```sh
mise run maintenance:hygiene
mise run maintenance:clean # apply with the updater idle
```

Read-only activity may leave no timestamps, so lock active work or exclude an
owning clone:

```sh
git worktree lock --reason "active agent task" <path>
git worktree unlock <path> # when finished
git config --local dotfiles.hygiene skip # exclude this owning clone
git config --local --unset dotfiles.hygiene # include it again
```

## Logs and Alerts

```sh
tail -n 80 ~/Library/Logs/dotfiles/software-update.log
tail -n 20 ~/Library/Logs/dotfiles/software-update-history-*.log
tail -n 100 ~/Library/Logs/dotfiles/hygiene-*.log
journalctl --user -u dotfiles-software-update   # Linux; other logs in ~/.local/state/dotfiles/logs/
```

- Receipts live at `~/.local/state/dotfiles/updates/<job>.json`. A `running`
  receipt does not prove the process is alive; compare it with the scheduler.
- The latest timeout report is
  `~/.local/state/dotfiles/updates/diagnostics/software-update-timeout.json`.

For failure email on always-on hosts, provision an owner-only
`~/.config/dotfiles/update-alerts.json` through the host's secret owner. `AlertConfig` in [run.ts](../maintenance/run.ts) owns
its fields; the endpoint is a Cloudflare Email Sending `send` URL. A scheduler that never starts, or a sleeping or powered-off host,
sends nothing; check `maintenance:status` for freshness.

## Disable, Reload, and Recover

```sh
mise run maintenance:status
mise run maintenance:disable
```

- macOS: to reload changed plists, wait for idle, disable, apply dotfiles, then
  enable. Keep the standard process class so transcript indexing can read
  the list of open files before its deadline. Script-only changes need no reload.
- Linux: `./dotfiles apply` reloads changed units.
- An interrupted run leaves its receipt at `cleanupComplete: false`, and later
  runs exit `125` until the host reboots or the receipt is removed. Inspect
  logs, package state, and leftover processes; once the previous update and its
  children have stopped, remove
  `~/.local/state/dotfiles/updates/software-update.json`.
- Never delete Homebrew locks during another package run.

## Headless Devbox Updates

On Linux, `maintenance:enable` plus lingering is the whole enrollment. On a
Mac, apply the owner's devbox profile in a persistent checkout, disable the
user's GUI updater, then as admin:

```sh
sudo node bootstrap/darwin/install-devbox-service-daemons.ts \
  --user example --software-updates \
  --updates-repository /Users/example/projects/dotfiles   # add --check to validate
```

- The user must own the Homebrew prefix and the checkout.
- `maintenance:disable` fails while the system updater is loaded; only an
  administrator can stop it.
- `maintenance:update` needs the
  [devbox sudo](devbox.md#sudo-without-a-plaintext-password-file) helper or a
  sudo prompt. `kickstart` without `-k` preserves active runs:

```sh
launchctl print system/local.dotfiles.software-update.example
sudo launchctl kickstart system/local.dotfiles.software-update.example
```

To reload, wait for idle, then disable and boot out each affected label and
re-enroll. To return to GUI updates, also remove the system plist before
`maintenance:enable`.

```sh
sudo launchctl disable system/local.dotfiles.software-update.example
sudo launchctl bootout system/local.dotfiles.software-update.example
```

## Check Available Updates

```sh
mise run maintenance:check        # pending updates
node maintenance/check.ts --fresh # force a live macOS scan
mise run maintenance:verify       # adds bootstrap verification
```

Template pins not yet applied stay pending even when `mise outdated` is empty.

Mise waits one day by default. Its [tool exemptions](../chezmoi/private_dot_config/mise/config.toml.tmpl)
let Node and Python patch and minor updates install as soon as Renovate opens them.
Mise exemptions apply to whole tools. Renovate still gates major updates.
Review [Blood updates](../renovate.json) manually while the compiler is in pre-alpha.

## Development Workload Diagnostics

On macOS, as the development user, `node maintenance/workloads.ts` lists
candidate test workers, daemons, and VM helpers read-only. Confirm ownership
and current use before stopping anything.

## GitHub Authentication

Mise reads GitHub credentials from `gh auth token` through the
[credential helper](../chezmoi/private_dot_local/private_libexec/private_dotfiles/private_executable_mise-github-token).
On rate-limit or auth errors, run `gh auth login --hostname github.com`;
`mise token github` shows the selected source, masked. Scheduled runs need the
user's credential store unlocked.
