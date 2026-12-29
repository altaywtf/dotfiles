#!/usr/bin/env bash
set -euo pipefail
umask 022

if [ "$(id -u)" = 0 ]; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq age ca-certificates curl git libatomic1 xz-utils zsh >/dev/null
  curl -fsSL https://mise.run | MISE_INSTALL_PATH=/usr/local/bin/mise sh
  useradd --create-home --skel "$(mktemp -d)" --shell /usr/bin/zsh sandbox
  chown -R sandbox: origin.git
  if [ -f candidate.tar.gz ]; then
    apt-get install -y -qq strace >/dev/null
    chmod 644 candidate.tar.gz
    export_candidate="$PWD/candidate.tar.gz"
  fi
  exec setpriv --reuid sandbox --regid sandbox --init-groups env -i HOME=/home/sandbox USER=sandbox TERM=xterm \
    PATH=/usr/local/bin:/usr/bin:/bin GITHUB_TOKEN="${GITHUB_TOKEN:-}" SANDBOX_ORIGIN="$PWD/origin.git" \
    SANDBOX_CANDIDATE="${export_candidate:-}" bash "$PWD/sandbox.sh" "$@"
fi

: "${SANDBOX_ORIGIN:?this script changes the account that runs it; use mise run verify:sandbox}"
[ -n "${GITHUB_TOKEN:-}" ] || unset GITHUB_TOKEN
profile=("$@")

managed() {
  local data
  data="$(node --input-type=module -e 'import {templateData} from "./profiles/selection.ts"; console.log(JSON.stringify(templateData(process.argv[1])))' "${profile[*]/--/}")"
  chezmoi --source chezmoi --override-data "$data" "$@"
}

expect() {
  local status=0
  ./dotfiles check > ~/check.log 2>&1 || status=$?
  cat ~/check.log
  if [ "$1" = pass ]; then
    test "$status" -eq 0
    grep -qF -- "$2" ~/check.log
  else
    test "$status" -ne 0
    grep -qF -- "FAILED: configuration: $2" ~/check.log
  fi
}

expect_clean() {
  managed verify
  if [ "$(uname)" = Darwin ]; then return; fi
  expect pass 'to do: Git identity'
  if grep 'warning:' ~/check.log; then exit 1; fi
}

snapshot() {
  find ~/.zshrc* ~/.zshenv* ~/.zprofile* ~/.gitconfig* ~/.ssh ~/.config ~/.claude/settings.json ~/.claude/rules \
    ~/.codex/AGENTS.md ~/.codex/config.toml ~/.local/state/dotfiles/agents \( -type f -o -type l \) | sort > ~/snapshot.paths
  while IFS= read -r path; do
    printf '%s ' "$(find "$path" -maxdepth 0 -exec ls -ldn {} + | awk '{print $1}')"
    if [ -L "$path" ]; then readlink "$path"; else git hash-object --no-filters "$path"; fi
    printf '%s\n' "$path"
  done < ~/snapshot.paths
}

git clone -q "$SANDBOX_ORIGIN" ~/dotfiles
cd ~/dotfiles

apply_previous() (
  # The verified revision may still request the retired ffss marketplace.
  # Serve its last compatible snapshot only during the pre-upgrade install.
  local source
  source="$(sed -n 's|.*"marketplace": "\([^"]*/ffss\)".*|\1|p' agents/layers.json)"
  if [[ -n "$source" && "$source" != altaywtf/ffss ]]; then
    git init -q -b main "$HOME/previous-ffss"
    git -C "$HOME/previous-ffss" fetch -q --depth=1 https://github.com/altaywtf/ffss.git 0e8f1d0a4dc8be3e81c0418dc78825daee3ce601
    git -C "$HOME/previous-ffss" checkout -q -B main FETCH_HEAD
    export GIT_CONFIG_COUNT=2
    export GIT_CONFIG_KEY_0="url.file://$HOME/previous-ffss.insteadOf"
    export GIT_CONFIG_KEY_1="$GIT_CONFIG_KEY_0"
    export GIT_CONFIG_VALUE_0="https://github.com/$source.git"
    export GIT_CONFIG_VALUE_1="https://github.com/$source"
  fi
  ./dotfiles apply "${profile[@]}"
)

if [ -n "${SANDBOX_CANDIDATE:-}" ]; then
  for tool in node pnpm; do
    if command -v "$tool"; then exit 1; fi
  done
  if [ "$(uname)" != Darwin ] && command -v cargo; then exit 1; fi
  test ! -e node_modules
  platform="$(uname -s)-$(uname -m)"
  mkdir -p "$HOME/v0.0.1"
  archive="$HOME/v0.0.1/dotfiles-$platform.tar.gz"
  cp "$SANDBOX_CANDIDATE" "$archive"
  digest() { openssl dgst -sha256 | awk '{print $NF}'; }
  printf '0.0.1 %s %s\n' "$(digest < "$archive")" "$(tar -xOf "$archive" dotfiles | digest)" > "$HOME/$platform.pin"
  if next="$(git rev-parse --quiet --verify origin/next)"; then
    mise trust
    ./dotfiles prepare
    apply_previous
    printf '\n# >>> mine (managed) >>>\nexport MINE=1\n# <<< mine (managed) <<<\n' >> ~/.zshrc
    git worktree add -q --detach "$HOME/release" "$next"
    cat "$HOME/release/bootstrap/native/entry.sh" > "$HOME/release/dotfiles"
    # Redirect both downloads without selecting the launcher's file:// pin shortcut.
    sed -e "s|[$]base/|file://\$HOME/|g" -e "s|'=https'|'=file'|" \
      "$HOME/release/bootstrap/native/launch.sh" > "$HOME/local-launch.sh"
    cat "$HOME/local-launch.sh" > "$HOME/release/bootstrap/native/launch.sh"
    cp "$HOME/$platform.pin" "$HOME/v0.0.1/"
    touch "$HOME/release/bootstrap/native/active"
    config=chezmoi/private_dot_config/topgrade.toml.tmpl
    printf '%s\n' '[misc]' 'only = ["custom_commands"]' '[commands]' \
      '"Managed dotfiles" = "'"$HOME"'/update converge"' \
      '"Codex history" = "node '"$HOME"'/dotfiles/maintenance/transcripts.ts --history --scheduled"' \
      '"Transcript archive" = "node '"$HOME"'/dotfiles/maintenance/transcripts.ts --scheduled"' \
      '"Host hygiene" = "node '"$HOME"'/dotfiles/maintenance/hygiene.ts --apply --scheduled"' > "$HOME/release/$config"
    git -C "$HOME/release" add -f dotfiles bootstrap/native/active bootstrap/native/launch.sh "$config"
    git -C "$HOME/release" -c user.name=sandbox -c user.email=sandbox@localhost commit -qm candidate
    # Simulate a verified push that skipped publication after the stable release.
    git init -q --bare "$HOME/tags.git"
    git config url."file://$HOME/tags.git".insteadOf https://github.com/altaywtf/dotfiles.git
    git -C "$HOME/release" push -q "$HOME/tags.git" HEAD:refs/tags/v0.0.1
    git -C "$HOME/release" -c user.name=sandbox -c user.email=sandbox@localhost commit --allow-empty -qm 'docs: skip release'
    git -C "$HOME/release" push -q "$HOME/tags.git" HEAD:refs/tags/v0.0.2-rc.1
    revision="$(git -C "$HOME/release" rev-parse HEAD)"
    git -C "$HOME/release" push -q origin HEAD:verified
    git worktree remove "$HOME/release"
    mv "$archive" "$archive.offline"
    if mise -C "$HOME" exec -- node "$HOME/dotfiles/maintenance/converge.ts" > ~/upgrade.log 2>&1; then exit 1; fi
    cat ~/upgrade.log
    test "$(git rev-parse HEAD)" = "$revision"
    grep -F "dotfiles-$platform.tar.gz" ~/upgrade.log
    cached_pin="$HOME/.cache/dotfiles/releases/$revision/$platform.pin"
    cmp "$HOME/$platform.pin" "$cached_pin"
    test ! -e "bootstrap/native/$platform.pin"
    mv "$HOME/tags.git" "$HOME/tags.offline"
    mv "$HOME/v0.0.1/$platform.pin" "$HOME/pin.offline"
    test ! -e .git/dotfiles-converge.lock
    mv node_modules "$HOME/old-dependencies"
    glab_config="$HOME/.config/glab-cli/config.yml"
    if [ -f "$glab_config" ]; then cp "$glab_config" "$HOME/glab.before"; fi
    receipt="$HOME/.local/state/dotfiles/updates/software-update.json"
    scheduled() (
      cd "$HOME"
      env PATH="$HOME/.local/share/mise/shims:$HOME/.local/bin:/usr/local/bin:/usr/bin:/bin" \
        "$HOME/.local/share/mise/installs/node/latest/bin/node" "$HOME/dotfiles/maintenance/run.ts" software-update -- "$@"
    )
    slot() {
      scheduled "$HOME/.local/share/mise/shims/topgrade" --config "$HOME/.config/topgrade.toml" \
        --no-tmux --no-ask-retry --no-self-update --notify-end on_failure --yes
    }
    ln -s "$HOME/dotfiles/dotfiles" "$HOME/update"
    grep -F 'no_self_update = true' "$HOME/.config/topgrade.toml"
    if slot > ~/retry.log 2>&1; then exit 1; fi
    grep -F "dotfiles-$platform.tar.gz" ~/retry.log
    test ! -e "$receipt"
    test ! -e .git/dotfiles-converge.lock
    mv "$archive.offline" "$archive"
    status=0
    scheduled sh -c 'exit 23' || status=$?
    test "$status" -eq 23
    grep -F '"exitCode":23,' "$receipt"
    slot 2>&1 | tee ~/first-slot.log
    grep -F "Dotfiles converged at $revision" ~/first-slot.log
    cmp "$config" "$HOME/.config/topgrade.toml"
    grep -F '"exitCode":0,' "$receipt"
    test "$(stat -c %a "$receipt")" = 600
    ./dotfiles check
    grep -qx 'export MINE=1' ~/.zshrc
    snapshot > ~/before
    state="$HOME/.local/state/dotfiles"
    logs="$state/logs"
    if [ "$(uname)" = Darwin ]; then logs="$HOME/Library/Logs/dotfiles"; fi
    printf '{"lastRun":0,"lastCache":%s000,"candidates":{}}\n' "$(date +%s)" > "$state/hygiene.json"
    mv "$HOME/v0.0.1" "$HOME/release.offline"
    (
      cd "$HOME"
      slot 2>&1 | tee ~/cached-slot.log
      grep -F "Dotfiles converged at $revision" ~/cached-slot.log
      for task in 'Codex history' 'Transcript archive' 'Host hygiene'; do
        grep -F "$task: OK" ~/cached-slot.log
      done
      test ! -e "$state/transcripts"
      grep -F '"apply": true' "$logs"/hygiene-*.log
      ./update hygiene --apply --scheduled | grep -F 'next run is not due'
      ./dotfiles/dotfiles check
    )
    awk '/"exitCode":0,/ { successes++ } END { exit successes != 2 }' \
      "$HOME"/.local/state/dotfiles/logs/software-update-history-*.log
    snapshot > ~/after
    diff -u ~/before ~/after
    cmp "$HOME/$platform.pin" "$cached_pin"
    # A cached executable alone cannot authorize this checkout offline.
    mv "$cached_pin" "$HOME/cached.pin"
    if ./dotfiles prepare > ~/missing-pin.log 2>&1; then exit 1; fi
    grep -F 'tags.git' ~/missing-pin.log
    mv "$HOME/cached.pin" "$cached_pin"
    ./dotfiles prepare
    if [ -f "$HOME/glab.before" ]; then
      cmp "$HOME/glab.before" "$glab_config"
    else
      test ! -e "$glab_config"
    fi
    test ! -e node_modules
    printf 'SANDBOX PASSED: candidate upgrade %s\n' "$*"
    exit
  fi
  sed "s|^base=.*|base=file://\$HOME|" bootstrap/native/launch.sh > "$HOME/launch.sh"
  candidate() {
    if [ "$(uname)" = Darwin ]; then
      sh "$HOME/launch.sh" "$@"
      return
    fi
    local status=0 trace
    trace="$(mktemp -d)"
    strace -ff -qq -s 1 -e trace=execve,execveat -o "$trace/exec" sh "$HOME/launch.sh" "$@" || status=$?
    awk -F'"' -v action="$1" -v root="$HOME/.local/share/mise/" '
      /execve(at)?\(.* = 0$/ {
        path = $2
        if (path ~ /\/(node|pnpm|cargo)$/) {
          if (!seen[path]++) print action ": " path
          if (action == "prepare" || action == "diff" || index(path, root) != 1) bad=1
        }
        if (path ~ /\/dotfiles$/) cli=1
        if (path ~ /\/mise$/) mise=1
      }
      END { exit (bad || !mise || (action != "prepare" && !cli)) }
    ' "$trace"/exec.* || { echo "Unexpected bootstrap process for $1" >&2; exit 1; }
    rm "$trace"/exec.*
    rmdir "$trace"
    return "$status"
  }
  candidate prepare
  printf 'local login settings\n' > ~/.zprofile
  candidate diff "${profile[@]}"
  test ! -e ~/.config/dotfiles/profile
  grep -Fxq 'local login settings' ~/.zprofile
  if compgen -G "$HOME/.zprofile.backup.*"; then exit 1; fi
  candidate apply "${profile[@]}"
  printf '%s\n' "${profile[*]/--/}" | cmp - ~/.config/dotfiles/profile
  printf 'local login settings\n' | cmp - ~/.zprofile.backup.*
  cmp chezmoi/dot_zprofile ~/.zprofile
  test -n "$(find ~/.ssh/config -type f -perm 0600)"
  if [ "$(uname)" = Darwin ]; then
    grep -q '"browse"' ~/.config/opencode/opencode.jsonc
    candidate files check
  else
    candidate check
    test ! -e ~/.config/glab-cli
  fi
  snapshot > ~/before
  if [ "$(uname)" != Darwin ]; then
    node="$(mise -C "$HOME" which node)"
    case "$node" in
      "$HOME"/.local/share/mise/installs/node/*/bin/node) rm "$node" ;;
      *) exit 1 ;;
    esac
    if candidate check > ~/check.log 2>&1; then exit 1; fi
    grep -i node ~/check.log
  fi
  candidate apply
  snapshot > ~/after
  diff ~/before ~/after
  if [ "$(uname)" != Darwin ]; then
    test -x "$node"
    candidate check
    test ! -e ~/.config/glab-cli
    candidate files verify
    printf '\n# mine\n' >> ~/.gitconfig
    if candidate files verify > ~/verify.log 2>&1; then exit 1; fi
    grep -F 'chezmoi verification failed' ~/verify.log
    candidate check > ~/check.log 2>&1
    grep -F "warning: $HOME/.gitconfig differs" ~/check.log
    : > ~/.gitconfig
    if candidate check > ~/check.log 2>&1; then exit 1; fi
    grep -F "empty $HOME/.gitconfig" ~/check.log
    rm ~/.gitconfig
    if candidate files verify > ~/verify.log 2>&1; then exit 1; fi
    grep -F 'chezmoi verification failed' ~/verify.log
    if candidate check > ~/check.log 2>&1; then exit 1; fi
    grep -F "missing $HOME/.gitconfig" ~/check.log
  fi
  test ! -e node_modules
  printf 'SANDBOX PASSED: candidate %s\n' "$*"
  exit
fi
mise trust
./dotfiles prepare

if next="$(git rev-parse --quiet --verify origin/next)"; then
  apply_previous
  export PATH="$HOME/.local/share/mise/shims:$PATH"
  printf '\n# >>> mine (managed) >>>\nexport MINE=1\n# <<< mine (managed) <<<\n' >> ~/.zshrc
  git --git-dir="$SANDBOX_ORIGIN" update-ref refs/heads/verified "$next"
  node maintenance/converge.ts
  test "$(git rev-parse HEAD)" = "$next"
  grep -qx 'export MINE=1' ~/.zshrc
  expect_clean
  printf 'SANDBOX PASSED: upgrade %s\n' "$*"
  exit
fi

printf 'local login settings\n' > ~/.zprofile
./dotfiles diff base --personal
./dotfiles diff "${profile[@]}"
test ! -e ~/.config/dotfiles/profile
grep -Fxq 'local login settings' ~/.zprofile
if compgen -G "$HOME/.zprofile.backup.*"; then exit 1; fi
./dotfiles apply "${profile[@]}"
export PATH="$HOME/.local/share/mise/shims:$PATH"
backups=(~/.zprofile.backup.*)
test "${#backups[@]}" -eq 1
printf 'local login settings\n' | cmp - "${backups[0]}"
cmp chezmoi/dot_zprofile ~/.zprofile
test -n "$(find ~/.ssh/config -type f -perm 0600)"
managed diff
expect_clean
if [ "$1" = workstation ]; then
  grep -q '"browse"' ~/.config/opencode/opencode.jsonc
  font_home="$(mktemp -d)"
  node_bin="$(mise -C "$HOME" which node)"
  fonts="$font_home/Library/Fonts"
  mkdir -p "$fonts"
  echo keep > "$fonts/existing.ttf"
  openmono() { HOME="$font_home" "$node_bin" bootstrap/darwin/install-openmono.ts "$@"; }
  openmono
  openmono --check
  test "$(find "$fonts" -name 'OpenMonoNerd-*.ttf' | wc -l)" -eq 4
  mv "$fonts/OpenMonoNerd-Regular.ttf" "$font_home/regular.ttf"
  ln -s "$font_home/regular.ttf" "$fonts/OpenMonoNerd-Regular.ttf"
  openmono --check
  https_proxy=http://127.0.0.1:1 openmono
  test -L "$fonts/OpenMonoNerd-Regular.ttf"
  grep -qx keep "$fonts/existing.ttf"
  echo edited > "$fonts/OpenMonoNerd-Bold.ttf"
  if openmono --check || openmono; then exit 1; fi
  grep -qx edited "$fonts/OpenMonoNerd-Bold.ttf"
  rm "$fonts/OpenMonoNerd-Bold.ttf"
  if openmono --check; then exit 1; fi
  ln -s missing "$fonts/OpenMonoNerd-Bold.ttf"
  if openmono --check 2>"$font_home/error"; then exit 1; fi
  grep -q 'move it aside and repeat the original' "$font_home/error"
  test -L "$fonts/OpenMonoNerd-Bold.ttf"
  rm "$fonts/OpenMonoNerd-Bold.ttf"
  openmono
  openmono --check
fi

snapshot > ~/before
./dotfiles apply
snapshot > ~/after
diff ~/before ~/after

if [ "$(uname)" != Darwin ]; then
  printf '\n# mine\n' >> ~/.gitconfig
  expect pass "warning: $HOME/.gitconfig differs"
  : > ~/.gitconfig
  expect fail "empty $HOME/.gitconfig"
  printf '\nmine\n' >> ~/.codex/AGENTS.md
  ./dotfiles apply
  expect pass "warning: $HOME/.codex/AGENTS.md differs"
  for path in ~/.codex/AGENTS.md ~/.claude/rules/* ~/.claude/plugins/marketplaces/altaywtf-ffss/.claude-plugin/marketplace.json; do
    mv "$path" ~/kept
    expect fail "missing $path"
    mv ~/kept "$path"
  done
  rm ~/.codex/AGENTS.md
  ./dotfiles apply
  expect_clean
fi
printf 'SANDBOX PASSED: %s\n' "$*"
