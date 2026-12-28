# Identity Provisioning

Provision credentials per Unix user and host. Keep age, SSH, GitHub, and
provider credentials independently replaceable; profiles select software, not
access.

## Agent Setup

Apply the user's [profile](bootstrap.md#apply-a-profile) first. Run
`./dotfiles identity show --json` to inspect local key paths, fingerprints,
the public age recipient and default Git author. Keep the report private.

Save a local TOML file outside the checkout:

```toml
[principal]
name = "Developer Name"
email = "developer@example.com"
```

Optionally set both `ssh.authentication` and `ssh.signing` to private key
paths under `~/.ssh/`. Without them, setup adopts the keys in the managed
GitHub SSH and Git signing configurations. On a fresh home it generates
unencrypted Ed25519 keys named `identity_auth` and `identity_signing`.

```sh
./dotfiles identity init --from /path/to/identity.toml --json
./dotfiles identity plan --json
./dotfiles identity apply --json
./dotfiles identity doctor --json
```

`init` stores the declaration in `~/.config/dotfiles/identity.toml`. Review
`planned` before applying. `apply` manages the default [Git and SSH](#developer-git-and-ssh)
files and `~/.config/fnox/age.txt`. It creates an age key when that file is
missing and does not look elsewhere, so move an existing key there before setup.
Check its public recipient before and after the move.
Keep the [sudo key](devbox.md#sudo-without-a-plaintext-password-file) separate.

`doctor` exits 1 for local drift or failure. `needs_authorization` means
local setup succeeded and external steps remain unverified. Register each
public key with the correct account and [verify recovery](#verify-recovery)
only with authorization. Remove confirmed tasks from `pending` in the local
`~/.config/dotfiles/identity.json` record. Preserve its key paths and fingerprints.
Restore missing keys before retrying. No command rotates keys or changes remote access.

## GitHub Apps

Use a dedicated Unix account. Install [gh-app-auth](https://github.com/AmadeusITGroup/gh-app-auth)
in `~/.local/share/gh/extensions/gh-app-auth/` and deliver the PEM to
`~/.config/gh/extensions/gh-app-auth/keys/<name>.pem` with mode `0600`.
Use the [same commands](#agent-setup) with this declaration:

```toml
[principal]
kind = "application"
name = "example-app"
email = "123+example-app[bot]@users.noreply.github.com"

[github]
provider = "gh-app-auth"
app_id = 456

[[github.installations]]
account = "example"
id = 789
patterns = ["github.com/example/project"]

[git]
transport = "https"
signing = "github-api"
```

Repeat the installation table per account. GitHub controls actual grants.
`doctor` checks local files and key loading. Verify each installation with
`gh app-auth exec --repo github.com/example/project -- gh api repos/example/project --jq .full_name`.
Use the GitHub API for signed commits. Local commits are unsigned.
The host supplies workload age keys independently.

## Developer Git and SSH

Unattended signing needs an owner-only, unencrypted OpenSSH private key. Back
it up outside this repository, then derive its public key:

```zsh
chmod 0600 ~/.ssh/developer_ed25519
ssh-keygen -y -f ~/.ssh/developer_ed25519 > ~/.ssh/developer_ed25519.pub
chmod 0644 ~/.ssh/developer_ed25519.pub
```

Configure authorship and signing with explicit operator values. When testing
the [native candidate](../CONTRIBUTING.md#test-a-native-candidate), replace
the last line with `bootstrap/native/target/release/dotfiles identity configure-git`.
The candidate requires a saved human profile and both unencrypted private
keys directly under `~/.ssh`. For a managed identity, use `identity apply`.

```zsh
profile=workstation
GIT_USER_NAME='Developer Name' \
GIT_USER_EMAIL='developer@example.com' \
GIT_SIGNING_KEY="$HOME/.ssh/developer_ed25519" \
GIT_SSH_IDENTITY_FILE="$HOME/.ssh/developer_ed25519" \
  ./identity/configure-git.ts --profile "$profile" --non-interactive
```

- Register public keys with GitHub separately for authentication and signing.
- After switching away from a macOS devbox, review `safe.directory` in
  `~/.gitconfig.local`. Native setup removes the `/opt/homebrew` entry it
  marked `# dotfiles: devbox`. Older setup left no marker, so Git still
  trusts that path. Remove the unmarked entry if you no longer need it.
- Move aside conflicting `Host github.com` blocks or an unmanaged
  `~/.ssh/github.config` before setup. Other SSH directives go in
  `~/.ssh/config.local`.
- Inbound SSH needs the administrator's public key in `authorized_keys`, not a
  private key on the target user.

### Directory Identities

A second account gets its own identity under a directory. Put `includeIf`
blocks in `~/.config/git/identities`; `configure-git.ts` never writes it.

```ini
# ~/.config/git/identities
[includeIf "gitdir:~/work/"]
	path = ~/.config/git/work

# ~/.config/git/work
[user]
	name = Developer Name
	email = developer@work.example
	signingkey = ~/.ssh/work_ed25519
```

- Rerun `configure-git.ts` after a change. It adds each identity's public key
  to `allowed_signers.local`, so its commits verify locally.
- The workstation audit warns when an included file is missing.
- Use the real path in `gitdir:` patterns; Git resolves symlinks first.

GitHub picks the account by SSH key. Give the second account a host alias in
`~/.ssh/config.d/<name>.conf`, and clone from `git@github-<name>:owner/repo`:

```sshconfig
Host github-work
  HostName github.com
  User git
  CanonicalizeHostname no
  IdentityFile ~/.ssh/work_ed25519
  IdentitiesOnly yes
  IdentityAgent none
```

Keep `CanonicalizeHostname no`. Without it, an inherited
`CanonicalizeHostname yes` re-matches `Host github.com` and adds the default
key.

## Age Identity

The age **identity** is the private key; its **recipient** is the public
address. To read the public recipient:

```zsh
age-keygen -y ~/.config/fnox/age.txt
```

Keep the [sudo identity](devbox.md#sudo-without-a-plaintext-password-file)
separate from this one. Before protecting live ciphertext:

1. [Back up and verify recovery](#back-up-and-verify-recovery).
2. Give the encrypted repository owner only the public `age1...` recipient.
3. For fnox, install the identity at `~/.config/fnox/age.txt` with mode
   `0600` or set `FNOX_AGE_KEY_FILE`. Update the age provider recipients.
   Run `fnox -c <file> reencrypt` and `fnox -c <file> check --all --strict`.
   Repeat with `-P <profile>` for each named profile.
4. Prove the deployment can decrypt its authorized payloads.

## Back Up and Verify Recovery

Keep one human-controlled item per deployment or workload. An independent
recovery identity has its own item and stays with humans; unattended
deployments reach neither it nor the recovery system.

### 1Password Item Convention

| Metadata                                                        | Convention                                                                  |
| --------------------------------------------------------------- | --------------------------------------------------------------------------- |
| Deployment title                                                | `identity — <principal>@<host>`; the principal is the Unix user or workload |
| Independent recovery title                                      | `identity — <scope> recovery`                                               |
| `Identity.kind`                                                 | `deployment` or `recovery`                                                  |
| `Identity.principal`                                            | The owning principal, or the recovery scope                                 |
| `Identity.age-recipient`                                        | Public recipient as a text field; label extra recipients by key purpose     |
| `Deployment.host`, `Deployment.unix-user`, `Deployment.profile` | Current deployment metadata, where applicable                               |
| `Lifecycle.status`                                              | `active`, `transitional`, or `retained-recovery`                            |
| Tags                                                            | `identity`, `age`, and exactly one of `deployment` or `recovery`            |

- Label attachments by purpose: `age-identity`, `sudo-age-identity`,
  `ssh-key`, or the App key. Record filenames, creation dates, public
  fingerprints, and runtime paths.
- Private keys go in file attachments, not notes. Item IDs and private
  recovery references stay out of Git.
- Edit items in place to keep their IDs and consumer references.
- An archived deployment key stays `Identity.kind=deployment` with
  `Lifecycle.status=retained-recovery`.

### Verify Recovery

Backing up deployment attachments needs the owner's authorization and never
grants access to independent recovery keys. Before relying on an identity or
retiring its predecessor:

1. Attach its private identity file to the correct item.
2. Restore the attachment to an owner-only temporary path.
3. Compare `age-keygen -y /path/to/restored-keys.txt` with the intended
   recipient from the deployment host.
4. In an isolated environment where the attachment is the only key source,
   decrypt an authorized payload without printing it. Repeat without the
   attachment and require failure.
5. Verify other attachments against their live source, record the date, and
   remove the restored copies.

## Encrypted Secret Repositories

Each consumer owns its encrypted payloads, wrappers, and recipient policy.

Prefer a separate provider credential per identity. Public recipients,
fingerprints, Git authorship, GitHub App IDs, and ciphertext may be tracked;
private keys, provider tokens, plaintext env files, and recovery-item
references may not.

## Move or Retire a Deployment

Create a new age identity for a new host:

1. Provision it and verify its recovery copy.
2. Replace the old recipient with the new recipient in the consumer policy.
3. Re-encrypt each affected payload with a trusted recovery identity.
4. Verify the new identity can decrypt only its authorized payloads.
5. Rotate the credentials. Old Git revisions remain decryptable by the old key.
6. Remove the retired local identity after its consumers have moved.

Moving a retained key instead needs the owner's approval; a host rename does
not revoke a key. Archive or delete an item only after it has no live
consumers and its replacement and recovery work. Keep keys still needed for
historical ciphertext as retained recovery material. Never remove the last copy.
