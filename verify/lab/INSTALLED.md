# Installed Update Job Rehearsal

Run [installed.rs](installed.rs) after fleet enrollment has moved to the native
launcher and any in-flight older commands have finished. The lab verifies a
native job reload across two checkout paths. It cannot establish fleet readiness.

## Build and Run Offline

Use Bash on a disposable non-root account with mise and a native build toolchain.
Start at the checkout root. Only run reviewed commits: the templates and CLI
execute code. The build needs public downloads. The rehearsal runs without
network access, credentials, repository packages or an application runtime.

```bash
set -euo pipefail
umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/source"
git archive HEAD | tar -x -C "$work/source"
pins="$work/source/chezmoi/.chezmoitemplates/mise.toml"
rust=$(sed -nE 's/^rust = "([^"]+)"$/rust[profile=default]@\1/p' "$pins")
chezmoi=$(sed -nE 's/^chezmoi = "([^"]+)"$/chezmoi@\1/p' "$pins")
run() { mise --no-config x "${rust:?}" "${chezmoi:?}" -- "$@"; }
export CARGO_BUILD_JOBS=3
manifest="$work/source/bootstrap/native/Cargo.toml"
cat >>"$manifest" <<'BIN'

[[bin]]
name = "installed-lab"
path = "../../verify/lab/installed.rs"
BIN
export RUSTFLAGS=-Dwarnings
run cargo test --locked --manifest-path "$manifest" --bin installed-lab
run cargo build --locked --manifest-path "$manifest" --bin installed-lab --bin dotfiles
d="$work/source/bootstrap/native/target/debug"
trial() { run "$d/installed-lab" "$1" "$work/source"; }
trial offline
```

The lab renders only scheduler files and ignore rules in fresh private homes
(`devbox personal` on Linux, `workstation personal` on macOS). It skips the
production enrollment CLI.

- **Disabled:** `software-update.disabled` must survive both renders.
  The job must stay unloaded with no invocation or receipt.
- **Enabled:** The lab replaces the checkout, removes the old executable
  and receipts, then verifies the new path. A recorder replaces Topgrade.
  Each checkout must produce one complete invocation, matching running and
  finished receipts, a distinct start time and exit zero.

## Hosted Manager Pass

Use a separate manually dispatched job on each fresh GitHub-hosted Ubuntu and
macOS runner, with no credentials, a short job timeout and read-only checkout.
Set `LAB_RUNNER_ENVIRONMENT` from `${{ runner.environment }}` in the step's
`env`. Pin `runs-on` to a GitHub-hosted image. Never set the context value by hand.
Run the previous block and the following in the **same Bash step**:

```bash
export LAB_DISPOSABLE=installed-jobs-only
trial hosted
```

[Manager guards](managers.rs) require the dispatch context, runner image,
standard runner account and owned temporary directory. These checks prevent
accidents; the workflow must enforce the runner choice. Linux needs an existing
user bus. macOS needs an existing GUI domain. Missing prerequisites fail the
pass. Do not provision a bus, enable lingering, elevate or use a personal host.

The lab checks allowlisted arguments before each manual start under a random
`org.example.job-lab-*` name. macOS uses a triggerless LaunchAgent. Linux
reloads the disposable user manager with a runtime-only service and one-day
timer. Each pass checks removal. Discard the runner on failure or interruption.
Test the shipped schedule, login persistence, system daemon and release
launcher separately.

## Controls

The parser test rejects stale native checkout paths and truncated argument lists
for both platforms without calling a manager. In the same Bash step, plant a
stale path in the disposable source after the positive runs. The lab must refuse
it before starting the payload:

```bash
for template in "$work/source/chezmoi/private_dot_config/systemd/user/dotfiles-software-update.service.tmpl" \
  "$work/source/chezmoi/private_Library/LaunchAgents/local.dotfiles.software-update.plist.tmpl"; do
  sed 's|}}/dotfiles|}}/obsolete|g' "$template" >"$template.bad"
  mv "$template.bad" "$template"
done
if trial offline >"$work/stale" 2>&1; then exit 1; fi
grep 'unexpected installed caller' "$work/stale"
```
