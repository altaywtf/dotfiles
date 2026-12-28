# Contributing

## Prepare

To test only the native bootstrap CLI from a clean checkout, run `mise trust`
and `mise run check:native`. The check uses the profile's Rust pin. The
candidate binary accepts `profile` to inspect the saved selection. It leaves
the account unchanged and exits 3 when the marker is missing, unsafe or pending.
Keep the installed `./dotfiles` launcher working independently of this build.
Use `mise run package:native` to try the archive with an isolated mise cache.
CI candidates are unsigned test artifacts. Do not install them on live accounts.

Use `bootstrap/native/target/release/dotfiles plan apply devbox --personal`
to inspect a proposed operation without changing the account. `plan` also
accepts `diff`, `check` and `maintain`. The JSON reports the target, the
corresponding `MISE_ENV` list and any required profile transition. Only the
existing installer writes profile state for `./dotfiles`.

From the checkout root, test `bootstrap/native/target/release/dotfiles agent diff`
in a disposable Linux account. `agent apply` reserves that account and installs
the selected runtimes. `agent check` reports drift as JSON and exits 1.

In a disposable human account, run `bootstrap/native/target/release/dotfiles files diff base`
from the checkout root. This caches the pinned chezmoi and previews managed files.
`files apply base` writes files and user service settings. Close editors first:
an edit during chezmoi replacement can escape backup. Use the full installer to
change profiles.

The candidate [launcher](bootstrap/native/launch.sh) reads `<OS>-<machine>.pin`
beside itself. Each pin contains a version, archive SHA-256 and executable
SHA-256 separated by spaces. `prepare` checks the executable without running it.
The archive test uses temporary pins and a local mirror. Keep production pins
out of the checkout until the corresponding immutable release passes verification.

### Publish a Native Bootstrap

1. Bump the [CLI version](bootstrap/native/Cargo.toml) and refresh its lockfile.
   Wait until `main` and `verified` point to the same commit.
2. Dispatch [Sign dotfiles](https://github.com/uinaf/.github/actions/workflows/sign-dotfiles.yml)
   for that commit. Use the reviewed signer revision pinned in
   [Publish native bootstrap](.github/workflows/native.yml).
3. After signing and attestation pass, run `mise run publish:native <run-id>`
   from the signed revision. This checks the repository's immutable release
   setting with your account before dispatch. The release app has no admin
   access. Failed jobs can reuse successful platform builds.
   Before retrying publication, check for a draft or tag for that version.
4. Verify the immutable `native/v<version>` assets before proposing the three
   `.pin` files in a separate change. Keep the previous pins available for recovery.

Install the [platform prerequisites](docs/bootstrap.md) (`git` and `mise`) and
clone the repo. In each new checkout or worktree, install the verification
tools at the template pins and the repository dependencies, without applying a
profile:

```zsh
mise --no-config use --global $(sed -nE 's/^"?(chezmoi|shellcheck|github:jdx\/arbitre|gitleaks|trufflehog)"? = "([^"]+)"$/\1@\2/p' chezmoi/.chezmoitemplates/mise.toml)
./dotfiles prepare
export PATH="$(mise --no-config where node@"$(cat .node-version)")/bin:$PATH"
mise trust
```

## Verify

`mise run check:static` compares [candidate mise entries](bootstrap/managed/static.toml)
with chezmoi in two disposable homes. It checks file contents, modes and SSH
permission repair. Keep chezmoi as the only live writer until edited files
and replaced links have the same backup and recovery behavior.

```zsh
pnpm exec vp fmt              # format before committing
pnpm exec vp test agents      # tests under one path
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
- PRs need the macOS `verify` job of [verify.yml](.github/workflows/verify.yml).
- Run `mise run verify` before a direct push. CI runs the same checks on `main` and moves the `verified` branch only when macOS, Linux, Windows and the profile sandboxes pass.
- A new workflow blocks merges only after you add it to the ruleset.
