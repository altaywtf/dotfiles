# Devbox Setup

Start with [Bootstrap](bootstrap.md) and [Identity provisioning](identities.md).
Isolate each identity in its own Unix user, home, credentials, and service
state.

## Photos Analysis on macOS

Devbox profiles disable `com.apple.photoanalysisd` for the user, and
`./dotfiles check` fails while it is enabled. iCloud Photos syncing is
separate: System Settings → Apple Account → iCloud → Photos. After leaving a
devbox profile, restore analysis if wanted:

```sh
launchctl enable gui/$(id -u)/com.apple.photoanalysisd
```

## Local Configuration

Optional per-user settings live in `~/.config/dotfiles/devbox.env`, mode `0600`:

```sh
DEVBOX_USER=example
```

Human GitHub access uses personal SSH keys. Unattended access uses
repository-scoped GitHub App tokens over HTTPS and a separate commit identity.

## Sudo Without a Plaintext Password File

Store `SUDO_PASSWORD_AGE` in the user's SOPS payload, encrypted to a dedicated
sudo age identity. Add these paths to `devbox.env`:

```sh
SOPS_SUDO_SECRET_FILE="$HOME/projects/example/vault/secrets/identity/user-sudo.sops.json"
SUDO_AGE_IDENTITY_FILE="$HOME/.config/dotfiles/sudo-age-identity.txt"
```

Run a fixed command, or leave the child unprivileged while allowing its own sudo
calls:

```zsh
./identity/sops-devbox-sudo.ts -- /bin/launchctl kickstart -k system/example.service
./identity/sops-devbox-sudo.ts --nested -- /path/to/service-restart.sh
```

A narrow sudoers allowlist stays the authorization boundary.

## Rex

All macOS profiles install the `rex-app` cask. Open Rex once, then apply the
profile again. A devbox then opens Rex at login, and `~/.local/bin/rex` links
the CLI so `ssh://` clients find it. Add the host in each Rex app under
Settings > Remote Hosts. A Rex installed outside Homebrew needs
`brew install --cask --adopt rex-app` once.

The cask updates itself, so `brew upgrade` skips it. A running app updates
itself; for a stopped one, the [scheduled updater](software-updates.md)
installs the newest Superlogical-signed build from the app's own update feed
([rex.ts](../maintenance/darwin/rex.ts)). The same run installs the `xterm-rex`
terminfo entry and ssh guard. The Rex server takes a new build when it next
starts with no clients attached.

## Updates and Cleanup

- macOS: enroll [headless updates](software-updates.md#headless-devbox-updates)
  as the Homebrew owner.
- Linux: each user enables the [maintenance timer](software-updates.md#enable-and-use).
- Cleanup: [Host hygiene](software-updates.md#host-hygiene).

## Verification

Run as the intended Unix user:

```zsh
./dotfiles check devbox # use personal-devbox for that profile
./verify/darwin/devbox-services.ts # macOS only
mise run audit devbox --format json
```

Audit prose can contain secrets. Report detector, path, and line from the JSON
without copying matched values. For leftover development services, use the
read-only [workload diagnostic](software-updates.md#development-workload-diagnostics).

## Replace a Mac Devbox

Keep the old devbox working until the new one passes every check below.

1. Set the final host name before enrolling anything that records it.
2. Follow [Bootstrap](bootstrap.md) as the new Homebrew owner with the old
   host's profile.
3. Create a new SSH key and [age identity](identities.md#move-or-retire-a-deployment)
   with a verified recovery copy.
4. On the old host, push or archive unpushed branches, stashes, worktrees, and
   ignored work. Clone repositories in full, not blobless: tests that swap
   `HOME` cannot fetch missing blobs over SSH. Sign in to coding agents and
   browsers afresh.
5. Enroll [headless updates](software-updates.md#headless-devbox-updates).
6. Run [verification](#verification), then each moved repository's own gate.

Then retire the old host's services, updater, and age recipient, each with its
own proof.
