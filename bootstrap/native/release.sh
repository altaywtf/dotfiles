#!/bin/sh
set -eu

cd "$(dirname "$0")/../.."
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
git diff --quiet "$revision" HEAD -- bootstrap/native agents/codex/defaults.json \
  bootstrap/openmono.json bootstrap/darwin/slopwake.json chezmoi/.chezmoitemplates/mise.toml || {
  echo "Unreleased bootstrap inputs; use the verified branch" >&2
  exit 1
}
printf '%s\n' "${match#* }"
