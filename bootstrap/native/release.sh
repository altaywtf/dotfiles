#!/bin/sh
set -eu

cd "$(dirname "$0")/../.."
# A source archive has no history. Only accept the tag saved by the archive
# download, even when extracted inside another repository.
if [ ! -e .git ]; then
  if [ -f .release-tag ] && awk '
    NR == 1 && /^v[0-9]+\.[0-9]+\.[0-9]+$/ { tag = $0 }
    END { if (NR != 1 || !tag) exit 1; print tag }
  ' .release-tag; then
    exit 0
  fi
  echo "Missing or invalid archive release tag; see docs/bootstrap.md" >&2
  exit 1
fi

# Scheduled updates fetch without tags. Match only canonical stable tags on
# this checkout's first-parent history, never an unrelated newer release.
tags=$(mktemp)
trap 'rm -f "$tags"' EXIT
git ls-remote --tags --refs https://github.com/altaywtf/dotfiles.git 'refs/tags/v*' > "$tags"
match=$(git rev-list --first-parent HEAD | awk '
  FILENAME != "-" {
    if ($2 ~ /^refs\/tags\/v[0-9]+\.[0-9]+\.[0-9]+$/) tags[$1] = substr($2, 11)
    next
  }
  !found && $1 in tags { print $1, tags[$1]; found = 1 }
  END { if (!found) exit 1 }
' "$tags" -) || {
  echo "No matching release in this checkout; fetch full history or use verified" >&2
  exit 1
}
revision=${match% *}
# Cargo never builds integration tests into the released executable.
git diff --quiet "$revision" HEAD -- dotfiles bootstrap/native ':(exclude)bootstrap/native/tests' \
  identity/sudo-age-askpass.sh agents/codex/defaults.json bootstrap/openmono.json \
  bootstrap/darwin/slopwake.json chezmoi/.chezmoitemplates/mise.toml || {
  echo "Unreleased bootstrap inputs; use the verified branch" >&2
  exit 1
}
printf '%s\n' "${match#* }"
