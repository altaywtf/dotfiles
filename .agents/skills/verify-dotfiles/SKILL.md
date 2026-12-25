---
name: verify-dotfiles
description: Prove a dotfiles change by applying it to a new account in an Ubuntu container. Use after changing managed files, profiles, bootstrap, agent plugins or rules, or what `./dotfiles check` reports.
---

# Verify Dotfiles

Promise: `./dotfiles apply` sets up a new account in one run, a second look finds no drift, and `./dotfiles check` reports files that someone edited, emptied or removed.

## Run

Needs a running Docker engine. It tests the working tree, uncommitted files included.

```sh
mise run verify:sandbox base
mise run verify:sandbox devbox --managed
```

- Pass: exit 0 and a last line that starts with `SANDBOX PASSED`.
- Pick the profile that your change reaches. Run both for shared code.
- Each run downloads every tool of the profile. On a slow network, or without Docker, push a PR and read its `Apply <profile>` jobs. They run the same command.
- The container is deleted at the end. Save the output if you need it as proof.
- GitHub can rate-limit the downloads. Set `GITHUB_TOKEN` only to a token without write access: installed tools can read it.

[sandbox.sh](../../../verify/linux/sandbox.sh) holds the steps. Add a check there when a change adds a promise that a new account can show.

## Prove the Check Can Fail

Before you trust a pass, break the behavior that you changed, run again, and expect a failure at that step. Then undo the break. Two known breaks:

| Break                                                                                                                | Expected failure                                                                         |
| -------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------- |
| Add `# {{ now.UnixNano }}` to [the Git config template](../../../chezmoi/dot_gitconfig.tmpl)                         | `chezmoi verify` exits 1 after the first apply                                           |
| In [managed-drift.ts](../../../verify/managed-drift.ts), change `broken.push` to `edited.push` on the `missing` line | `./dotfiles check` passes with a file removed, so the run stops after `warning: missing` |

## Not Covered

- macOS: Homebrew, app settings, launchd. Use the [live checks](../../../docs/managed-files.md#mise) on a matching Mac.
- Upgrades: the account starts empty, so migrations from an older version need their own test.
- systemd services, sudo, Tailscale, sign-ins and real identities.

## When It Fails

- Read up from the end of the output. The run stops at the first unexpected result.
- Ignore earlier `FAILED: missing` and `FAILED: empty` lines. The sandbox removes and empties files to test the check, so a passing run prints them too.
- A failure on `main` too means an outside change, such as a renamed plugin marketplace. Report it, and fix it in its own PR.
- Keep the check as strict as it is. Change it only when the promise changes.
