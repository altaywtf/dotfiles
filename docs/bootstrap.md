# Bootstrap Guide

Run commands from the repository root as the target Unix user. Choose a
[profile](profiles.md) first.

## First-Time Prerequisites

### Linux (Ubuntu)

The host owns root-level packages: `git`, `curl`, `zsh`, `tmux`, `mise` on
the system PATH, and `zsh` as login shell. A managed devbox gets them from its
provisioning; elsewhere:

```sh
sudo apt-get install -y git curl zsh tmux lynis age
# sops has no Ubuntu package; install the release binary on a fixed path the
# sudo wrapper resolves. Both downloads stop on a checksum mismatch.
sops_version=3.13.3
arch=$(dpkg --print-architecture)
case "$arch" in
  amd64)
    sops_sha256=e5bec3346a873ae91d871550f3e698c1aad962aff462a080e40f25fde17fef6b
    mise_version=v2026.12.11
    mise_arch=x64
    mise_sha256=5096d3136955bbb50a224aae8eb98672f2063600883ecde30a6e707215745b11
    ;;
  arm64)
    sops_sha256=53b0abacd38ef1b12a66d6c100956691b9cefce018d91f81e73ddf7438b94d77
    mise_version=v2026.12.11
    mise_arch=arm64
    mise_sha256=c24e812a8f39eddf46f8587f4713e9cff0cbde0803227f68d7928bf0f6267235
    ;;
esac
curl -fsSLo /tmp/sops "https://github.com/getsops/sops/releases/download/v${sops_version}/sops-v${sops_version}.linux.${arch}"
echo "${sops_sha256}  /tmp/sops" | sha256sum --check --status &&
  sudo install -m 0755 /tmp/sops /usr/local/bin/sops
curl -fsSLo /tmp/mise "https://github.com/jdx/mise/releases/download/${mise_version}/mise-${mise_version}-linux-${mise_arch}"
echo "${mise_sha256}  /tmp/mise" | sha256sum --check --status &&
  install -D -m 0755 /tmp/mise ~/.local/bin/mise   # installs ~/.local/bin/mise
export PATH="$HOME/.local/bin:$PATH"
sudo chsh -s /usr/bin/zsh "$USER"
mkdir -p ~/projects
git clone https://github.com/altaywtf/dotfiles.git ~/projects/dotfiles
cd ~/projects/dotfiles
./dotfiles prepare
export PATH="$(mise --no-config where node@"$(cat .node-version)")/bin:$PATH"
```

- `workstation` profiles are macOS-only; use `developer` or `devbox`.
- `age` and `sops` come from the host or Homebrew, never mise: the
  [sudo wrapper](../identity/sops-devbox-sudo.ts) calls them by fixed path.
- `devbox` profiles also need Tailscale installed and joined, and systemd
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
export PATH="$(mise --no-config where node@"$(cat .node-version)")/bin:$PATH"
```

- Run Homebrew commands as the user who owns its prefix.
- On a Mac set up over SSH, run `configure-power.ts` from
  [Apply a Profile](#apply-a-profile) right after `prepare`. A fresh Mac mini
  idle-sleeps, and SSH sessions then time out until someone wakes it locally.

Without Git, fetch an archive instead of cloning:

```zsh
mkdir -p ~/projects
curl -fL https://github.com/altaywtf/dotfiles/archive/refs/heads/main.zip \
  -o /tmp/dotfiles-main.zip
ditto -x -k /tmp/dotfiles-main.zip ~/projects
mv ~/projects/dotfiles-main ~/projects/dotfiles
```

Once Git and `gh` work, move the archive aside and clone fresh before any Git
update or contribution.

## Apply a Profile

```zsh
profile=workstation # choose your profile
./homebrew/brew-bundle.ts "$profile" # macOS only
mise trust
./dotfiles diff "$profile"
./dotfiles apply "$profile"
./identity/configure-git.ts --profile "$profile"
gh auth login
```

- Configure [Git authorship and SSH keys](identities.md#developer-git-and-ssh).
- On macOS, install [the pinned Xcode](mobile-and-tv-development.md) with
  `mise run xcode:install`.
- Use [noninteractive identity setup](identities.md#agent-setup) for managed
  Git, SSH and fnox keys. Check [SOPS](identities.md#age-identity) separately
  when a workload uses it.
- Extra Homebrew packages go in a
  [local Brewfile](profiles.md#local-homebrew-additions) or
  [external capabilities](profiles.md#externally-managed-homebrew-capabilities).
- Provisioning that applies from a clone and then deletes it sets
  `DOTFILES_TEMPORARY_SOURCE=1` for `./dotfiles apply`; the profile then
  renders no updater.

On macOS, run these host-wide steps once from the administrator account:

```zsh
./bootstrap/darwin/configure-power.ts --profile "$profile"   # no sleep on power
./bootstrap/darwin/configure-spotlight.ts                    # no indexing
```

Profile checks fail while Spotlight indexes. To keep indexing, skip
`configure-spotlight.ts` and export `DOTFILES_SKIP_SPOTLIGHT_CHECK=1` in
[`zshenv.local`](managed-files.md#local-overrides).

### Workstation Options

- Install licensed Berkeley Mono Variable manually; Ghostty falls back to Menlo.
- On `personal-workstation`, `./bootstrap/darwin/app-store/personal.ts`
  removes unused bundled App Store apps; it may prompt for a password.
- Quit Chrome, then run `./bootstrap/darwin/configure-chrome.ts`. Rerun it
  after adding a Chrome profile.

### Devbox Options

Follow [Devbox setup](devbox.md). On macOS, the logged-in owner may apply the
optional desktop baseline:

```zsh
./bootstrap/darwin/configure-desktop.ts
./verify/bootstrap.ts --profile devbox --desktop
```

For an unattended macOS devbox, turn FileVault off and enable automatic login
for its owner, so a reboot restores user services without a local unlock.

### Verify

Run as each intended Unix user:

```zsh
mise run maintenance:check
./dotfiles check "$profile"
mise run audit host
mise run audit workstation   # workstations
```

Devbox profiles also run [devbox verification](devbox.md#verification).

## Update an Existing Machine

```zsh
cd ~/projects/dotfiles
git pull --ff-only
```

Then follow [Apply a Profile](#apply-a-profile) with the installed profile.
For package-only refreshes, use [Software updates](software-updates.md).

## Troubleshooting

| Failure                                                                    | Recovery                                                                                                                                                                                 |
| -------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A systemd user service cannot find `codex`, `claude`, or another mise tool | Apply dotfiles to refresh the user manager's `PATH`, then rerun the profile check.                                                                                                       |
| Homebrew drift                                                             | Keep intentional extras in a [local Brewfile](profiles.md#local-homebrew-additions), then review and run `./homebrew/brew-bundle.ts --cleanup <profile>`, which removes everything else. |
| Git dubious ownership under `/opt/homebrew`                                | Rerun `configure-git.ts` with the selected profile.                                                                                                                                      |
| GitHub SSH authentication                                                  | Check the local key and rerun [Git configuration](identities.md#developer-git-and-ssh).                                                                                                  |
| Secret access over SSH                                                     | Check the deployment recipient and encrypted repository policy in [Identity provisioning](identities.md).                                                                                |
| SSH to a new Mac times out intermittently                                  | Check `pmset -g log` for `Idle Sleep` or `Dark Wake Thermal Emergency`; wake it locally and run `configure-power.ts`.                                                                    |
