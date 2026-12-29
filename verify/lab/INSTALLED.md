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
tools=('rust[profile=default]@1.101.0' chezmoi@2.75.0)
run() { mise --no-config x "${tools[@]}" -- "$@"; }
export CARGO_BUILD_JOBS=3
mkdir "$work/source"
git archive HEAD | tar -x -C "$work/source"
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

Each trial uses fresh private homes. `Transaction::begin(plan maintain)` reads
`devbox personal` on Linux or `workstation personal` on macOS. `apply_managed`
renders only the scheduler templates, timer and ignore rules. The disabled home
has the real `software-update.disabled` preference before both renders. It must
stay unloaded and produce no invocation or receipt. This models the operator's
decision to leave updates off; it does not call the production enrollment CLI.

The enabled home runs the built CLI at the first checkout's `dotfiles` path.
After unloading, the lab renders the same templates from a second checkout,
removes the first executable and deletes the previous evidence. It checks the
new path before running again. A shell recorder at the absolute Topgrade path
captures the running receipt and arguments. Both calls need matching running
and finished receipts, distinct start times, exit zero and one full invocation.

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

The harness loads only allowlisted arguments under a random `org.example.job-lab-*`
name. It compares `launchctl print` or `systemctl --user show` before each
manual start. It uses a triggerless LaunchAgent or a runtime-only service and
one-day timer, never the shipped calendar. Linux reloads the disposable user
manager. Each pass unloads the label and checks absence. Discard the runner on
failure or interruption. This does not exercise automatic timing, login
persistence, a system daemon, or the release launcher.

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
