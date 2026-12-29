# Installed Update Job Rehearsal

Use [installed.rs](installed.rs) on a disposable non-root account. Start at the
checkout root with mise and a native build toolchain. Use reviewed sources only:
the old bridge, templates and candidate CLI execute code. The base `b058073c`
still installs Node jobs. Supply `CANDIDATE` as the absolute checkout path of the
reviewed native templates, or use `$PWD` once those templates land. Build the
CLI from the revision under test. A local template preview alone does not prove
that a published release or a platform manager works.

## Build and Run Offline

Use Bash. The old revision must be available locally. The build needs public
downloads; the rehearsal itself requires no network, secrets or account setup.

```bash
set -euo pipefail
umask 077
: "${CANDIDATE:?set the native template checkout path}"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/old"
git archive b058073cd9aebf043062b153fec2974e1dccbfc8 chezmoi maintenance/run.ts \
  maintenance/topgrade-config.ts package.json | tar -x -C "$work/old"
tools=('rust[profile=default]@1.101.0' "node@$(cat .node-version)" chezmoi@2.75.0)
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
trial() { run "$d/installed-lab" "$1" "$work/old" "$2" "$(run sh -c 'command -v node')"; }
trial offline "$CANDIDATE"
```

Each trial uses fresh private homes. `Transaction::begin(plan maintain)` reads
`devbox personal` on Linux or `workstation personal` on macOS. `apply_managed`
renders only the scheduler templates, timer and ignore rules. The disabled home
has the real `software-update.disabled` preference before both renders. It must
stay unloaded and produce no invocation or receipt. This models the operator's
decision to leave updates off; it does not call the production enrollment CLI.

The enabled home first runs the actual Node bridge against an active candidate.
The fixture places the built CLI directly at the checkout's `dotfiles` path to
avoid release downloads. Only a shell recorder exists at the absolute Topgrade
path. It captures the running receipt and payload arguments. After unloading,
the lab removes the old entrypoint, Node link and previous evidence before
running the new caller. Both runs need matching running and finished receipts,
exit zero and exactly one full payload invocation.

## Hosted Manager Pass

Use a separate manually dispatched job on each fresh GitHub-hosted Ubuntu and
macOS runner, with no credentials, a short job timeout and read-only checkout.
Set `LAB_RUNNER_ENVIRONMENT` from `${{ runner.environment }}` in the step's
`env`. Pin `runs-on` to a GitHub-hosted image. Never set the context value by hand.
Run the previous block and the following in the **same Bash step**:

```bash
export LAB_DISPOSABLE=installed-jobs-only
trial hosted "$CANDIDATE"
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

The parser test checks stale and truncated arguments on both platforms without
calling a manager. In the same offline shell, substitute the old templates for
the candidate and require the specific refusal:

```bash
if trial offline "$work/old" >"$work/stale" 2>&1; then exit 1; fi
grep 'unexpected installed caller' "$work/stale"
```
