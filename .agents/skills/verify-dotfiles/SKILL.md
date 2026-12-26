---
name: verify-dotfiles
description: Prove a dotfiles change by applying it to a new account in an Ubuntu container. Use after changing managed files, profiles, bootstrap, agent plugins or rules, or what `./dotfiles check` reports.
---

# Verify Dotfiles

Promise: `./dotfiles apply` sets up a new account in one run, a second apply changes nothing, the updater moves an older machine to this version, and `./dotfiles check` reports files that someone edited, emptied or removed.

## Run

Needs a running Docker engine. It tests the working tree with uncommitted edits. It refuses untracked files; add `--include-untracked` to send them too.

```sh
mise run verify:sandbox base
mise run verify:sandbox devbox --managed
git fetch origin verified
mise run verify:sandbox devbox --managed --from FETCH_HEAD   # upgrade
```

- Pass: exit 0 and a last line that starts with `SANDBOX PASSED`.
- Pick the profile that your change reaches. Run both for shared code. Run the upgrade when you change migrations, the updater or anything that an earlier version wrote.
- Each run downloads every tool of the profile. On a slow network, or without Docker, push a PR and read its `Apply <profile>` jobs. They run the same command. `Apply workstation` runs the same script on a macOS runner.
- The container is deleted at the end. Save the output if you need it as proof.
- GitHub can rate-limit the downloads. Set `SANDBOX_GITHUB_TOKEN` to a token without write access: installed tools can read it. Your own `GITHUB_TOKEN` stays outside.

[sandbox.sh](../../../verify/sandbox.sh) holds the steps. Add a check there when a change adds a promise that a new account can show.

## Prove the Check Can Fail

Before you trust a pass, break the behavior that you changed, run again, and expect a failure at that step. Then undo the break. Known breaks:

| Break                                                                                                                | Expected failure                                                                         |
| -------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------- |
| Add `# {{ now.UnixNano }}` to [the Git config template](../../../chezmoi/dot_gitconfig.tmpl)                         | `chezmoi verify` exits 1 after the first apply                                           |
| In [managed-drift.ts](../../../verify/managed-drift.ts), change `broken.push` to `edited.push` on the `missing` line | `./dotfiles check` passes with a file removed, so the run stops after `warning: missing` |
| In [opencode.ts](../../../agents/opencode.ts), set `buffer` to `Date.now()`                                          | The second apply differs from the first                                                  |
| Remove the `zsh-managed-blocks` line from [modify_dot_zshrc](../../../chezmoi/modify_dot_zshrc)                      | The upgrade loses a block that another tool wrote                                        |
| In [model.ts](../../../profiles/model.ts), move `install-browse` after `sync-agents`                                 | `Apply workstation` finds no `browse` server in the OpenCode config                      |

## Not Covered

- macOS: `./dotfiles check`, Homebrew packages, app settings, launchd. Use the [live checks](../../../docs/managed-files.md#mise) on a matching Mac.
- Upgrades from before the `verified` branch. Pass an older `--from` to try one.
- systemd services, sudo, Tailscale, sign-ins and real identities.

## When It Fails

- Read up from the end of the output. The run stops at the first unexpected result.
- Ignore earlier `FAILED: missing` and `FAILED: empty` lines. The sandbox removes and empties files to test the check, so a passing run prints them too.
- A failure on `main` too means an outside change, such as a renamed plugin marketplace. Report it, and fix it in its own PR.
- Keep the check as strict as it is. Change it only when the promise changes.
