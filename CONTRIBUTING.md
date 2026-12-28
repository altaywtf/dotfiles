# Contributing

## Prepare

The stable [./dotfiles](dotfiles) launcher still runs TypeScript. `prepare`
uses mise to install checkout dependencies with pinned Node and pnpm.
`maintain` repeats that install before it applies the saved profile.

Install the [platform prerequisites](docs/bootstrap.md) and clone the repo.
In each checkout or worktree, prepare for development without applying a profile:

```zsh
mise --no-config use --global $(sed -nE 's/^"?(chezmoi|shellcheck|github:jdx\/arbitre|gitleaks|trufflehog)"? = "([^"]+)"$/\1@\2/p' chezmoi/.chezmoitemplates/mise.toml)
./dotfiles prepare
export PATH="$(mise --no-config where node@"$(cat .node-version)")/bin:$PATH"
mise trust
```

### Test a Native Candidate

For native checks alone, start in a clean checkout with mise and run `mise trust`.
Run [`mise run check:native`](mise.toml) to test with pinned Rust and chezmoi.
[`mise run package:native`](mise.toml) includes that check and tests the archive with temporary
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

### Publish With Wax

On a verified push to `main`, Wax plans the next `v*` from the latest
immutable release. Breaking changes bump the major version, features bump
the minor version and fixes, performance changes, reverts, chores, builds
and refactors bump the patch version. Docs, tests and CI alone skip release.
Both writers use the repository token in the `release` environment.

`v14.48.0` is permanently reserved. Leave its tag and unpublished draft
untouched. The next release includes changes since `v14.47.0` and bumps
from `v14.48.0` only for a later release-worthy change. The planner checks
public history. The protected writer must verify the private draft before
publishing. After verifying the successor, remove `--reserved`, its record
and `check-retired` together. In the same change, update the retired-draft
test in [runtime pins](verify/runtime-pins.test.ts) to require plain
`wax plan cli project` and reject leftover retirement settings.
Update the Wax version and Linux x64 archive digest together in both workflows.

If publication stops, inspect the original run, tag and draft first. Keep
the original release artifact. Re-run failed jobs for read-only inspection
after a write attempt. Never move a tag or upload replacement assets.

### Publish a Native Bootstrap

1. Bump the [CLI version](bootstrap/native/Cargo.toml) and refresh its lockfile.
   Wait until `main` and `verified` point to the same commit.
2. Dispatch [Sign dotfiles](https://github.com/uinaf/.github/actions/workflows/sign-dotfiles.yml)
   on its `main` branch for that commit. If the workflow, signing action or
   Quill installer changes, review its dependencies and update the
   [signer pins](bootstrap/native/signer.jq) before dispatch.
3. After signing and attestation pass, run `mise run publish:native <run-id>`
   from the signed revision. This checks the repository's immutable release
   setting with your account before dispatch. Wax checks that `verified` and
   `main` still match the signed revision and leaves the default release alone.
4. Verify the immutable `native/v<version>` assets before proposing the three
   `.pin` files in a separate change. Keep the previous pins available for recovery.

## Verify

`mise run check:static` compares [candidate mise entries](bootstrap/managed/static.toml)
with chezmoi in two disposable homes. It checks file contents, modes and SSH
permission repair. Keep chezmoi as the only live writer until edited files
and replaced links have the same backup and recovery behavior.

```zsh
pnpm exec vp fmt              # format before committing
pnpm exec vp test agents      # tests under one path
mise run verify:portable      # source checks from the required PR job
mise run verify:fast          # every check except the profile sandboxes
mise run verify               # also scans Git history for secrets (needs trufflehog)
```

The `check:*` tasks in [mise.toml](mise.toml) are the checks; run one with
`mise run check:shell`. A new `*.test.ts` file runs without registration.

History cannot drop a committed false positive. After review, pin it by commit,
file, line, and detector in
[trufflehog-allowlist.json](audit/secrets/trufflehog-allowlist.json) and tag the
live line `trufflehog:ignore`.

## Deliver

- Use Conventional Commits; update the [owning guide](README.md#guides) when behavior changes.
- Every PR needs the macOS `verify` job of [verify.yml](.github/workflows/verify.yml).
  It runs `mise run verify:portable` and the secret scan independently of platform builds.
  When platform jobs are skipped, it keeps all source checks and focuses the
  test suite on `verify/runtime-pins.test.ts`, which reads the guides and workflows.
- Run `mise run verify` before a direct push. CI compares the proposed merge with
  its base on PRs and the whole outstanding change since `verified` on main.
  Only root Markdown, Markdown under `docs/`, workflow YAML and the runtime pin
  test qualify for skipping platform jobs. Unknown ranges run all jobs.
- Other changes exercise Windows, Linux, profile sandboxes and native archives
  on Apple Silicon and both Linux architectures. macOS and Linux x64 reuse the
  package build for native parity tests. Promotion and publication require every
  selected job to pass on main.
- A new workflow blocks merges only after you add it to the ruleset.
