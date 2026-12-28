#!/bin/sh
set -eu

platform="$(uname -s)-$(uname -m)"
case "$platform" in
  Darwin-arm64|Linux-x86_64|Linux-aarch64) ;;
  *) echo "Unsupported bootstrap platform: $platform" >&2; exit 1 ;;
esac

pin="$(dirname "$0")/$platform.pin"
if ! fields=$(awk '
  NR == 1 && NF == 3 && $1 ~ /^[0-9]+\.[0-9]+\.[0-9]+$/ &&
    length($2) == 64 && length($3) == 64 && $2 $3 ~ /^[a-f0-9]+$/ { valid = 1; print $1, $2, $3 }
  END { exit !(NR == 1 && valid) }
' "$pin"); then
  echo "Missing or invalid bootstrap pin: $pin" >&2
  exit 1
fi
read -r version archive binary <<EOF
$fields
EOF

base=https://github.com/altaywtf/dotfiles/releases/download
url="$base/native/v$version/dotfiles-$platform.tar.gz"
tool="http:dotfiles-native[url=$url,checksum=sha256:$archive]@$version"
valid() {
  root=$(mise --no-config where "$tool" 2>/dev/null) || return 1
  cli="$root/dotfiles"
  [ -f "$cli" ] && [ ! -L "$cli" ] && [ -x "$cli" ] || return 1
  case "$platform" in
    Darwin-*) sum=$(shasum -a 256 "$cli") || return 1 ;;
    Linux-*) sum=$(sha256sum "$cli") || return 1 ;;
  esac
  [ "${sum%% *}" = "$binary" ] || return 1
  bytes=$(od -An -tx1 -N20 "$cli" | tr -d '[:space:]')
  case "$platform:$bytes" in
    Darwin-arm64:cffaedfe0c000001????????02000000????????|\
    Linux-x86_64:7f454c460201????????????????????????3e00|\
    Linux-aarch64:7f454c460201????????????????????????b700) return 0 ;;
    *) return 1 ;;
  esac
}

if ! valid; then
  mise --no-config install --force "$tool"
  valid || { echo "Invalid bootstrap executable for $platform" >&2; exit 1; }
fi
if [ "$#" -eq 1 ] && [ "$1" = prepare ]; then exit 0; fi
exec "$cli" "$@"
