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
mise run verify:sandbox devbox --managed --from FETCH_HEAD --previous "${PREVIOUS_ARCHIVE:?}" --release "$archive"
```

- Use a Linux checkout matching the container architecture. Set `PREVIOUS_ARCHIVE` to the verified archive for the fetched revision. [CI](../../../.github/workflows/verify.yml) checks the release attestation before passing the archive to the sandbox.
- To update a machine from `verified` with the released CLI, as CI does after a merge, run `gh workflow run update.yml --ref BRANCH`.
- Pass: exit 0 and a last line that starts with `SANDBOX PASSED`.
- Pick the profile that your change reaches. Run both for shared code. Run the upgrade when you change migrations, the updater or anything that an earlier version wrote.
- Each run downloads every tool of the profile. On a slow network, or without Docker, push a PR and read its `Apply <profile>` jobs. They run the same command. `Apply workstation` runs the same script on a macOS runner.
- The container is deleted at the end. Save the output if you need it as proof.
- GitHub can rate-limit the downloads. Set `SANDBOX_GITHUB_TOKEN` to a token without write access: installed tools can read it. Your own `GITHUB_TOKEN` stays outside.

[sandbox.sh](../../../verify/sandbox.sh) holds the steps. Add a check there when a change adds a promise that a new account can show.

## Prove the Check Can Fail

Before you trust a pass, break the behavior that you changed, run again, and expect a failure at that step. Then undo the break. Rebuild the archive after each Rust edit. Known breaks:

| Break                                                                                                                         | Expected failure                                                            |
| ----------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------- |
| Add `# {{ now.UnixNano }}` to [the Git config template](../../../chezmoi/dot_gitconfig.tmpl)                                  | `chezmoi verify` exits 1 after the first apply                              |
| In [managed.rs](../../../bootstrap/native/src/transaction/managed.rs), warn on an empty file instead of adding it to `broken` | The Linux sandbox expects exit 1 for the empty `.gitconfig` and gets exit 0 |
| In [opencode.rs](../../../bootstrap/native/src/clients/opencode.rs), set `buffer` to `std::process::id()`                     | The next check finds that the OpenCode config differs                       |
| Remove the `zsh-managed-blocks` line from [modify_dot_zshrc](../../../chezmoi/modify_dot_zshrc)                               | The upgrade loses a block that another tool wrote                           |
| In [plan.rs](../../../bootstrap/native/src/plan.rs), move `Step::Browse` after `Step::Agents`                                 | `Apply workstation` finds no `browse` server in the OpenCode config         |

## Not Covered

- macOS: `./dotfiles check`, Homebrew packages, app settings, launchd. Use the [live checks](../../../docs/managed-files.md#mise) on a matching Mac.
- Upgrades from before native activation. `--from` requires an activated revision and its matching `--previous` archive.
- systemd services, sudo, Tailscale, sign-ins and real identities.

## When It Fails

- Read up from the end of the output. The run stops at the first unexpected result.
- Linux deliberately empties and removes files. The sandbox expects exit 1 and an exact `empty` or `missing` diagnostic. On a mismatch it prints the expected line, actual status and contents of `~/check.log`. Look for `SANDBOX PASSED` at the end.
- A failure on `main` too means an outside change, such as a renamed plugin marketplace. Report it, and fix it in its own PR.
- Keep the check as strict as it is. Change it only when the promise changes.
