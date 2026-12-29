# Published Candidate Rehearsal

Run [published.rs](published.rs) in a disposable non-root account on Ubuntu
x64, Ubuntu ARM64 or macOS ARM64 with Git, curl and the CI version of mise.
Use the same command on each native runner. Start from the checkout root.
No account, credentials or repository dependencies are needed.
Only public downloads and the two pinned Git commits are required.

```sh
set -eu
umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
seed="$PWD"
revision=f4d4f616e4d9f5ecb7758000803a73aa1db5f5f1
if ! git cat-file -e "$revision^" 2>/dev/null; then
  seed="$work/seed.git"
  git init -q --bare "$seed"
  git -C "$seed" fetch --no-tags --depth=2 https://github.com/altaywtf/dotfiles.git "$revision:refs/heads/main"
fi
mise --no-config x 'rust[profile=default]@1.101.0' -- rustc --edition 2024 -Dwarnings verify/lab/published.rs -o "$work/rehearse"
"$work/rehearse" "$seed" "$(command -v mise)" "$work/trial"
```

The setup fetch is by immutable object ID only for source copies without
Git history. The rehearsal creates its own file-only origin with `main` and
`v14.50.4` at the published commit and `verified` held at its parent. It checks
both branch tips, the checkout revision and checkout cleanliness after each
launch. Git tag resolution uses that origin. The release's unmodified native
launcher uses the public pin and archive endpoints with a fresh home and a
PATH containing only mise and selected system tools. This release uses
`shasum -a 256` on macOS and `sha256sum` on Linux. Its archive and executable
digests were measured separately from the three public release archives and
compared with the corresponding pins.

The first `prepare` sends HTTPS through an unavailable loopback proxy and
must leave no partial pin. The second uses a planted wrong archive checksum;
mise must report both the expected and actual digests. The rehearsal removes
only the planted pin and retries with public downloads. It checks the fetched
pin and installed executable against recorded values before running the CLI.
It then moves the mise installation and download cache aside, blocks the archive
download, confirms the pin survived, reconnects and verifies the repaired
binary and cached plan.

For a new subject, review the exact commit, held tip, version and both hashes
independently before updating the constants and seed revision. The held tip
here is the candidate's parent, not a claim about any live branch.

The root `./dotfiles` at this revision still depends on Node. This rehearsal
covers the native downloader and a read-only plan. It does not exercise profile
installation, service enrollment, publication, attestation or promotion.
Use [verify/release.sh](../release.sh) separately for live `verified` and
source archive parity when authorized.
