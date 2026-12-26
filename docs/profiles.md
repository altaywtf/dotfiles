# User Profiles

A profile configures one Unix user; host permissions provide isolation.
[profiles/model.ts](../profiles/model.ts) declares each role's install steps and
Brewfiles and adds the personal option.

## Choose a Profile

| Profile       | Role                                             |
| ------------- | ------------------------------------------------ |
| `base`        | Default: human shell, runtimes and coding agents |
| `agent`       | Unattended Linux service account                 |
| `devbox`      | Human-operated SSH coding host                   |
| `workstation` | Human laptop or desktop (macOS only)             |

`./dotfiles apply` reuses the complete saved selection. Naming a role
starts with every option off. Add `--personal` for personal plugins
and settings, for example `./dotfiles apply base --personal` on either OS.
Only personal devboxes and workstations use the gateway, personal Homebrew
packages and macOS OpenCode startup. Add `--managed` to a Linux devbox whose
platform owns networking and updates; see
[Managed Linux devbox](devbox.md#managed-linux-devbox). The Linux `agent` requires its own
account. It cannot switch to or from a human role or use `--personal`.

To add an install step, add it to a role in [profiles/model.ts](../profiles/model.ts)
and handle it in the [installer](../bootstrap/install.ts). To add a role, also
name it in [selection.ts](../profiles/selection.ts) and [agents/layers.json](../agents/layers.json).

Both devbox profiles install the [OpenCode CLI](https://opencode.ai/docs/cli/) through mise.
Both workstation profiles install [OpenCode](https://opencode.ai/download)
through Homebrew. OpenCode handles updates after installation.

The shared macOS Brewfile installs Docker Desktop alongside the Homebrew CLI
and standalone Lima. Open Docker Desktop once to complete setup. In Settings,
enable startup at sign-in, disable usage statistics and keep Resource Saver
enabled. Check `docker context show` for `desktop-linux`. Existing Colima
images and volumes stay in their original profiles. Linux hosts provision
Docker Engine separately.

When upgrading from Colima, install the new bundle first. Choose one option
before running `./dotfiles check`:

- Keep Colima: add `brew "colima"` to `Brewfile.local`.
- Retire Colima: remove any `brew "colima"` entry from `Brewfile.local`.
  Check each profile for needed data, stop its workloads and run
  `brew services stop colima` if you enabled the service. Stop remaining
  profiles with `colima stop --profile <name>`, then run
  `brew tab --installed-on-request lima` and `brew uninstall colima`.

Use [Playwright's Chromium headless shell](managed-files.md#mise) for devbox
browser automation. Desktop Chrome stays on workstations. Personal Mac
devboxes and workstations keep [Paper Desktop for local MCP](agents.md).

Personal devboxes on x86-64 Linux install `crabbox`, `putemu` and `putio`
through mise. On macOS the personal Brewfile installs them. Crabbox provider
access requires separate setup.

## Switch or Recover

The first apply records your selection before setup. If setup fails, rerun
`./dotfiles apply` and then `./dotfiles check`. The marker records your
selection even when setup is incomplete.

Preview the target with `./dotfiles diff devbox --personal`. The preview
omits switch cleanup. Retired markers block preview until you migrate them.
Confirm a change with `./dotfiles apply devbox --personal --switch-profile`.
Change the agent source separately. Run `./dotfiles check` afterward.
Review any reported local edits or uncertain leftovers. Remove unwanted
packages manually. Existing processes can continue until logout.
On macOS, review `~/Library/Application Support/com.mitchellh.ghostty/config`
when leaving a workstation or personal devbox for a profile without Ghostty.
After leaving a devbox,
[restore Photos analysis](devbox.md#photos-analysis-on-macos) if needed.

If maintenance reports a retired marker, run its exact replacement first:

| Saved marker           | Command                                                    |
| ---------------------- | ---------------------------------------------------------- |
| `developer`            | `./dotfiles apply base --switch-profile`                   |
| `personal-devbox`      | `./dotfiles apply devbox --personal --switch-profile`      |
| `personal-workstation` | `./dotfiles apply workstation --personal --switch-profile` |

After interruption, rerun the guarded command printed by `./dotfiles check`.
Leave `~/.config/dotfiles/profile.pending` in place until the installer finishes.
If the files disagree, inspect both and restore the recorded original or target
from a trusted backup before retrying.

## Host and User Boundaries

- An authorized administrator owns host-wide Homebrew, Tailscale, power,
  Spotlight, LaunchDaemon, and systemd lingering changes.
- Each Mac has one Homebrew owner. Profiles manage that owner's package layers
  and leave other users' permissions alone.
- For a dedicated Linux user with Git and mise, run `./dotfiles diff agent`,
  `./dotfiles apply agent` and `./dotfiles check agent`. The [runtime](../bootstrap/agent.ts)
  skips interactive shell setup, plugins and logins. Provision [App access](identities.md#github-apps)
  separately. The host owns system packages, service units and secrets.

## Local Homebrew Additions

Machine-specific packages go in an optional, gitignored `Brewfile.local` at the
checkout root, owned by the current user and writable by nobody else. Its Ruby
runs on every bundle, so review it before setup or cleanup.

`HOMEBREW_BUNDLE_DOTFILES_PROFILE` matches the single line in
`~/.config/dotfiles/profile`, for example `devbox personal`. Pass this
as one quoted argument to internal tools: `./homebrew/brew-bundle.ts 'devbox personal'`.

## Externally Managed Homebrew Capabilities

For packages another trusted installer supplies, create
`~/.config/dotfiles/external-homebrew.plist`. `ExternalHomebrew` in
[external-capabilities.ts](../homebrew/external-capabilities.ts) owns the
schema; the [fixtures](../homebrew/verify/external-homebrew.test.ts) show examples.
Packages only an outside installer supplies go in the profile's
`externalHomebrew` list, so the bundle never trusts their tap.

Run the [bundle step](bootstrap.md#apply-a-profile) to validate the file. Use
this file instead of Homebrew Bundle skip variables.
