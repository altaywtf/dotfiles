# Published Candidate Rehearsal

Run [published.rs](published.rs) in a disposable non-root account on Ubuntu
x64, Ubuntu ARM64 or macOS ARM64 with Git, curl and the CI version of mise.
Use the same command on each native runner. Start from the checkout root.
No account, credentials or repository dependencies are needed.
The rehearsal only creates refs in the disposable repository.

## Newly Published Candidate

Start with a trusted local seed checkout that already contains the inspected
lightweight release tag and history back to the held `verified` tip. Set
`CANDIDATE_SHA`, `RELEASE_TAG` (including `v`) and `HELD_SHA` from the
approved release record. Set `PIN_SHA256` and `ARCHIVE_SHA256` to the reviewed
SHA-256 digests of this runner's `<platform>.pin` file and
`dotfiles-<platform>.tar.gz` respectively. Use full lowercase hex values
without a prefix. The pin digest covers the entire file, including its newline.

```sh
set -eu
umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mise --no-config x 'rust[profile=default]@1.101.0' -- rustc --edition 2024 -Dwarnings verify/lab/published.rs -o "$work/rehearse"
"$work/rehearse" "$PWD" "$(command -v mise)" "$work/trial" \
  --candidate "$CANDIDATE_SHA" "$RELEASE_TAG" "$HELD_SHA" "$PIN_SHA256" "$ARCHIVE_SHA256"
```

The test copies the supplied tag from the seed over the file protocol. It
requires the tag to identify the candidate SHA exactly and the held tip to
be a strict first-parent ancestor. The origin's `main` and `verified` point
to those respective commits. After `prepare`, the test checks the pin's
file digest, version and archive digest before trusting its executable digest.
It verifies the installed executable before and after repair, then runs the
cached plan. An incomplete or mismatched candidate input fails the run.

The rehearsal checks both branch tips, the checkout revision and checkout
cleanliness after each launch. It selects the candidate in
`bootstrap/native/release`, the only file it changes, because a release's own
commit still names an earlier one.
The release's unmodified native launcher uses the public pin and archive
endpoints with a fresh home and a PATH containing only mise and selected
system tools.

## Recovery Checks

The first `prepare` sends HTTPS through an unavailable loopback proxy and
must leave no partial pin. The second uses a planted wrong archive checksum;
mise must report both the expected and actual digests. The rehearsal removes
only the planted pin and retries with public downloads. It checks the fetched
pin and installed executable against the reviewed digests before running the CLI.
It then moves the mise installation and download cache aside, blocks the archive
download, confirms the pin survived, reconnects and verifies the repaired
binary and cached plan.

This rehearsal covers the native downloader and a read-only plan. It does not
exercise profile installation, service enrollment, publication, attestation or
promotion.
Use [verify/release.sh](../release.sh) separately for live `verified` and
source archive parity when authorized.
