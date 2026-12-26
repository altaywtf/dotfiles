# Devbox Setup

Start with [Bootstrap](bootstrap.md) and [Identity provisioning](identities.md).
Isolate each identity in its own Unix user, home, credentials, and service
state.

## Managed Linux Devbox

Use `--managed` when a platform owns the machine's networking, lifecycle and
OS updates. The shell, runtimes and coding agents match a standard devbox.
Nothing requires Tailscale, systemd lingering or a scheduled updater.

The image supplies the [Linux prerequisites](bootstrap.md#linux-ubuntu). Your
home directory must persist, and the checkout must live inside it.

```sh
mise trust
./dotfiles diff devbox --managed
./dotfiles apply devbox --managed
./identity/configure-git.ts
gh auth login
./dotfiles check
```

To update, or to recover after the platform replaces the machine, run this from
the checkout. It reuses the saved selection and keeps your data:

```sh
git fetch origin verified
git merge --ff-only FETCH_HEAD
./dotfiles prepare
./dotfiles apply
./dotfiles check
```

If the home directory is lost, start again from [Bootstrap](bootstrap.md) and
[Identity provisioning](identities.md). Keep provider-specific settings in
[local overrides](managed-files.md#local-overrides).

To convert a standard devbox, run
`mise run maintenance:disable` first, then
`./dotfiles apply devbox --managed --switch-profile`.

## Photos Analysis on macOS

After leaving a devbox profile, re-enable photo analysis:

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

Store the age-armored sudo password encrypted to a dedicated sudo age identity
in a mode `0600` file and point `devbox.env` at it:

```sh
SUDO_AGE_CIPHERTEXT_FILE="$HOME/.config/dotfiles/sudo-password.age"
SUDO_AGE_IDENTITY_FILE="$HOME/.config/dotfiles/sudo-age-identity.txt"
```

Run a fixed command, or leave the child unprivileged while allowing its own sudo
calls:

```zsh
./identity/devbox-sudo.ts -- /bin/launchctl kickstart -k system/example.service
./identity/devbox-sudo.ts --nested -- /path/to/service-restart.sh
```

A narrow sudoers allowlist stays the authorization boundary.

## Updates and Cleanup

- macOS: enable the login agent, or have the host's provisioning install the
  [headless updater](software-updates.md#headless-devbox-updates).
- Linux: each user enables the [maintenance timer](software-updates.md#enable-and-use).
  A [managed devbox](#managed-linux-devbox) has none.
- Cleanup: [Host hygiene](software-updates.md#host-hygiene).

## Verification

Run as the intended Unix user:

```zsh
./dotfiles check # reuse the installed devbox selection
./verify/darwin/devbox-services.ts # macOS only
mise run audit devbox --format json
```

Audit prose can contain secrets. Report detector, path, and line from the JSON
without copying matched values.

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
5. Install the [headless updater](software-updates.md#headless-devbox-updates).
6. Run [verification](#verification), then each moved repository's own gate.

Then retire the old host's services, updater, and age recipient, each with its
own proof.
