# User Profiles

A profile configures one Unix user; host permissions provide isolation.
The [installation plan](../bootstrap/native/src/plan.rs) selects each role's
steps. The [Homebrew policy](../bootstrap/native/src/darwin/brew.rs) selects
package layers on macOS.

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

To add an install step, update the [plan](../bootstrap/native/src/plan.rs)
and [installer](../bootstrap/native/src/transaction/install.rs). For a new
role, also update [profile selection](../bootstrap/native/src/lib.rs),
[profile capabilities](../bootstrap/native/src/transaction/cleanup.rs) and
[agent layers](../agents/layers.json).

Devbox profiles install the [OpenCode CLI](https://opencode.ai/docs/cli/) through mise.
Both workstation profiles install OpenCode, Claude, ChatGPT (Codex) and Grok Build
through [Homebrew](../homebrew/Brewfile.workstation). OpenCode updates itself
and supplies `opencode` through `~/.local/bin`. Mise installs `claude`, `codex`
and `grok`. Use `cursor` or `grok-build` to open the Grok Build editor.

Both workstation profiles install Switchblade and Blood Hex from
[pinned ZIP archives](../bootstrap/darwin/apps.toml) into `~/Applications`.
An existing signed copy at the same name in `/Applications` also works.
Standard workstations install slopwake in `~/Applications` from the same
inventory. Personal workstations use Homebrew for slopwake. Open it once to configure it.

Run `./dotfiles darwin check apps --profile "$(./dotfiles profile)"` to verify
the standalone apps. Apply checks the signer, bundle ID and any required
executable before accepting an existing copy. It leaves app updates alone.
If a conflicting file occupies the destination, inspect it and move it aside
before repeating `./dotfiles apply`. Removing a pin leaves installed copies in place.

To migrate from classic Hex, quit it and open `~/Applications/Blood Hex.app`
explicitly. Both builds use the same bundle ID. Verify dictation before removing
the old cask with `brew uninstall --cask anomalyco/tap/hex`. This also removes
the Homebrew `hex` command. The standalone install supplies no shell link.
Quit Tuna and run `brew uninstall --cask tuna` if you no longer use it.
Keep intentional extras in [Brewfile.local](#local-homebrew-additions).

If `./dotfiles check` reports an extra slopwake cask on a standard workstation,
run `./dotfiles apply` and `./dotfiles darwin check slopwake` before
Homebrew cleanup. Quit the old copy, remove it with `brew uninstall --cask slopwake`,
then open `~/Applications/slopwake.app` and check its login setting.
Run `./dotfiles check` again. If it reports the old tap under `Would untap`,
run `brew untap <tap>` with the reported name only if you no longer use it.
Otherwise keep the tap and its packages in [Brewfile.local](#local-homebrew-additions).
Run `./dotfiles check` to confirm the migration.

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

Personal devboxes on x86-64 Linux install `crabbox`, `putilator` and `putio`
through mise. On macOS the personal Brewfile installs them. Crabbox provider
access requires separate setup.

## Windows Terminal

On Windows 11, install Windows Terminal and PowerShell 7. Build the
[Windows executable](../bootstrap/windows/README.md#build) from the checkout.
As the desktop user, run these commands from the checkout root. Replace
`my-terminal` with a unique profile name. For an existing installation,
reuse its exact name so the installer can check the fragment and repair
missing font registrations in place.

```powershell
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
.\bootstrap\windows\target\release\dotfiles-windows.exe my-terminal
.\bootstrap\windows\target\release\dotfiles-windows.exe my-terminal --check
```

The [installer](../bootstrap/windows/src/main.rs) registers [OpenMono Nerd](../bootstrap/openmono.json)
for this user. Sign out and back in to load new fonts. Open `wt.exe -p my-terminal`
and check the font and colors. To make it the default, select it in **Settings → Startup**.

The [fragment](../bootstrap/windows/src/terminal.json.tmpl) uses the
[GitHub Dark High Contrast palette](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/master/windowsterminal/GitHub%20Dark%20High%20Contrast.json)
on black. Terminal keeps personal overrides in `settings.json`. The check
compares the fragment, font files and user registrations. It cannot see
overrides or font fallback.

If the fragment differs, review `%LOCALAPPDATA%\Microsoft\Windows Terminal\Fragments\Dotfiles\terminal.json`
and move it outside `Fragments` before applying again. To remove the profile,
choose another default and move the fragment out. Remove unused fonts through
Windows Settings. Windows runs separately from Unix profiles and their updater.

## Switch or Recover

Run `./dotfiles profile` to see the saved selection. A recorded selection
can outlast a failed setup. If the first apply fails, repeat the original
command with the same role and options, then run `./dotfiles check`. Save
any [file backups](managed-files.md#chezmoi) you need before retrying.

Preview the target with `./dotfiles diff devbox --personal`. The preview
omits switch cleanup.
Confirm a change with `./dotfiles apply devbox --personal --switch-profile`.
Change the agent source separately. Run `./dotfiles check` afterward.
Review any reported local edits or uncertain leftovers. Remove unwanted
packages manually. Existing processes can continue until logout.
On macOS, review `~/Library/Application Support/com.mitchellh.ghostty/config`
when leaving a workstation or devbox for a profile without Ghostty.
After leaving a devbox,
[restore Photos analysis](devbox.md#photos-analysis-on-macos) if needed.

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
  `./dotfiles apply agent` and `./dotfiles check agent`. The [runtime](../bootstrap/native/src/agent.rs)
  skips interactive shell setup, plugins and logins. Provision [App access](identities.md#github-apps)
  separately. The host owns system packages, service units and secrets.

## Local Homebrew Additions

Machine-specific packages go in an optional, gitignored `Brewfile.local` at the
checkout root, owned by the current user and writable by nobody else. Its Ruby
runs on every bundle, so review it before setup or cleanup.

`HOMEBREW_BUNDLE_DOTFILES_PROFILE` matches the single line in
`~/.config/dotfiles/profile`, for example `devbox personal`. Pass this
as one quoted value: `./dotfiles darwin apply packages --profile 'devbox personal'`.
Before cleanup, run `./dotfiles darwin check packages --profile 'devbox personal'`
with your saved selection and review all extras. Cleanup applies the bundle
and forcibly removes packages outside it. It requires the recorded profile.

## Externally Managed Homebrew Capabilities

For packages another trusted installer supplies, create
`~/.config/dotfiles/external-homebrew.plist`. See the
[Homebrew schema](../bootstrap/native/src/darwin/brew.rs) and
[example configurations](../bootstrap/native/src/darwin/brew/tests/contract.rs).
List only packages that the selected profile's Brewfiles or `Brewfile.local`
declare. An undeclared package stops the bundle step.

Run the [bundle step](bootstrap.md#apply-a-profile) to validate the file. Use
this file instead of Homebrew Bundle skip variables.
