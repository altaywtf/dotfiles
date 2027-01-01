#!/bin/sh
set -eu

platform="$(uname -s)-$(uname -m)"
case "$platform" in
  Darwin-arm64|Linux-x86_64|Linux-aarch64) ;;
  *) echo "Unsupported bootstrap platform: $platform" >&2; exit 1 ;;
esac

lookup=false
if [ "${1:-}" = cli-path ]; then
  if [ "$#" -ne 1 ]; then echo 'Usage: ./dotfiles cli-path' >&2; exit 2; fi
  lookup=true
fi
not_installed() {
  echo "The pinned CLI is not installed or not intact. Run ./dotfiles prepare" >&2
  exit 1
}

base=https://github.com/altaywtf/dotfiles/releases/download
dir=$(dirname "$0")
tmp=
tag=
case "$base" in
  file://*) pin="$dir/$platform.pin" ;;
  *)
    if ! tag=$(awk '
      NR == 1 && /^v[0-9]+\.[0-9]+\.[0-9]+$/ { tag = $0 }
      END { if (NR != 1 || !tag) exit 1; print tag }
    ' "$dir/release"); then
      echo "Missing or invalid CLI release: $dir/release" >&2
      exit 1
    fi
    cache="${XDG_CACHE_HOME:-$HOME/.cache}/dotfiles/releases/$tag"
    pin="$cache/$platform.pin"
    if [ ! -f "$pin" ]; then
      if $lookup; then not_installed; fi
      mkdir -p "$cache"
      tmp=$(mktemp "$cache/.pin.XXXXXXXX")
      trap 'rm -f "$tmp"' EXIT
      curl -qfsSL --proto '=https' --max-time 60 --max-filesize 256 \
        "$base/$tag/$platform.pin" > "$tmp"
      pin=$tmp
    fi
    ;;
esac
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

if [ -n "$tag" ] && [ "v$version" != "$tag" ]; then
  echo "Bootstrap pin does not match $tag" >&2
  exit 1
fi
if [ -n "${tmp:-}" ]; then
  mv "$tmp" "$cache/$platform.pin"
  trap - EXIT
fi
url="$base/v$version/dotfiles-$platform.tar.gz"
tool="http:dotfiles-native[url=$url,checksum=sha256:$archive]@$version"
valid() {
  root=$(mise --no-config where "$tool" 2>/dev/null) || return 1
  cli="$root/dotfiles"
  # The signed Mach-O requires its bundle's Info.plist. Unsigned build
  # candidates and older releases still have a standalone executable.
  if [ "$platform" = Darwin-arm64 ]; then
    for app in dotfiles.app Dotfiles.app; do
      if [ -d "$root/$app" ]; then
        cli="$root/$app/Contents/MacOS/dotfiles"
        break
      fi
    done
  fi
  [ -f "$cli" ] && [ ! -L "$cli" ] && [ -x "$cli" ] || return 1
  case "$platform" in
    Darwin-*)
      sum=$(/usr/bin/openssl dgst -sha256 < "$cli") || return 1
      sum=${sum##* }
      ;;
    Linux-*)
      sum=$(sha256sum "$cli") || return 1
      sum=${sum%% *}
      ;;
  esac
  [ "$sum" = "$binary" ] || return 1
  bytes=$(od -An -tx1 -N20 "$cli" | tr -d '[:space:]')
  case "$platform:$bytes" in
    Darwin-arm64:cffaedfe0c000001????????02000000????????|\
    Linux-x86_64:7f454c460201????????????????????????3e00|\
    Linux-aarch64:7f454c460201????????????????????????b700) return 0 ;;
    *) return 1 ;;
  esac
}

if ! valid; then
  if $lookup; then not_installed; fi
  mise --no-config install --force "$tool"
  valid || { echo "Invalid bootstrap executable for $platform" >&2; exit 1; }
fi
if $lookup; then printf '%s\n' "$cli"; exit 0; fi
if [ "$#" -eq 1 ] && [ "$1" = prepare ]; then exit 0; fi
if [ "$platform" = Darwin-arm64 ] && [ "${1:-}" = software-update ]; then
  exec "$cli" launch-updater "$binary" "$@"
fi
exec "$cli" "$@"
