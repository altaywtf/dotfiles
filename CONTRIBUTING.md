# Contributing

## Prepare

The stable [./dotfiles](dotfiles) launcher uses mise to install and verify
the published Rust CLI. `maintain` applies the saved profile. For unpublished
bootstrap changes, [test the candidate](#test-a-native-candidate) directly.

Install the [platform prerequisites](docs/bootstrap.md) and clone the repo.
In each checkout or worktree, prepare for development without applying a profile:

```zsh
mise --no-config use --global $(sed -nE 's/^"?(chezmoi|shellcheck|github:jdx\/arbitre|gitleaks|trufflehog)"? = "([^"]+)"$/\1@\2/p' chezmoi/.chezmoitemplates/mise.toml)
mise trust
```

### Test a Native Candidate

For native checks alone, start in a clean checkout with mise and age
(`age-keygen` on PATH for the identity tests) and run `mise trust`.
Run [`mise run check:native`](mise.toml) to test with pinned Rust, chezmoi and Recall.
Install `sqlite3` for synthetic history fixtures and independent restore checks.
Cargo compiles the release CLI and test targets once. Mise then runs unit tests,
doctests and three groups of integration tests in parallel. On disposable CI
runners, `check:scheduled` uses the same build to test installed callers and
restore synthetic backups. Both checks must pass before CI uploads the archive.
[`mise run package:native`](mise.toml) includes `check:native` and tests the archive with temporary
pins and a local mirror. The [native launcher](bootstrap/native/launch.sh)
uses `prepare` to verify the executable without running it.

The [candidate](bootstrap/native/src/lib.rs) supports `diff`, `apply`, `check`
and `maintain`. `profile` reads the saved selection. From the checkout root,
`bootstrap/native/target/release/dotfiles plan apply devbox --personal`
previews a transition as JSON. `apply` writes profile state. Use unsigned
candidates only in disposable accounts. Close editors before applying files:
an edit during chezmoi replacement can escape backup.

On Linux with Docker, test the packaged candidate from the checkout root
using the [Ubuntu sandbox](verify/sandbox.sh):

```sh
mise run package:native
mise run verify:sandbox base --candidate "bootstrap/native/target/dotfiles-Linux-$(uname -m).tar.gz"
```

### Measure the Migration

Run the [lab](verify/lab/main.rs) as a non-root user on an idle disposable
Linux x64, Linux ARM64 or macOS ARM64 runner. Use a full checkout, the
[CI mise version](.github/workflows/verify.yml) and a native build toolchain.
Allow public downloads for setup. No profile, credentials or Docker are needed.

```sh
mise trust
out=$(mktemp -d)
MIGRATION_LAB_OUTPUT="$out/measurements.json" mise run check:migration-lab
```

Use a fresh absolute output path. Without it or a control, `verify:fast` skips
the lab before compilation. The task alternates five runs each of the pinned
[baseline release](verify/lab/fixture.rs) and the local release build on the same machine. It saves both
sets of samples, medians and ranges in microseconds. Record runner image and
queue time separately. Upload only the measurements JSON as a CI artifact.

The [fixtures](verify/lab/fixture.rs) exercise a small `base` profile with real
mise, chezmoi and Git. Both CLIs install the same native `--version` probe
at the profile Node path. The JSON `node` field records the simulated profile
pin. Compare only paired runs from this lab: the smaller archive and faster
probe change timings from earlier runs with real Node. Profile sandboxes
still exercise real Node separately.

The cold install uses a local archive mirror;
the public release download is timed separately. Repeat apply and missing
Node repair use the cached CLI. Update recovery times a failed download after
fast-forward and a successful retry. A second cached update checks stability.
Codex, Homebrew and service managers are stand-ins. Keep the full profile
sandboxes and signed release checks for integration coverage.

Investigate any `BENCHMARK` median increase above 10%. A `BEHAVIOR` failure
stops the comparison. Run these controls separately; each must fail:

```sh
mise run check:migration-lab --control lost-backup  # BEHAVIOR: missing .zprofile backup
mise run check:migration-lab --control delay        # BENCHMARK: repeat-apply regression
```

### Change the CLI and Its Configuration

Machines run the files of `verified` with the CLI release named in
[bootstrap/native/release](bootstrap/native/release). The two move separately:

- A merge that changes a file machines read runs the [update test](.github/workflows/update.yml),
  then moves `verified`. Nothing is built or published.
- A [CLI release](#release-the-cli) reaches machines when a pull request changes that
  version. Renovate opens and merges it. To be faster, open it yourself with a `ci:` title.
- If a change needs both, land them in this order: CLI support that still accepts
  the old configuration, its release, then the new version and configuration together.
- `mise run check:pinned` finds configuration, tasks and launcher calls that the
  named release rejects. It can't see what the CLI probes only after an install.
- Data compiled into the CLI, such as [apps.toml](bootstrap/darwin/apps.toml),
  waits for the next release. The pull request check says so.

### Release the CLI

A merge never publishes. One run releases the CLI with everything merged so far:

```sh
gh workflow run release.yml --ref main
```

Agents start it only when the user asks for a release.

- It runs every check, slow ones included, on its own commit. If one fails, it publishes nothing.
- It never moves `verified`. After it publishes, [adopt the version](#change-the-cli-and-its-configuration).
- Runs never overlap. A second run waits for the first.
- A run on any other ref fails and checks nothing. To only check a branch, run
  [`verify.yml`](#deliver), which has no write access.

### Publish With Wax

In a release run, Wax plans the next `v*` from the latest
immutable release. Breaking changes bump the major version, features bump
the minor version and fixes, performance changes, reverts, chores, builds,
dependency updates (`deps`) and refactors bump the patch version.
Docs, tests and CI alone need no new version.
The [stable track](wax.json) owns the version of all three binaries. The
Cargo package version is internal. No manual signer dispatch is needed.

The [publisher](.github/workflows/release.yml) uses the archives tested
in the same run. Only the `dotfiles-signing` job receives Apple credentials.
The build wraps the tested Apple Silicon executable and repository icon in
`dotfiles.app`. The pinned signer verifies the ZIP digest, signs the app and
staples its notarization ticket without checking out or running caller code.
The macOS archive includes the app and license. The launcher verifies and
runs the CLI inside the bundle because its signature covers `Info.plist`.
Each platform installs its final archive in a clean home.
The workflow attests the archives and publishes them with checksums using
the repository token in the `release` environment.

After Wax inspects the immutable release, CI checks the platform files.
A release never moves `verified`; [adopt it](#change-the-cli-and-its-configuration)
to roll it out. The first launch of a version needs GitHub access to cache that
platform's checksums. Later runs verify the cached executable offline.

`v14.48.0` is permanently reserved. Never reuse its tag.
Update the Wax version and Linux x64 archive digest together. Review
the signing workflow and its installer before changing their pinned revision.

If publication stops, inspect the original run, tag and draft first. Keep
the original release artifact. Re-run failed jobs for read-only inspection
after a write attempt. Never move a tag or upload replacement assets.

## Verify

`mise run check:static` applies the base profile with chezmoi in a disposable
home and checks contents, permissions and repair. Run the optional
[mise comparison](bootstrap/managed/README.md#reproduce-the-comparison) with
`mise run compare:static` when evaluating a change of file manager. Keep
chezmoi as the only live writer until edited files and replaced links have
the same backup and recovery behavior.

```zsh
mise run verify:fast          # repository checks without compiling Rust
mise run check:edit           # type-check the native CLI and tests between edits
mise run check:native         # format check, Clippy and native tests
mise run verify               # also scans Git history for secrets (needs trufflehog)
```

The `check:*` tasks in [mise.toml](mise.toml) are the checks; run one with
`mise run check:shell`. Put integration tests in
[bootstrap/native/tests](bootstrap/native/tests) so Cargo discovers them.

The formatting and unused-dependency tasks fetch dprint and cargo-machete
on demand. Update their inline versions in [mise.toml](mise.toml) manually
and run `mise run verify:fast` in a clean checkout after either change.

History cannot drop a committed false positive. After review, pin it by commit,
file, line, and detector in
[trufflehog-allowlist.json](audit/secrets/trufflehog-allowlist.json) and tag the
live line `trufflehog:ignore`.

## Deliver

- Use Conventional Commits; update the [owning guide](README.md#guides) when behavior changes.
- PRs run only the required Ubuntu `verify` job of [verify.yml](.github/workflows/verify.yml): `verify:fast`, the checkout with its pinned CLI (`check:pinned`), the Rust checks and native tests in an unoptimized build, and the secret scan. Changes to guides alone skip the Rust build.
- Deep checks are optional before merging. Run them on the branch for macOS, profile or release changes, and run the Windows checks for every change under [bootstrap/windows](bootstrap/windows); they never publish:

  ```sh
  gh workflow run update.yml --ref <branch>   # update a Linux machine and a Mac with the released CLI
  gh workflow run verify.yml --ref <branch>   # packages, native tests and profile sandboxes
  gh workflow run windows.yml --ref <branch>  # Windows tests and restore
  ```

- Run `mise run verify` before a direct push. In a release run, each platform starts its sandbox checks when its archive is ready, and publication waits for all of them. Windows checks run only by hand, in the run that [builds the Windows executable](bootstrap/windows/README.md#tested-ci-artifact).
- After a merge that changes a file machines read, [follow the update](docs/software-updates.md#follow-a-commit-to-verified) until `verified` contains it. Other commits ride along with the next one.
- A new workflow blocks merges only after you add it to the ruleset.
