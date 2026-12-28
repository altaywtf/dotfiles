#!/bin/sh
set -eu

mise_bin=$(command -v mise || true)
case "$mise_bin" in
  /*) ;;
  *) echo 'Install mise on an absolute PATH before rehearsing a release' >&2; exit 1 ;;
esac

# Discard host credentials, Git configuration, cache paths and tool overrides.
exec /usr/bin/env -i PATH=/usr/bin:/bin MISE_BIN="$mise_bin" \
  GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0 /bin/sh -eu <<'SH'
umask 077
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
trap 'exit 1' HUP INT TERM
repo=https://github.com/altaywtf/dotfiles
for source in checkout archive; do
  export HOME="$root/$source"
  export TMPDIR="$HOME/tmp"
  mkdir -p "$HOME/bin" "$HOME/repo" "$TMPDIR"
  cd "$HOME/repo" || exit 1
  export PATH="$HOME/bin:/usr/bin:/bin"
  ln -s "$MISE_BIN" "$HOME/bin/mise"
  cat > "$HOME/bin/blocked" <<'BLOCK'
#!/bin/sh
echo "$0" >> "$HOME/calls"
exit 99
BLOCK
  chmod +x "$HOME/bin/blocked"
  for tool in node pnpm cargo rustc; do ln -s blocked "$HOME/bin/$tool"; done
  if [ "$source" = checkout ]; then
    git clone --branch verified --single-branch --no-tags "$repo.git" .
    tag=$(sh bootstrap/native/release.sh)
    printf 'verified: %s (%s)\n' "$(git rev-parse HEAD)" "$tag"
  else
    ln -s blocked "$HOME/bin/git"
    curl -qfsSL --proto '=https' "$repo/archive/refs/tags/$tag.tar.gz" -o "$HOME/source.tar.gz"
    tar -xzf "$HOME/source.tar.gz" --strip-components=1
    printf '%s\n' "$tag" > .release-tag
    printf 'archive: %s\n' "$tag"
  fi
  test ! -e node_modules
  sh bootstrap/native/launch.sh prepare
  ln -s blocked "$HOME/bin/curl"
  GIT_ALLOW_PROTOCOL=file MISE_OFFLINE=1 sh bootstrap/native/launch.sh plan apply base > "$HOME/plan"
  grep '"target":"base"' "$HOME/plan"
  test ! -e "$HOME/calls"
done
cmp "$root/checkout/plan" "$root/archive/plan"
SH
