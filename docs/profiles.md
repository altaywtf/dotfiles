# User Profiles

A profile configures one Unix user. Host permissions provide isolation.

## Choose a Profile

| Profile       | Role                                             |
| ------------- | ------------------------------------------------ |
| `base`        | Default: human shell, runtimes and coding agents |
| `agent`       | Unattended Linux service account                 |
| `devbox`      | Human-operated SSH coding host                   |
| `workstation` | Human laptop or desktop (macOS only)             |

`./dotfiles apply` reuses the saved selection. Naming a role resets its
options. To [switch](#switch-or-recover), specify the full target.

- Add `--personal` for personal plugins and settings on either OS, for example
  `./dotfiles apply base --personal`. On macOS only personal devboxes and
  workstations get personal Homebrew packages and OpenCode startup.
- Use [devbox --managed](devbox.md#managed-linux-devbox) on Linux when the
  platform owns networking and updates. Choose at most one modifier.
- Give `agent` a [dedicated account](#host-and-user-boundaries). It cannot
  take `--personal` or switch to or from a human role.

### Development Tools

Devboxes get `opencode` through mise. Workstations get it in `~/.local/bin`
from the self-updating [desktop app](../homebrew/Brewfile.workstation).
Mise supplies the workstation commands `claude`, `codex` and `grok`.
Use `cursor` or `grok-build` to open the Grok Build editor.

Use [Playwright's Chromium headless shell](managed-files.md#mise) on devboxes.
Desktop Chrome stays on workstations. Personal Mac devboxes and workstations
include [Paper Desktop for local MCP](agents.md).

Personal devboxes on x86-64 Linux get `crabbox`, `putilator` and `putio` through
[mise](../chezmoi/.chezmoitemplates/personal/mise.toml). Personal Mac devboxes
and workstations get them through [Homebrew](../homebrew/Brewfile.personal).
Set up Crabbox provider access separately.

### Workstation Apps

Workstations install [standalone apps](../bootstrap/darwin/apps.toml) in
`~/Applications`. A matching signed copy in `/Applications` also works, except
for slopwake. Personal workstations get slopwake through Homebrew instead.
Open it once to configure it.

Run `./dotfiles darwin check apps --profile "$(./dotfiles profile)"` to verify
the standalone apps. Apply checks the signer, bundle ID and any required
executable before accepting an existing copy. It leaves app updates alone.
If a conflicting file occupies the destination, inspect it and move it aside
before repeating `./dotfiles apply`. Removing a pin leaves installed copies in place.

**Classic Hex:** Quit it and open `~/Applications/Blood Hex.app`
explicitly. Both builds use the same bundle ID. Verify dictation before removing
the old cask with `brew uninstall --cask anomalyco/tap/hex`. This also removes
the Homebrew `hex` command. The standalone install supplies no shell link.
Quit Tuna and run `brew uninstall --cask tuna` if you no longer use it.
Keep intentional extras in [Brewfile.local](#local-homebrew-additions).

If `./dotfiles check` reports an extra slopwake cask on a standard workstation,
finish these steps before Homebrew cleanup:

1. Run `./dotfiles apply`, then `./dotfiles darwin check slopwake`.
2. Quit the old copy. Run `brew uninstall --cask slopwake`, open
   `~/Applications/slopwake.app` and check its login setting.
3. Run `./dotfiles check`. If `Would untap` lists the old tap, run
   `brew untap <tap>` only if unused. Otherwise keep it and its packages
   in [Brewfile.local](#local-homebrew-additions).
4. Rerun `./dotfiles check` to confirm.

### Docker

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

## Windows Terminal

On Windows 11, install Windows Terminal and PowerShell 7. Build the
[Windows executable](../bootstrap/windows/README.md#build) from the checkout.
As the desktop user, run these commands from the checkout root. Replace
`my-terminal` with a unique name of up to 64 ASCII letters, digits or
hyphens. Start with a letter or digit. For an existing installation,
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

`--check` compares the [fragment](../bootstrap/windows/src/terminal.json.tmpl),
font files and user registrations. It cannot see `settings.json` overrides
or font fallback.

If the fragment differs, review `%LOCALAPPDATA%\Microsoft\Windows Terminal\Fragments\Dotfiles\terminal.json`
and move it outside `Fragments` before applying again. To remove the profile,
choose another default and move the fragment out. Remove unused fonts through
Windows Settings. Windows runs separately from Unix profiles and their updater.

## Switch or Recover

`./dotfiles profile` shows the saved selection unless a switch is pending.
If the first apply fails, the selection may already be saved. Save needed
[file backups](managed-files.md#chezmoi), repeat the original command with
the same role and options, then run `./dotfiles check`.

Change the agent source separately. To switch to a personal devbox:

```sh
./dotfiles diff devbox --personal # omits switch cleanup
./dotfiles apply devbox --personal --switch-profile
./dotfiles check
```

Review reported edits and uncertain leftovers. Remove unwanted packages
manually. Existing processes can continue until logout.
On macOS, review `~/Library/Application Support/com.mitchellh.ghostty/config`
when leaving a workstation or devbox for a profile without Ghostty.
After leaving a devbox,
[restore Photos analysis](devbox.md#photos-analysis-on-macos) if needed.

After interruption, rerun the `--switch-profile` command printed by `./dotfiles check`.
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
Before cleanup, run `./dotfiles darwin check packages --profile "$(./dotfiles profile)"`
and review all extras. Cleanup requires the saved profile and refuses a pending
switch. It applies the bundle and forcibly removes packages outside it.

## Externally Managed Homebrew Capabilities

For packages another trusted installer supplies, create
`~/.config/dotfiles/external-homebrew.plist`. See the
[Homebrew schema](../bootstrap/native/src/darwin/brew.rs) and
[example configurations](../bootstrap/native/src/darwin/brew/tests/contract.rs).
List only packages that the selected profile's Brewfiles or `Brewfile.local`
declare. An undeclared package stops the bundle step.

Run the [bundle step](bootstrap.md#apply-a-profile) to validate the file. Use
this file instead of Homebrew Bundle skip variables.

## Add a Profile

Add installation steps to the [plan](../bootstrap/native/src/plan.rs) and
[installer](../bootstrap/native/src/transaction/install.rs). For a new role,
also update [selection](../bootstrap/native/src/lib.rs),
[capabilities](../bootstrap/native/src/transaction/cleanup.rs) and
[agent layers](../agents/layers.json).
