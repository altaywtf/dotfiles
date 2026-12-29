# Devbox Setup

Start with [Bootstrap](bootstrap.md) and [Identity provisioning](identities.md).
Isolate each identity in its own Unix user, home, credentials, and service
state.

## Managed Linux Devbox

Use `--managed` when a platform owns the machine's networking, lifecycle and
OS updates. The shell, runtimes and coding agents match a standard devbox.
Nothing requires Tailscale, systemd lingering or a scheduled updater.

The image supplies the [Linux prerequisites](bootstrap.md#linux-ubuntu). Your
home directory must persist, and the checkout must live inside it. For
personal SSH keys, supply `GIT_USER_NAME`, `GIT_USER_EMAIL`, `GIT_SIGNING_KEY`
and `GIT_SSH_IDENTITY_FILE` to the Git setup command as described in
[Bootstrap](bootstrap.md#apply-a-profile). If the account already has a managed
identity, use `./dotfiles identity apply` instead of `configure-git`.

```sh
./dotfiles prepare
mise trust
./dotfiles diff devbox --managed
./dotfiles apply devbox --managed
GIT_USER_NAME="${GIT_USER_NAME:?}" GIT_USER_EMAIL="${GIT_USER_EMAIL:?}" \
  GIT_SIGNING_KEY="${GIT_SIGNING_KEY:?}" GIT_SSH_IDENTITY_FILE="${GIT_SSH_IDENTITY_FILE:?}" \
  ./dotfiles identity configure-git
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

Before converting a standard devbox, record its enrollment and wait for any
update to finish. Run `./dotfiles schedule disable` and confirm the old job is
inactive before `./dotfiles apply devbox --managed --switch-profile`. If the
old command is missing, [repair the updater](bootstrap.md#repair-an-obsolete-updater)
before switching. Leave the managed devbox unenrolled.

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
in a mode `0600` file and point `devbox.env` at it. Keep the identity file
and `devbox.env` at mode `0600` as well:

```sh
SUDO_AGE_CIPHERTEXT_FILE="$HOME/.config/dotfiles/sudo-password.age"
SUDO_AGE_IDENTITY_FILE="$HOME/.config/dotfiles/sudo-age-identity.txt"
```

Run a fixed command, or leave the child unprivileged while allowing its own sudo
calls:

```zsh
./dotfiles identity sudo -- /bin/launchctl kickstart -k system/example.service
./dotfiles identity sudo --nested -- /path/to/service-restart.sh
```

A narrow sudoers allowlist stays the authorization boundary.

## Updates and Cleanup

Enroll only at the owner's request, after applying from a persistent checkout.
For a standard devbox with a user job, run `./dotfiles schedule enable`,
then check `./dotfiles schedule status` separately. Enabling can start an
update immediately.

- macOS: enable the login agent, or have the host's provisioning install the
  [headless updater](software-updates.md#headless-devbox-updates).
- Linux: each user can enable the [maintenance timer](software-updates.md#enable-and-use).
  A [managed devbox](#managed-linux-devbox) has none.
- Cleanup: [Host hygiene](software-updates.md#host-hygiene).

## Verification

Run as the intended Unix user:

```zsh
./dotfiles check # reuse the installed devbox selection
mise run verify:devbox-services # macOS only
mise run audit devbox --format json
```

The audit task runs `./dotfiles audit devbox --json`. The summary includes
user names, counts, rule IDs and severities.
Review it before sharing. For local diagnosis, run `./dotfiles audit devbox`
to see text findings. Keep paths and raw scanner output private.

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
5. If requested, have the administrator install the
   [headless updater](software-updates.md#headless-devbox-updates). Keep the
   user job off when the daemon owns updates.
6. Run [verification](#verification), then each moved repository's own gate.

Then retire the old host's services, updater, and age recipient, each with its
own proof.
