# Bootstrap Guide

Run commands from the repository root as the target Unix user. Choose a
[profile](profiles.md) first. `./dotfiles prepare` uses mise to install and
verify the native CLI for this checkout. It does not apply a profile, enroll
an updater or install repository packages. Keep a full clone so the launcher
can identify a compatible release.

## First-Time Prerequisites

### Linux (Ubuntu)

The host owns root-level packages: `git`, `curl`, `zsh`, `mise` on
the system PATH, and `zsh` as login shell. A managed devbox gets them from its
provisioning; elsewhere:

```sh
sudo apt-get install -y git curl libatomic1 zsh lynis age clang
arch=$(dpkg --print-architecture)
case "$arch" in
  amd64)
    mise_version=v2026.12.22
    mise_arch=x64
    mise_sha256=6fccfeffe5fc872215209080c227cd2fd7705eb6d586fec0b4508f8fe06ce0ed
    ;;
  arm64)
    mise_version=v2026.12.22
    mise_arch=arm64
    mise_sha256=bd96a50b5d339bd5e95792fb179036ac97fcd42ae2dbe751ca84bfd8a614aa41
    ;;
esac
curl -fsSLo /tmp/mise "https://github.com/jdx/mise/releases/download/${mise_version}/mise-${mise_version}-linux-${mise_arch}"
echo "${mise_sha256}  /tmp/mise" | sha256sum --check --status &&
  install -D -m 0755 /tmp/mise ~/.local/bin/mise   # installs ~/.local/bin/mise
export PATH="$HOME/.local/bin:$PATH"
sudo chsh -s /usr/bin/zsh "$USER"
mkdir -p ~/projects
git clone https://github.com/altaywtf/dotfiles.git ~/projects/dotfiles
cd ~/projects/dotfiles
./dotfiles prepare
```

- `workstation` profiles are macOS-only; use `base` or `devbox`.
- [Blood](https://github.com/anomalyco/blood#get-started) needs Clang 16 or newer.
  Check `clang --version` on older Ubuntu releases. The x86-64 compiler needs AVX2 and BMI2.
- The [sudo wrapper](../bootstrap/native/src/identity/sudo.rs) calls `age` by fixed path.
- `devbox` profiles without [`--managed`](devbox.md#managed-linux-devbox) also need Tailscale installed and joined, and systemd
  lingering: `sudo loginctl enable-linger <user>`. Without lingering the
  [maintenance timer](software-updates.md) stops at logout.

### macOS

```zsh
xcode-select --install
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
brew install git mise
mkdir -p ~/projects
git clone https://github.com/altaywtf/dotfiles.git ~/projects/dotfiles
cd ~/projects/dotfiles
./dotfiles prepare
```

- Run Homebrew commands as the user who owns its prefix.
- If `/usr/local/bin` is missing, run `sudo install -d -o root -g wheel -m 0755 /usr/local/bin`
  before installing the Brewfile. The Docker Desktop cask expects that directory.
- On a Mac set up over SSH, have the administrator run
  `./dotfiles darwin apply power` right after `prepare`. A fresh Mac mini
  idle-sleeps, and SSH sessions then time out until someone wakes it locally.

### Source Archive Without Git

Download the source for one stable release. Keep the tag with the extracted
files so the native launcher can fetch that release's platform checksums.
An unmarked branch ZIP cannot identify a compatible binary. Start with a
new destination and keep the archive and `.release-tag` together.

```sh
(
  set -eu
  repo=https://github.com/altaywtf/dotfiles
  url=$(curl -qfsSIL --proto '=https' -o /dev/null -w '%{url_effective}' "$repo/releases/latest")
  tag=${url#"$repo/releases/tag/"}
  printf '%s\n' "$tag" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+$'
  mkdir -p ~/projects
  mkdir ~/projects/dotfiles
  cd ~/projects/dotfiles
  curl -qfsSL --proto '=https' "$repo/archive/refs/tags/$tag.tar.gz" -o source.tar.gz
  tar -xzf source.tar.gz --strip-components=1
  rm source.tar.gz
  printf '%s\n' "$tag" > .release-tag
)
```

The commands above run in a subshell. Enter `~/projects/dotfiles` and run
`./dotfiles prepare` to verify the release. Once Git and `gh` work, move the
archive aside and clone fresh before any Git update or contribution.

### Rehearse a Native Release

With Git and mise installed, run [`./verify/release.sh`](../verify/release.sh).
It prepares the native CLI in separate temporary homes from `verified` and
its matching Git-free source archive, then compares cached plans without
applying a profile. The public archive test requires a release containing
archive support to land and reach `verified` first. Local edits do not
change either downloaded source.

## Apply a Profile

On Linux, run `mise trust`, `./dotfiles diff base` and `./dotfiles apply base`
for a standard human account. For a Mac workstation without personal settings,
run:

```zsh
profile=workstation
mise trust
./dotfiles darwin apply packages --profile "$profile" # macOS Homebrew owner only
./dotfiles diff "$profile"
./dotfiles apply "$profile"
```

For a personal workstation, pass `workstation --personal` to `diff`, `apply`
and `check`. Commands with `--profile` take the whole selection as one value,
for example `./dotfiles darwin apply packages --profile 'workstation personal'`.
Use the [devbox guide](devbox.md) for managed Linux hosts.

- After applying a human profile, configure [Git authorship and SSH keys](identities.md#developer-git-and-ssh).
  For developer keys, supply `GIT_USER_NAME`, `GIT_USER_EMAIL`, `GIT_SIGNING_KEY`
  and `GIT_SSH_IDENTITY_FILE` to `./dotfiles identity configure-git` for that
  command only. Use unencrypted private keys directly under `~/.ssh`. Run
  `gh auth login` separately for interactive GitHub access.
- On macOS, install [the pinned Xcode](mobile-and-tv-development.md) with
  `mise run xcode:install` (`./dotfiles darwin apply xcode`).
- Use [noninteractive identity setup](identities.md#agent-setup) for managed
  Git, SSH and fnox keys.
- Extra Homebrew packages go in a
  [local Brewfile](profiles.md#local-homebrew-additions) or
  [external capabilities](profiles.md#externally-managed-homebrew-capabilities).
- Provisioning that applies from a clone and then deletes it sets
  `DOTFILES_TEMPORARY_SOURCE=1` for `./dotfiles apply` and `./dotfiles check`;
  the profile then renders no updater. If an existing job uses a persistent
  checkout, keep it and apply from there.

On macOS, run these host-wide steps once from the administrator account
in a trusted checkout:

```zsh
./dotfiles darwin apply power                   # no sleep on power
mise -E spotlight bootstrap macos defaults apply # no indexing
```

Mac devbox checks require the plugged-in power settings above. Profile
checks verify the Spotlight defaults. To keep indexing, skip the Spotlight
step and export `DOTFILES_SKIP_SPOTLIGHT_CHECK=1` in
[`zshenv.local`](managed-files.md#local-overrides).

### Workstation Options

- Personal Mac workstations and devboxes install [OpenMono Nerd](../bootstrap/openmono.json)
  in `~/Library/Fonts`. If a file differs, move it aside and repeat the
  original apply command, including any `--switch-profile` flag.
  Restart Ghostty after applying. Other Mac desktops
  use Berkeley Mono Variable if installed. Both fall back to Menlo.
- On a personal workstation, preview bundled App Store removals with
  `./dotfiles darwin apply app-store --dry-run`. If you want those apps
  removed, run `./dotfiles darwin apply app-store`. It may prompt for a password.
- Helium is the primary browser. Quit it, then run
  `./dotfiles darwin apply helium`; confirm the macOS default-browser
  prompt. Rerun it after adding a Helium profile.
  - It sets [Helium's vertical layout](https://github.com/imputnet/helium/blob/main/patches/helium/ui/layout/core.patch)
    in every profile.
  - It disables the `helium-noise-canvas` and `helium-noise-audio` flags.
    Together they make Stytch block magic-link sign-ins.
  - It adds 1Password and OpenCode Browse through `External Extensions`. Helium
    fetches them through its extension proxy after onboarding consent. Accept
    each "extension added" prompt. Deleting a file there removes that extension
    from every profile.

### Devbox Options

Mac devboxes share Helium and the Ghostty configuration with workstations.

Follow [Devbox setup](devbox.md). On macOS, the logged-in owner may apply the
optional desktop baseline, which sets [mise.desktop.toml](../mise.desktop.toml)
and a black wallpaper. It pins Helium and Ghostty beside Finder. Confirm the
macOS prompt to use Helium for web links. Check `duti -d http` and `duti -d https`.

```zsh
./dotfiles darwin apply desktop
./dotfiles check --desktop
```

For an unattended macOS devbox, turn FileVault off and enable automatic login
for its owner, so a reboot restores user services without a local unlock.

### Verify

Run as each intended Unix user:

```zsh
mise run maintenance:check
./dotfiles check # reuse the saved selection
mise run audit host
mise run audit workstation   # workstations
```

`./dotfiles check` compares managed files and agent rules with this checkout:

- A missing or emptied file fails.
- An edited file prints `warning:`. The next apply overwrites an edited file;
  `mise run agents:sync` keeps an edited rule until you move it aside.
- A missing GitHub login or Git identity prints `to do:`.

Devbox profiles also run [devbox verification](devbox.md#verification).

## Update an Existing Machine

```zsh
cd ~/projects/dotfiles
git fetch origin verified
git merge --ff-only FETCH_HEAD
```

The `verified` branch holds the last commit that passed every check.
Run `./dotfiles apply` and `./dotfiles check` to reuse the saved selection.
For package-only refreshes, use [Software updates](software-updates.md).

### After a Long Gap

An old updater can apply `main` by itself, so do the first update by hand:

1. Record whether updates were enabled. Wait for a running update to end,
   then disable the user job with `mise run maintenance:disable`. For an
   obsolete job or a system daemon, see [Repair an Obsolete Updater](#repair-an-obsolete-updater).
   Keep the old checkout, Node runtime and dependencies until no loaded job
   or cached Topgrade command needs them.
2. Back up `~/.zshrc`, `~/.zshenv`, `~/.gitconfig`, `~/.ssh/config`, `~/.claude`,
   `~/.codex`, `~/.config`, `Brewfile.local` and `agents/local.json`. An apply
   overwrites managed files. In `.zshrc` and `.zshenv` it keeps only
   `# >>> NAME (managed) >>>` blocks and deletes your other lines.
3. Check that `mise --version` meets the `min_version` in [mise.desktop.toml](../mise.desktop.toml)
   and [mise.spotlight.toml](../mise.spotlight.toml); upgrade it if not.
4. Update the checkout as above, then run `./dotfiles prepare` and
   `./dotfiles diff`. Stop if the preview removes something you need.
5. Run `./dotfiles apply`, `./dotfiles check` and `./dotfiles agents doctor`.
   Read every warning. If you need to recover edits, inspect the
   [file backups](managed-files.md#chezmoi) before another apply.
6. Leave disabled jobs off. Re-enable updates only at the owner's request
   and where [this is allowed](software-updates.md#enable-and-use).

### Repair an Obsolete Updater

If the checkout advanced and the scheduled command disappeared, keep the
checkout, logs and backups. Record whether updates were enabled. Wait for
any running update to finish. For a [headless Mac](software-updates.md#headless-devbox-updates),
have the administrator repair the daemon instead of enabling a second job.

1. From the persistent checkout, run `./dotfiles --help`. If it lists
   `schedule`, run `./dotfiles schedule status` and
   `./dotfiles schedule disable` as the job owner. Otherwise use the
   [maintenance tasks](software-updates.md#disable-reload-and-recover).
   Status can fail for an obsolete job. If the release is unavailable,
   restore connectivity and retry. Stop if you cannot confirm the old job
   is inactive.
2. Follow [After a Long Gap](#after-a-long-gap) from step 2 through the
   profile check. Resolve failures before continuing.
3. Inspect the installed command before enrolling. An old job may still
   point to a missing `maintenance/run.ts`. Follow
   [Recover an Older Schedule](software-updates.md#recover-an-older-schedule)
   if it does. Leave disabled jobs off and stop here. If the owner wants
   updates restored, follow
   [the enrollment instructions](software-updates.md#enable-and-use) using
   the [commands for this checkout](managed-files.md#provisioning). Enabling
   can start an update immediately.
4. After enabling, run `./dotfiles schedule status`. On Linux, confirm the
   timer is enabled and active. Check that both units report `no`:

   ```sh
   systemctl --user show -p NeedDaemonReload \
     dotfiles-software-update.service dotfiles-software-update.timer
   ```

   On macOS, look for confirmation that loaded arguments and environment
   match the plist. A successful exit can still include a reload warning.
   For a user agent, check the working directory and schedule separately:

   ```sh
   launchctl print "gui/$(id -u)/local.dotfiles.software-update"
   ```

   Check the next run's [logs and receipt](software-updates.md#logs-and-alerts).

## Troubleshooting

| Failure                                                                    | Recovery                                                                                                                                                                                                                                                                          |
| -------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A systemd user service cannot find `codex`, `claude`, or another mise tool | Apply dotfiles to refresh the user manager's `PATH`, then rerun the profile check.                                                                                                                                                                                                |
| Homebrew drift                                                             | [Migrate slopwake](profiles.md#choose-a-profile) first if needed. Keep intentional extras in a [local Brewfile](profiles.md#local-homebrew-additions), then review and run `./dotfiles darwin cleanup packages --profile "$(./dotfiles profile)"`, which removes everything else. |
| Git dubious ownership under `/opt/homebrew`                                | Rerun `./dotfiles identity configure-git` with the developer settings above.                                                                                                                                                                                                      |
| GitHub SSH authentication                                                  | Check the local key and rerun [Git configuration](identities.md#developer-git-and-ssh).                                                                                                                                                                                           |
| Secret access over SSH                                                     | Check the deployment recipient and encrypted repository policy in [Identity provisioning](identities.md).                                                                                                                                                                         |
| SSH to a new Mac times out intermittently                                  | Check `pmset -g log` for `Idle Sleep` or `Dark Wake Thermal Emergency`; wake it locally and run `./dotfiles darwin apply power`.                                                                                                                                                  |
