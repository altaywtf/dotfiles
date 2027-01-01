# Devbox Setup

Give each identity its own Unix user, home, credentials and service state.
For a standard devbox, follow [Bootstrap](bootstrap.md) and
[Identity provisioning](identities.md).

## Managed Linux Devbox

Use `--managed` when the platform provides the [Linux prerequisites](bootstrap.md#linux-ubuntu)
and manages networking, machine replacement and OS updates. Keep the checkout
in a persistent home. You get the standard shell, runtimes and coding agents
without needing Tailscale or systemd lingering. Leave the updater off.

**Switching an existing devbox?** Record its enrollment, wait for updates to
finish and run `./dotfiles schedule disable`. If the command is missing,
[repair the updater](bootstrap.md#repair-an-obsolete-updater) first. Confirm
the old job is inactive before running `./dotfiles apply devbox --managed --switch-profile`.

For a new account:

```sh
./dotfiles prepare
mise trust
./dotfiles diff devbox --managed
./dotfiles apply devbox --managed
```

[Configure Git with personal SSH keys](identities.md#developer-git-and-ssh)
or run `./dotfiles identity apply` for an existing managed identity.
Run `gh auth login`, then `./dotfiles check`.

To update or recover after machine replacement,
[fast-forward the persistent checkout](bootstrap.md#update-an-existing-machine).
Run `./dotfiles prepare`
before `./dotfiles apply` and `./dotfiles check` to reuse the saved selection.

If the home directory is lost, start again from [Bootstrap](bootstrap.md) and
[Identity provisioning](identities.md). Keep provider-specific settings in
[local overrides](managed-files.md#local-overrides).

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

For unattended access, use a [GitHub App](identities.md#github-apps)
with repository-scoped HTTPS tokens and a separate commit identity.

## Sudo Without a Plaintext Password File

Encrypt the sudo password to a dedicated age identity. Save the armored
ciphertext and set both paths in `devbox.env`. Use mode `0600` for all three files:

```sh
SUDO_AGE_CIPHERTEXT_FILE="$HOME/.config/dotfiles/sudo-password.age"
SUDO_AGE_IDENTITY_FILE="$HOME/.config/dotfiles/sudo-age-identity.txt"
```

Run a fixed command or use `--nested` to let an unprivileged child call sudo:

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

For text findings, run `./dotfiles audit devbox` locally. Keep paths and raw
output private. [Review the summary before sharing](security-audits.md).

## Replace a Mac Devbox

Keep the old devbox working until the new one passes every check below.

1. Set the final host name before enrolling anything that records it.
2. Follow [Bootstrap](bootstrap.md) as the new Homebrew owner with the old
   host's profile.
3. Create a new SSH key and [age identity](identities.md#move-or-retire-a-deployment)
   with a verified recovery copy.
4. On the old host, push or archive unpushed branches, stashes, worktrees and
   ignored work.
   Use full clones: tests that swap `HOME` cannot fetch missing blobs over SSH.
   Sign in to coding agents and browsers afresh.
5. If requested, have the administrator install the
   [headless updater](software-updates.md#headless-devbox-updates). Keep the
   user job off when the daemon owns updates.
6. Run [verification](#verification), then each moved repository's own gate.

Then retire the old host's services, updater, and age recipient, each with its
own proof.
