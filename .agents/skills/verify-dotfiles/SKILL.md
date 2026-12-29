---
name: verify-dotfiles
description: Prove a dotfiles change by applying it to a new account in an Ubuntu container. Use after changing managed files, profiles, bootstrap, agent plugins or rules, or what `./dotfiles check` reports.
---

# Verify Dotfiles

Promise: `./dotfiles apply` sets up a new account in one run, a second apply changes nothing, the updater moves an older machine to this version, and `./dotfiles check` reports files that someone edited, emptied or removed.

## Run

Needs a running Docker engine. It tests the working tree with uncommitted edits. It refuses untracked files; add `--include-untracked` to send them too.

```sh
mise run package:native
archive="bootstrap/native/target/dotfiles-Linux-$(uname -m).tar.gz"
mise run verify:sandbox base --release "$archive"
mise run verify:sandbox devbox --managed --release "$archive"
git fetch origin verified
previous=$(git rev-parse FETCH_HEAD)
if [ "$previous" = f4d4f616e4d9f5ecb7758000803a73aa1db5f5f1 ]; then
  mise run verify:sandbox devbox --managed --from "$previous" --release "$archive"
else
  mise run verify:sandbox devbox --managed --from "$previous" --previous "${PREVIOUS_ARCHIVE:?}" --release "$archive"
fi
```

- Build on Linux for the container architecture. Rebuild the archive after changing Rust. For a fault that breaks package tests, use a disposable local build of the changed CLI.
- For a native upgrade, set `PREVIOUS_ARCHIVE` to the archive for the fetched revision after checking its release attestation as in [Verify](../../../.github/workflows/verify.yml). Only the held TypeScript revision `f4d4f616` uses `--from "$previous"` without `--previous`. Use `--candidate` in place of `--release` to test interrupted downloads and scheduled recovery.
- Pass: exit 0 and a last line that starts with `SANDBOX PASSED`.
- Pick the profile that your change reaches. Run both for shared code. Run the upgrade when you change migrations, the updater or anything that an earlier version wrote.
- Each run downloads every tool of the profile. On a slow network, or without Docker, push a PR and read its `Apply <profile>` jobs. They run the same command. `Apply workstation` runs the same script on a macOS runner.
- The container is deleted at the end. Save the output if you need it as proof.
- GitHub can rate-limit the downloads. Set `SANDBOX_GITHUB_TOKEN` to a token without write access: installed tools can read it. Your own `GITHUB_TOKEN` stays outside.

[sandbox.sh](../../../verify/sandbox.sh) holds the steps. Add a check there when a change adds a promise that a new account can show.

## Prove the Check Can Fail

Before you trust a pass, break the behavior that you changed, run again, and expect a failure at that step. Then undo the break. Known breaks:

| Break                                                                                                                | Expected failure                                                                |
| -------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| Add `# {{ now.UnixNano }}` to [the Git config template](../../../chezmoi/dot_gitconfig.tmpl)                         | `chezmoi verify` exits 1 after the first apply                                  |
| In [managed.rs](../../../bootstrap/native/src/transaction/managed.rs), warn instead of pushing `empty` into `broken` | The Linux sandbox expects `./dotfiles check` to fail with an empty `.gitconfig` |
| In [opencode.rs](../../../bootstrap/native/src/clients/opencode.rs), set `buffer` to `std::process::id()`            | The next check finds that the OpenCode config differs                           |
| Remove the `zsh-managed-blocks` line from [modify_dot_zshrc](../../../chezmoi/modify_dot_zshrc)                      | The upgrade loses `export MINE=1`                                               |
| In [plan.rs](../../../bootstrap/native/src/plan.rs), move `Step::Browse` after `Step::Agents`                        | `Apply workstation` finds no `browse` server in the OpenCode config             |

## Not Covered

- macOS: `./dotfiles check`, Homebrew packages, app settings, launchd. Use the [live checks](../../../docs/managed-files.md#mise) on a matching Mac.
- Other TypeScript predecessors.
- systemd services, sudo, Tailscale, sign-ins and real identities.

## When It Fails

- Read up from the end of the output. The run stops at the first unexpected result.
- Linux deliberately empties and removes files. The sandbox expects exit 1 and an exact `empty` or `missing` diagnostic. On a mismatch it prints the expected line, actual status and `~/check.log`. Look for `SANDBOX PASSED` at the end.
- A failure on `main` too means an outside change, such as a renamed plugin marketplace. Report it, and fix it in its own PR.
- Keep the check as strict as it is. Change it only when the promise changes.
