#!/usr/bin/env bash
set -euo pipefail
umask 022

if [ "$(id -u)" = 0 ]; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq age ca-certificates curl git libatomic1 xz-utils zsh >/dev/null
  curl -fsSL https://mise.run | MISE_INSTALL_PATH=/usr/local/bin/mise sh
  useradd --create-home --skel "$(mktemp -d)" --shell /usr/bin/zsh sandbox
  cp -R . /home/sandbox/dotfiles
  chown -R sandbox: /home/sandbox/dotfiles
  cd /home/sandbox/dotfiles
  exec setpriv --reuid sandbox --regid sandbox --init-groups env -i HOME=/home/sandbox USER=sandbox TERM=xterm \
    PATH=/usr/local/bin:/usr/bin:/bin GITHUB_TOKEN="${GITHUB_TOKEN:-}" bash verify/linux/sandbox.sh "$@"
fi

[ -n "$GITHUB_TOKEN" ] || unset GITHUB_TOKEN
profile=("$@")
mise trust
./dotfiles prepare
./dotfiles diff base --personal
./dotfiles diff "${profile[@]}"
test ! -e ~/.config/dotfiles/profile
./dotfiles apply "${profile[@]}"

export PATH="$HOME/.local/share/mise/shims:$PATH"
data="$(node --input-type=module -e 'import {templateData} from "./profiles/selection.ts"; console.log(JSON.stringify(templateData(process.argv[1])))' "${*/--/}")"
managed() { chezmoi --source chezmoi --override-data "$data" "$@"; }
managed diff
managed verify
expect() {
  local status=0
  ./dotfiles check > ~/check.log 2>&1 || status=$?
  cat ~/check.log
  if [ "$1" = pass ]; then test "$status" -eq 0; else test "$status" -ne 0; fi
  grep -qF -- "$2" ~/check.log
}
expect pass 'to do: Git identity'

printf '\n# mine\n' >> ~/.gitconfig
expect pass "warning: $HOME/.gitconfig differs"
: > ~/.gitconfig
expect fail "empty $HOME/.gitconfig"
./dotfiles apply

printf '\nmine\n' >> ~/.codex/AGENTS.md
expect pass "warning: $HOME/.codex/AGENTS.md differs"
for path in ~/.codex/AGENTS.md ~/.claude/rules/* ~/.claude/plugins/marketplaces/uinaf/.claude-plugin/marketplace.json; do
  mv "$path" ~/kept
  expect fail "missing $path"
  mv ~/kept "$path"
done
rm ~/.codex/AGENTS.md
./dotfiles apply
managed verify
expect pass 'to do: Git identity'
if grep 'warning:' ~/check.log; then exit 1; fi
printf 'SANDBOX PASSED: %s\n' "$*"
