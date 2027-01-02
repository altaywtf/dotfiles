# Software Updates

Topgrade updates installed software and applies the enrolled profile, on a
launchd agent (macOS) or systemd user timer (Linux).
The [Rust scheduler](../bootstrap/native/src/schedule.rs) handles enrollment,
status and on-demand requests;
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

The mise tasks call `./dotfiles schedule` with `enable`, `disable`, `status`
or `run` (`maintenance:update`). Replace direct calls to the removed
`maintenance/schedule.ts` and platform scripts with these commands. Enroll a
full checkout on local `main` tracking `origin/main` at the approved revision.
The first invocation of each CLI release needs mise and network access to verify it.
User jobs call `./dotfiles software-update`. Before upgrading an older
checkout, let the current Topgrade run finish and
[check the loaded command](#recover-an-older-schedule). Leave disabled jobs off.

If a change is in progress, wait for it to finish before checking status
again. If status reports an incomplete change, the scheduler may already
have acted. Retry the same command to finish recording the result, or run
`./dotfiles schedule disable` to keep updates off. Check status again.

- Linux needs systemd lingering (`sudo loginctl enable-linger <user>`), or the
  timer stops at logout.
- Runs get no sudo or interactive input; privileged installers may need an
  operator run. OS installs, reboots, and [Xcode](mobile-and-tv-development.md)
  stay manual.
- Leave updates off on a Mac where someone else manages Homebrew: Topgrade
  upgrades every formula and cask, also those in `external-homebrew.plist`.
- Separate `topgrade` or `brew` processes can overlap a run; check for idle
  before interactive package work.

## Dotfiles Convergence

[`./dotfiles converge`](../bootstrap/native/src/transaction/converge.rs) requires an existing `verified`
branch on `origin`. The [update test](../.github/workflows/update.yml) advances
`verified` to each tested commit. The updater fast-forwards
local `main` only to `origin/verified`. Checking out `verified` directly
skips convergence because it is not the default branch. A
[source archive](bootstrap.md#source-archive-without-git) cannot follow Git updates.

It skips a checkout that is dirty, detached, diverged or ahead of `verified`, with
only a warning. A checkout that pulled `main` can stay ahead for a while, so let
the updater move it. Preserve local work; a pushed commit applies once it reaches `verified`.
[Agent source](agents.md#local-settings) checkouts get the same checks but follow
their default branch.

If applying a new revision fails, the checkout stays there and the next run
retries or takes the repair. If its launcher can't even start, the updater returns to
the previous revision, so the next scheduled run can still start.

An interrupted switch pauses managed profile changes.
Follow [Switch or Recover](profiles.md#switch-or-recover). Checkout updates,
mise trust, dependency preparation and independent Topgrade tasks can still run.

### Follow a Commit to Verified

A merge that changes a file machines read starts the `Update` workflow. It
updates a Linux machine and a Mac from the current `verified` to that commit with
the released CLI, then moves `verified`. Waiting merges collapse into the newest.
Merges of only guides, tests, CLI source or CI files outside workflows start
nothing and ride along. The [path list](../.github/workflows/update.yml) decides.

Whoever merges such a change follows it until `verified` contains it. The
repository maintainer owns automerged updates. CI sends no alert for a
missing run or a `verified` branch that stops moving.

From a full checkout, set `sha` to the full commit ID on `main`:

```sh
gh run list --workflow update.yml --branch main --limit 5
git fetch origin main verified
git merge-base --is-ancestor "$sha" origin/verified && echo "$sha is verified"
```

Trust the ancestry check over the run's color. If `verified` does not contain the commit:

- **No run:** nothing that machines read changed, or the message has `[skip ci]`.
  To move `verified` anyway, run `gh workflow run update.yml --ref main`.
- **Failed test:** use `gh run view RUN_ID` to find the first failure. Fix it on
  `main`, or rerun the failed jobs after an outage.
- **Failed or interrupted promotion:** fetch both branches again. A write
  may have succeeded even if the log ends before `After promotion:`. If not,
  rerun the job. It starts from the current `verified`. Never push `verified` by hand.

For a bad commit that already reached `verified`,
[revert and fix forward](#disable-reload-and-recover).

To time delivery, measure from the pull request's `createdAt` to `completedAt`
of the first successful `Advance verified` job that covers its commit:

```sh
gh pr view PR --json createdAt,mergedAt,mergeCommit
gh run view RUN_ID --json jobs --jq '.jobs[] | select(.name | startswith("Advance verified")) | [.conclusion, .completedAt] | @tsv'
```

Machines update later, on their own schedule. Confirm one with its checkout
revision and [receipt](#logs-and-alerts).

### Recover an Older Schedule

If the checkout advanced and maintenance failed after `maintenance/run.ts`
was removed, the old job cannot repair itself. From the persistent checkout
as its owner, confirm that `./dotfiles --help` lists `schedule`. Run
`./dotfiles prepare` and then `./dotfiles schedule status`. Note whether
updates were enabled before the failure. Status can exit nonzero for a
disabled, obsolete or interrupted job.

For a user timer or LaunchAgent, wait for any active update to finish.
Disable the old job before refreshing the managed files:

```sh
./dotfiles schedule disable
./dotfiles maintain
```

Stop on any error. Check that `ExecStart` in
`~/.config/systemd/user/dotfiles-software-update.service` or `ProgramArguments`
in `~/Library/LaunchAgents/local.dotfiles.software-update.plist` now calls
this checkout's `dotfiles software-update`. Leave disabled jobs off. Only
if you want to resume updates, run `./dotfiles schedule enable` and then
`./dotfiles schedule status`. Enabling can start an update immediately.
For a system LaunchDaemon, ask the administrator to refresh and reload
the job through host provisioning instead of enrolling a user agent.

On Apple silicon, `./dotfiles software-update` runs Topgrade from
`~/Library/Application Support/dotfiles/dotfiles.app`. The launcher verifies
the pinned executable and the app signature before switching versions at
that path. The first run may prompt for **Privacy & Security → App Management**.
Approve `dotfiles` if you want it to update apps. If the prompt returns, record
the time and release version so you can match it to the updater log.

If the installed app fails verification, stop the schedule and move that app
aside for inspection. Run `./dotfiles schedule enable` to resume. The next
update installs a verified copy. Leave an intentionally disabled schedule off.

If macOS reports `Reload required`, compare the arguments in
`launchctl print "gui/$(id -u)/local.dotfiles.software-update"` with the
plist. On Linux, use `systemctl --user show dotfiles-software-update.service
-p ExecStart`. A stale loaded command still needs the repair above, even
when the file on disk is current.

Avoid running Topgrade directly with the obsolete `no_self_update` setting:
Topgrade 18 can ignore the configured step list and run unrelated updates.

## Portable Windows Transcript Sources

Build the [Windows executable](../bootstrap/windows/README.md#build).
As the enrolled user, run this from the checkout root in PowerShell 7.
Replace `NEW_DIRECTORY` with a new directory outside the source trees in
private, encrypted storage. It inherits the parent directory's permissions.

```powershell
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
.\bootstrap\windows\target\release\dotfiles-windows.exe --portable-sources NEW_DIRECTORY
```

For an existing backup job, keep the working command and its checkout
available until you verify a separate backup and restore with the new
executable. Then update only the staging command to use the executable's
absolute path and `--portable-sources`. Keep the same enrollment, encrypted
repository, snapshot tag and retention policy. Preserve previous snapshots.

The command stages OpenCode sessions, messages and parts, Claude project JSONL,
Codex rollouts (including archived sessions) and any Codex thread history
databases with a project map. It excludes the OpenCode account and credential
tables and strips top-level `native` and `credentialID` from OpenCode messages
and parts. Transcript text can itself be sensitive. This job requires all three
clients at their default locations so a missing source cannot silently pass.
Review `unavailable` (unreadable Codex state databases) and `unmapped`
(threads without a unique project) before relying on project associations.

Upload only a successful staging directory to encrypted restic with the
`transcript-sources` tag. On failure, retry in a fresh directory. Check that
the latest remote snapshot is recent and verify it from a separate restore:

1. Restore a specific snapshot with `restic restore ID --verify --target NEW_DIRECTORY`.
2. In the restored tree, locate the directory containing `.claude`, `.codex`
   and `.local`. Never point a running agent at these files.
3. In an isolated account on a machine with Recall installed, set `HOME` to
   that directory, unset `XDG_DATA_HOME`, `CLAUDE_CONFIG_DIR` and `CODEX_HOME`,
   and set `RECALL_HOME` to a new private directory. Run `recall index`,
   `recall export NEW_ARCHIVE_DIRECTORY` and `recall verify ARCHIVE_FILE`.
   Compare counts by provider with the restored sources. OpenCode idle and
   switch events are excluded. Check any native history files as described below.

## Local Transcript Archives

After applying the profile, run a manual snapshot before enabling daily
collection with the [scheduled updater](#enable-and-use):

```sh
mise run maintenance:transcripts
dir="$HOME/.local/state/dotfiles/transcripts"
touch "$dir/enabled"
```

[The job](../bootstrap/native/src/transcripts.rs) indexes the local agents with
[Recall](https://github.com/uinaf/recall) and exports one verified archive to
`recall/` in that directory. Use separate OS accounts for separate archives.
Remove the `enabled` marker to stop scheduled collection. Manual runs always
refresh the archive.

Agent sync installs the lookup skill that Recall ships.

The archive holds private messages, tool output and metadata in plaintext. Keep
it outside Git. For device loss, include the directory in an encrypted backup.
It recovers searchable conversations, not native agent state.

Restore only fills a new index. On a new machine, restore before the first
`recall index`:

```sh
recall restore "$archive" --to "$HOME/.local/share/recall"
```

`recall restore` also reads the older cass snapshots (`latest.jsonl`) in the
remote repository.

### Encrypted Off-Device Backups

To opt in, configure `~/.config/fnox/transcripts.toml` with secret references
for `RESTIC_REPOSITORY`, `RESTIC_PASSWORD` and backend credentials. Use a
dedicated repository for each trust boundary. Keep the password in a vault
accessible during recovery. Initialize a new repository once:

```sh
config="$HOME/.config/fnox/transcripts.toml"
fnox -c "$config" exec -- restic init
```

The job uploads `recall/` after verification. The next scheduled run retries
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

The job runs `recall snapshot codex --to DIR` in private staging. This
includes raw records outside Recall's searchable index. Dotfiles uploads
the verified history files and project map with Restic. The raw snapshot
does not change Recall's indexing preferences.

Remove the `codex-history` marker to stop that job. The `enabled` marker
controls both scheduled jobs. Health verifies local exports and checks live
per-host snapshots for gaps over 48 hours. It reports count drops and bytes
added by the latest snapshot. A snapshot listing does not test recovery.

### Scheduled Runs With Verification

A scheduler can request history, archive and remote verification in one
command. First configure and initialize the encrypted repository above.
As the owner, enroll once from the checkout:

```sh
./dotfiles transcripts --enroll                      # searchable archive only
./dotfiles transcripts --enroll --discover-history   # also the whole Codex store
```

Use `--discover-history` only where the whole Codex store belongs in this
repository. A custom `CODEX_HOME` must be absolute. After enrollment, use
the same directory for scheduled runs and separate history uploads.
Check the installed commands with `./dotfiles transcripts --help`. Then schedule:

```sh
./dotfiles transcripts --scheduled --verify
```

It exits 0 only after a verified backup, so a job can record its last success
from the exit status. A disabled schedule makes it fail without a backup.
Stop the job itself when you turn the schedule off.

- Enrollment also turns on the scheduled Topgrade steps. Its history step
  and `--scheduled --verify` both discover the first database. They share
  markers, receipts and locks, so a source normally uploads once a day.
- Repeating an enrollment leaves the markers and records alone. Removing a
  marker after enrollment disables that source. `--enroll` also refuses
  to recreate missing markers when it finds older backup data or receipts.
  A previous opt-out can leave no trace. Check with the owner before first
  enrollment. If a backup is running, let it finish and retry enrollment.
  An interrupted enrollment can look like an opt-out. To resume, the owner
  can create the marker named in the error and repeat the enrollment command.
- Both commands need a nonempty config. The config, its two parent
  directories, the state directory and the markers must belong to the user,
  without group or world write access. Links are refused. Markers can be empty.
- Discovery looks in `CODEX_HOME` for regular files named
  `thread_history_N.sqlite`, where `N` is a number. It reports how many similar
  names it ignored. Until the first match, a run says that no database exists
  and can succeed with the archive alone. That match makes history required. If the last
  database disappears, every later run fails, even on a day with a backup.
- Each upload rechecks consent. Removing a marker cannot cancel an upload
  already in progress. If one source fails, the other can still upload.
  The run then fails without checking the remote.
- If fnox fails, the error names the upload or listing step and includes
  the exit status. Recall errors name the index, export or verify step. A
  `reported:` hint means the command printed a known phrase. It may come from
  fnox, restic or Recall. The job hides the full output because it can
  include private paths and credentials.
- Verification includes the `--health` checks. For new verified uploads it
  also matches the snapshot IDs on the receipts against the repository.
  Earlier history receipts have no ID and require a snapshot from today.
- After a config change, the next run uploads both sources again. It cannot
  see a repository change behind an unchanged secret reference. After one,
  run `touch ~/.config/fnox/transcripts.toml`.

To turn history off, remove `codex-history` and `codex-history-discovery` from
the state directory. Verification then fails while the repository still lists
history snapshots from this host.

A lost connection can hide a finished upload. The next verified run looks for
a snapshot that lists every file with the recorded path, size, inode and
timestamps, and accepts it instead of uploading again. It checks interrupted
uploads from today only. If the repository cannot answer, the run fails
without another upload and the next one asks again. If no snapshot matches, it
uploads again. An orphaned upload that finishes later leaves a duplicate
snapshot, which is safe to keep. The separate commands never ask. They upload
again after any interruption.

To return an existing scheduler to separate commands, wait for the current run
to finish and restore them in this order:

```sh
./dotfiles transcripts --history --scheduled
./dotfiles transcripts --scheduled
./dotfiles transcripts --health
```

The scheduled commands exit 0 when disabled, so take the success signal from
`--health`. Keep the markers, receipts and snapshots. Older releases use the
same ones and ignore the enrollment and upload records. They do not discover
history: if `codex-history` is missing, create it once a database exists.

### Inspect and Recover Snapshots

After an interrupted upload, the native history command moves conflicting
staged files into a private `history-recovery-*` directory and prints its
path. Treat those copies as private. Review them before removing them, and
verify the replacement snapshot first.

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

Run `./dotfiles hygiene --worktrees` on macOS or Linux, or
`dotfiles-windows.exe hygiene --worktrees` on [Windows](../bootstrap/windows/README.md#worktree-report).
This prints private JSON without starting a grace period, changing refs or
running cache cleanup. The command rejects `--apply` and `--scheduled`.

The report starts from owning clones under `~/projects` and follows Git's
registrations, including OpenCode, Codex, Claude and `~/.worktrees`. It lists
other locations without entering them. A local `dotfiles.hygiene=skip` excludes
an owner. Each row shows the branch, upstream when checked, and what held the
checkout. Missing local history stays unknown until the next normal sync.
An incomplete inspection returns a failure; check `errors` in the JSON.

`ancestor` means the remote default branch contains the commit. `squash` and
`combined` mean the full change matches all or part of a single commit among
the last 512 non-merge commits since the common base. The comparison includes
paths, file modes and both blob IDs. `outputs` lists ignored dependency and
tagged Cargo directories beside tracked manifests and lockfiles.

On Unix, `review` means the checkout passed those checks and appears idle for
three days. This can include branches tracking `origin/main`. Check session
activity, unpublished history and ignored evidence before removing anything.
The report never authorizes deletion or expands scheduled cleanup roots.

Preview before deleting anything:

```sh
mise run maintenance:hygiene
mise run maintenance:clean # apply with the updater idle
```

Scheduled hygiene runs at most once every three days after a successful run.
The first eligible scan starts a separate three-day grace period. A changed
HEAD or lost eligibility restarts it. Recent checkout or Git metadata changes
also defer removal. Scheduled cleanup protects live upstreams and retains
worktrees with ignored files outside `node_modules`. The hygiene log names the commit of each removed
squash-merged branch; restore it with `git branch <name> <commit>`.

Read-only activity may leave no timestamps, so lock active work or exclude an
owning clone:

```sh
git worktree lock --reason "active agent task" <path>
git worktree unlock <path> # when finished
git config --local dotfiles.hygiene skip # exclude this owning clone
git config --local --unset dotfiles.hygiene # include it again
```

Hygiene expires Codex visualizations after 30 days. It leaves `.tmp` alone
because Codex stores installed marketplaces there. Active and archived
sessions stay until you delete them. [Transcript archives](#local-transcript-archives) preserve
searchable conversations, but cannot restore a resumable session.

Each Docker builder manages its own cache. Hygiene leaves the active Docker
context alone. On macOS, hygiene still deletes unavailable simulators,
including their app data.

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

For Telegram failure alerts on always-on hosts, provision an owner-only
`~/.config/dotfiles/update-alerts.json` through the host's secret owner.
The [alert destination](../bootstrap/native/src/updates/alerts.rs) requires
`botToken` and `chatId` strings. A scheduler that never starts, or a sleeping or powered-off host,
sends nothing.

### Inspect a Failed Launch

Receipts and Telegram alerts start inside the verified CLI. If mise is
missing or the launcher cannot download or verify the release, the job can
exit before Topgrade starts. It sends no alert and leaves any previous
receipt and alert state unchanged. A recent success can belong to an earlier
run. `maintenance:status` uses the same launcher and can fail too.

As the job owner, check the last exit and logs directly. An active timer or
loaded job alone does not tell you whether the last update succeeded.

Linux:

```sh
systemctl --user show dotfiles-software-update.service -p Result -p ExecMainStatus -p ExecMainExitTimestamp
journalctl --user -u dotfiles-software-update.service -n 80 --no-pager
```

On macOS, inspect the login agent or, for a headless devbox, the system
daemon. Look for `last exit code` and check the log for launcher errors.

```sh
launchctl print "gui/$(id -u)/local.dotfiles.software-update"
launchctl print "system/local.dotfiles.software-update.$(id -un)"
tail -n 80 ~/Library/Logs/dotfiles/software-update.log
```

Compare the latest attempt with `startedAt` and `finishedAt` in
`~/.local/state/dotfiles/updates/software-update.json`. The file can be
missing if the first launch failed. Once the cause is fixed, run
`./dotfiles prepare` from the enrolled checkout and check for a fresh
receipt after the next scheduled run.

## Disable, Reload, and Recover

```sh
mise run maintenance:status
mise run maintenance:disable
```

If the launcher cannot start or the command fails, check the service manager
directly. Wait for any enrollment change to finish and keep other operators
from changing enrollment while you stop the job. As the job owner, run each
command separately, even if an earlier command fails. Wait for running work
to finish first if you need it to complete.

On Linux, disable the timer and stop the service. Check both even if a
command fails. Expect a disabled, inactive timer and an inactive service.

```sh
systemctl --user disable --now dotfiles-software-update.timer
systemctl --user stop dotfiles-software-update.service
systemctl --user is-enabled dotfiles-software-update.timer
systemctl --user is-active dotfiles-software-update.timer dotfiles-software-update.service
```

On macOS, disable the user agent and boot it out if loaded. Confirm that
`print-disabled` lists the label as disabled and `print` reports that the
service cannot be found. A [system daemon](#headless-devbox-updates)
requires the administrator to stop it separately.

```sh
domain="gui/$(id -u)"
job="$domain/local.dotfiles.software-update"
launchctl disable "$job"
launchctl bootout "$job"
launchctl print-disabled "$domain"
launchctl print "$job"
launchctl print "system/local.dotfiles.software-update.$(id -un)"
```

These commands leave the checkout's enrollment records unchanged. Once the
release and state directory are accessible, run `./dotfiles schedule disable`
again to record the preference. Leave backups and receipts in place.

- macOS: to reload changed plists, wait for idle, disable, apply dotfiles, then
  enable. Keep the standard process class so transcript indexing can read
  the list of open files before its deadline. Script-only changes need no reload.
- Linux: `./dotfiles apply` reloads changed units.
- A finished or timed-out run stops the processes it left. If some survive, the
  run fails and the alert says how many. Later runs still start.
- A bad commit that passed CI: disable updates on affected machines, push a
  revert, wait for `verified` to move, then
  [update by hand](bootstrap.md#update-an-existing-machine). Never move
  `verified` back; updated machines would stop following it.
- If the updater cannot start after a failed update, run `./dotfiles prepare`
  in the checkout and start it again.
- Never delete Homebrew locks during another package run.

## Headless Devbox Updates

On Linux, `maintenance:enable` plus lingering is the whole enrollment.

On a Mac nobody logs in to, the host's own provisioning installs a root-owned
LaunchDaemon:

- Label: `local.dotfiles.software-update.<user>`. `maintenance:status` and
  `./dotfiles check` find it by that name.
- User: the owner of the Homebrew prefix and of the dotfiles checkout.
- Command, schedule and environment: start from the
  [login agent](../chezmoi/private_Library/LaunchAgents/local.dotfiles.software-update.plist.tmpl).
- Disable the user's login agent, so only one updater runs.

`maintenance:disable` fails while the daemon is loaded; only an administrator
can stop it. `maintenance:update` needs the
[devbox sudo](devbox.md#sudo-without-a-plaintext-password-file) helper or a
sudo prompt.

## Check Available Updates

```sh
mise run maintenance:check # a live macOS scan takes about a minute
```

It lists dotfiles commits, mise tools, Homebrew packages, App Store apps and
macOS updates, and exits non-zero if any of them could not be checked. Run one
source with `mise run updates:homebrew`. `./dotfiles check` covers drift.

If mise hides a release, check [`minimum_release_age` and its exemptions](../chezmoi/private_dot_config/mise/config.toml.tmpl).
Mise exempts whole tools. [Renovate](../renovate.json) can exempt individual update types.

## GitHub Authentication

Mise reads GitHub credentials from `gh auth token` through the
[credential helper](../chezmoi/private_dot_local/private_libexec/private_dotfiles/private_executable_mise-github-token).
On rate-limit or auth errors, run `gh auth login --hostname github.com`;
`mise token github` shows the selected source, masked. Scheduled runs need the
user's credential store unlocked.
