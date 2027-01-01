#!/usr/bin/env bash
set -euo pipefail
umask 022

if [ "$(id -u)" = 0 ]; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq age ca-certificates curl git libatomic1 openssl xz-utils zsh >/dev/null
  curl -fsSL https://mise.run | MISE_INSTALL_PATH=/usr/local/bin/mise sh
  useradd --create-home --skel "$(mktemp -d)" --shell /usr/bin/zsh sandbox
  chown -R sandbox: origin.git
  if [ -f previous.tar.gz ]; then
    chmod 644 previous.tar.gz
    export_previous="$PWD/previous.tar.gz"
  fi
  if [ -f release.tar.gz ]; then
    chmod 644 release.tar.gz
    export_release="$PWD/release.tar.gz"
  fi
  if [ -f candidate.tar.gz ]; then
    apt-get install -y -qq strace >/dev/null
    chmod 644 candidate.tar.gz
    export_candidate="$PWD/candidate.tar.gz"
  fi
  exec setpriv --reuid sandbox --regid sandbox --init-groups env -i HOME=/home/sandbox USER=sandbox TERM=xterm \
    PATH=/usr/local/bin:/usr/bin:/bin GITHUB_TOKEN="${GITHUB_TOKEN:-}" SANDBOX_ORIGIN="$PWD/origin.git" \
    SANDBOX_UPDATE="${SANDBOX_UPDATE:-}" SANDBOX_PREVIOUS="${export_previous:-}" \
    SANDBOX_CANDIDATE="${export_candidate:-}" SANDBOX_RELEASE="${export_release:-}" bash "$PWD/sandbox.sh" "$@"
fi

: "${SANDBOX_ORIGIN:?this script changes the account that runs it; use mise run verify:sandbox}"
[ -n "${GITHUB_TOKEN:-}" ] || unset GITHUB_TOKEN
profile=("$@")

if [ -n "${SANDBOX_RELEASE:-}" ] && [ -n "${SANDBOX_CANDIDATE:-}" ]; then
  echo 'Use either SANDBOX_RELEASE or SANDBOX_CANDIDATE' >&2
  exit 2
fi
if [ "$(uname)" = Darwin ] && [ "$1" != workstation ]; then
  echo 'Use the workstation fixture on macOS' >&2
  exit 2
fi

managed() {
  local data
  data="$(./dotfiles profile-data "${profile[*]/--/}")"
  chezmoi --source chezmoi --override-data "$data" "$@"
}

expect() {
  local status=0 expected=0 line="$2"
  if [ "$1" = fail ]; then expected=1; fi
  shift 2
  if [ "$#" = 0 ]; then set -- ./dotfiles check; fi
  ( "$@" ) > ~/check.log 2>&1 || status=$?
  if [ "$status" -ne "$expected" ] || ! grep -Fxq -- "$line" ~/check.log; then
    printf '%s: expected exit %s and line "%s"; got exit %s:\n' "$*" "$expected" "$line" "$status" >&2
    cat ~/check.log >&2
    exit 1
  fi
}

expect_clean() {
  managed verify
  if [ "$(uname)" = Darwin ]; then return; fi
  expect pass 'to do: Git identity: see docs/identities.md#developer-git-and-ssh'
  if grep -q 'warning:' ~/check.log; then cat ~/check.log >&2; exit 1; fi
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

next="$(git rev-parse --quiet --verify refs/remotes/origin/next || :)"
if [ -n "$next" ] || [ -n "${SANDBOX_UPDATE:-}" ]; then
  # Only advance a private copy, even if CI supplied its own working checkout.
  git clone -q --bare --no-local "$SANDBOX_ORIGIN" "$HOME/upgrade.git"
  git remote set-url origin "$HOME/upgrade.git"
elif [ -n "${SANDBOX_PREVIOUS:-}" ]; then
  echo 'SANDBOX_PREVIOUS requires an origin with a next branch' >&2
  exit 2
fi

activated() {
  test ! -L "$1/dotfiles"
  test -x "$1/dotfiles"
  grep -Fxq "exec sh bootstrap/native/launch.sh \"\$@\"" "$1/dotfiles"
}

platform="$(uname -s)-$(uname -m)"
digest() { openssl dgst -sha256 | awk '{print $NF}'; }
mirror() {
  local version="$1" directory="$HOME/v$1" archive_hash binary_hash
  local file="$directory/dotfiles-$platform.tar.gz" cli=dotfiles
  mkdir "$directory"
  cp "$2" "$file"
  archive_hash="$(digest < "$file")"
  if [ "$platform" = Darwin-arm64 ]; then
    local listing app
    listing="$(tar -tzf "$file")"
    for app in dotfiles.app Dotfiles.app; do
      if grep -Fxq "$app/Contents/MacOS/dotfiles" <<< "$listing"; then
        cli="$app/Contents/MacOS/dotfiles"
        break
      fi
    done
  fi
  binary_hash="$(tar -xOf "$file" "$cli" | digest)"
  printf '%s %s %s\n' "$version" "$archive_hash" "$binary_hash" > "$directory/$platform.pin"
}

input="${SANDBOX_RELEASE:-${SANDBOX_CANDIDATE:-}}"
if [ -n "$input" ]; then
  mirror 0.0.1 "$input"
  archive="$HOME/v0.0.1/dotfiles-$platform.tar.gz"
  cp "$HOME/v0.0.1/$platform.pin" "$HOME/$platform.pin"
fi

# The disposable checkout alone gets a local mirror. Keep the entry point intact.
local_release() {
  local dir="$1/bootstrap/native"
  activated "$1"
  sed "s|^base=.*|base=file://\$HOME|" "$dir/launch.sh" > "$HOME/local-launch.sh"
  grep -Fxq "base=file://\$HOME" "$HOME/local-launch.sh"
  cat "$HOME/local-launch.sh" > "$dir/launch.sh"
  cp "$HOME/v${2:-0.0.1}/$platform.pin" "$dir/$platform.pin"
}

check_backup() {
  local backups=("$HOME"/.zprofile.backup.*)
  test "${#backups[@]}" -eq 1
  test -f "${backups[0]}"
  test ! -L "${backups[0]}"
  printf 'local login settings\n' | cmp - "${backups[0]}"
}

check_upgrade() {
  test "$(git symbolic-ref HEAD)" = refs/heads/main
  test "$(git rev-parse --symbolic-full-name '@{upstream}')" = refs/remotes/origin/main
  test "$(git symbolic-ref refs/remotes/origin/HEAD)" = refs/remotes/origin/main
  test "$(git -C "$HOME/upgrade.git" symbolic-ref HEAD)" = refs/heads/main
  test "$(git rev-parse HEAD)" = "$1"
  printf '%s\n' "${profile[*]/--/}" | cmp - ~/.config/dotfiles/profile
  test ! -e ~/.config/dotfiles/profile.pending
}

check_workstation_apps() {
  local hex="$HOME/Applications/Blood Hex.app"
  local app cli cask
  for cask in opencode-desktop claude chatgpt grok-build-app; do
    grep -Fxq "cask \"$cask\"" homebrew/Brewfile.workstation
  done
  for app in OpenCode Claude ChatGPT "Grok Build"; do
    test -d "/Applications/$app.app"
  done
  for cli in opencode claude codex grok; do
    PATH="$HOME/.local/share/mise/shims:$HOME/.local/bin:$PATH" "$cli" --version
  done
  test -L "$HOME/.grok/plugins/ffss"
  test -f "$HOME/.cursor/plugins/local/ffss/plugin.json"
  grep -Fxq 'alwaysApply: true' "$HOME/.cursor/plugins/local/ffss/rules/"*.mdc
  "$HOME/.local/share/mise/shims/grok" inspect --json | "$HOME/.local/share/mise/shims/jq" -e '
    any(.plugins[]; .name == "ffss" and .enabled and .trusted and (.path | contains("/.claude/") | not))
    and (.externalCompat.cells | length > 0 and all(.[]; .enabled == false))
    and any(.projectInstructions[]; .path | contains("/agent-plugins/altaywtf-ffss/rules/"))
  ' >/dev/null
  ./dotfiles darwin check apps --profile workstation
  https_proxy=http://127.0.0.1:1 ./dotfiles darwin apply apps --profile workstation
  test "$(/usr/bin/plutil -extract CFBundleExecutable raw "$hex/Contents/Info.plist")" = blood-hex
  mv "$hex" "$HOME/held.app"
  if ./dotfiles darwin check apps --profile workstation; then exit 1; fi
  ln -s "$HOME/held.app" "$hex"
  if ./dotfiles darwin apply apps --profile workstation; then exit 1; fi
  test -L "$hex"
  unlink "$hex"
  mv "$HOME/held.app" "$hex"
  ./dotfiles darwin check apps --profile workstation
}

apply_previous() {
  : "${SANDBOX_PREVIOUS:?supply the certified native predecessor archive}"
  : "${input:?supply the new release or candidate archive}"
  test "$(git symbolic-ref --short HEAD)" = verified
  git merge-base --is-ancestor HEAD "$next"
  mirror 0.0.0 "$SANDBOX_PREVIOUS"
  local_release "$PWD" 0.0.0
  cmp "$HOME/v0.0.0/$platform.pin" "bootstrap/native/$platform.pin"
  git add -f bootstrap/native/launch.sh "bootstrap/native/$platform.pin"
  git -c user.name=sandbox -c user.email=sandbox@localhost commit -qm 'Mirror predecessor locally'
  baseline="$(git rev-parse HEAD)"
  git branch -m main
  git push -qu origin main
  git -C "$HOME/upgrade.git" symbolic-ref HEAD refs/heads/main
  git remote set-head origin main
  # Parent the exact next tree on the mirrored baseline for a clean fast-forward.
  next="$(git -c user.name=sandbox -c user.email=sandbox@localhost commit-tree "$next^{tree}" -p HEAD -m next)"
  test "$(git rev-parse "$next^")" = "$baseline"
  git worktree add -q --detach "$HOME/release" "$next"
  activated "$HOME/release"
  test ! -e node_modules
  ./dotfiles prepare
  printf 'local login settings\n' > ~/.zprofile
  ./dotfiles apply "${profile[@]}"
  check_upgrade "$baseline"
  check_backup
  cmp chezmoi/dot_zprofile ~/.zprofile
  printf '\n# >>> mine (managed) >>>\nexport MINE=1\n# <<< mine (managed) <<<\n' >> ~/.zshrc
}

# Follow a machine from verified to main with the released CLI and its own
# launcher, through the command that the schedule runs.
update_machine() {
  local shipped broken repaired receipt="$HOME/.local/state/dotfiles/updates/software-update.json"
  shipped="$(git rev-parse origin/main)"
  git merge-base --is-ancestor origin/verified "$shipped"
  git reset -q --keep origin/verified
  baseline="$(git rev-parse HEAD)"
  printf 'Updating %s from %s to %s\n' "$*" "$baseline" "$shipped"
  if [ "$(uname)" = Darwin ]; then
    # Accept every valid Brewfile as installed. The runner lacks most packages.
    mkdir "$HOME/stand-in"
    cat > "$HOME/stand-in/brew" <<BREW
#!/bin/sh
if [ "\$1 \$2 \$3 \$4" = "bundle check --no-upgrade --file" ]; then
  exec "$(command -v brew)" bundle list --all --file "\$5" >/dev/null
fi
exec "$(command -v brew)" "\$@"
BREW
    chmod 755 "$HOME/stand-in/brew"
    export PATH="$HOME/stand-in:$PATH"
  fi
  # The payload names its parent, which must be the signed app on a Mac.
  cat > "$HOME/scheduled" <<SCHEDULED
#!/bin/sh
set -eu
if [ "\$(uname)" = Darwin ]; then ps -p "\$PPID" -o comm= > "$HOME/parent"; fi
exec "$HOME/dotfiles/dotfiles" converge
SCHEDULED
  chmod 755 "$HOME/scheduled"
  slot() (
    cd "$HOME"
    ./dotfiles/dotfiles software-update -- "$HOME/scheduled" 2>&1 | tee "$HOME/update.log"
  )
  converged() {
    slot
    check_upgrade "$1"
    grep -Fq "Dotfiles converged at $1" "$HOME/update.log"
    grep -qF '"exitCode":0,' "$receipt"
    check_backup
    grep -qx 'export MINE=1' ~/.zshrc
    if [ "$(uname)" = Darwin ]; then
      ./dotfiles files verify
      ./dotfiles agents check
      ./dotfiles runtimes check
    else
      expect_clean
    fi
  }
  # A descendant of main that differs from it only in the given file.
  publish() {
    local index
    index="$(mktemp -u)"
    GIT_INDEX_FILE="$index" git read-tree "$shipped"
    if [ -n "${3:-}" ]; then
      GIT_INDEX_FILE="$index" git update-index --cacheinfo "100644,$(git hash-object -w "$3"),$2"
    fi
    git -c user.name=sandbox -c user.email=sandbox@localhost commit-tree -m "$1" -p origin/main \
      "$(GIT_INDEX_FILE="$index" git write-tree)"
    rm "$index"
  }
  promote() { git push -q origin "$1:refs/heads/main" "$1:refs/heads/verified"; }

  ./dotfiles prepare
  printf 'local login settings\n' > ~/.zprofile
  ./dotfiles apply "$@"
  export PATH="$HOME/.local/share/mise/shims:$PATH"
  printf '\n# >>> mine (managed) >>>\nexport MINE=1\n# <<< mine (managed) <<<\n' >> ~/.zshrc
  promote "$shipped"
  converged "$shipped"
  if [ "$(uname)" = Darwin ]; then
    grep -Fq '/Library/Application Support/dotfiles/dotfiles.app/Contents/MacOS/dotfiles' "$HOME/parent"
    codesign --verify --strict "$HOME/Library/Application Support/dotfiles/dotfiles.app"
    check_workstation_apps
  fi
  snapshot > ~/before

  # A bad commit must fail the run, and the next scheduled run must repair it.
  sed '1s/{/{"unsupported": {},/' agents/layers.json > "$HOME/layers.json"
  broken="$(publish 'unknown catalog key' agents/layers.json "$HOME/layers.json")"
  promote "$broken"
  if slot; then
    echo 'An unknown catalog key passed the update' >&2
    exit 1
  fi
  grep -Fq 'agents/layers.json: unsupported layers' "$HOME/update.log"
  grep -qF '"exitCode":1,' "$receipt"
  repaired="$(publish repair)"
  promote "$repaired"
  converged "$repaired"
  snapshot > ~/after
  diff -u ~/before ~/after
  printf 'SANDBOX PASSED: update %s to %s\n' "$*" "$shipped"
}

publish_upgrade() {
  revision="$(git -C "$HOME/release" rev-parse HEAD)"
  git merge-base --is-ancestor "$next" "$revision"
  # An updater following the default branch would consume this extra commit.
  git -C "$HOME/release" -c user.name=sandbox -c user.email=sandbox@localhost commit --allow-empty -qm unapproved
  git -C "$HOME/release" push -q origin "$revision:refs/heads/verified" HEAD:refs/heads/main
  git worktree remove "$HOME/release"
  test "$(git rev-parse origin/verified)" = "$revision"
  test "$(git rev-parse origin/main^)" = "$revision"
  check_upgrade "$baseline"
}

if [ -n "${SANDBOX_UPDATE:-}" ]; then
  update_machine "$@"
  exit
fi
if [ -n "${SANDBOX_CANDIDATE:-}" ]; then
  for tool in node pnpm; do
    if command -v "$tool"; then exit 1; fi
  done
  if [ "$(uname)" != Darwin ] && command -v cargo; then exit 1; fi
  test ! -e node_modules
  if [ -n "$next" ]; then
    apply_previous
    cp "$HOME/.config/topgrade.toml" "$HOME/previous.toml"
    # Adopt the candidate as a pin change would. Redirect both downloads
    # without selecting the launcher's file:// shortcut.
    printf 'v0.0.1\n' > "$HOME/release/bootstrap/native/release"
    sed -e "s|[$]base/|file://\$HOME/|g" -e "s|'=https'|'=file'|" \
      "$HOME/release/bootstrap/native/launch.sh" > "$HOME/local-launch.sh"
    cat "$HOME/local-launch.sh" > "$HOME/release/bootstrap/native/launch.sh"
    git -C "$HOME/release" add bootstrap/native/launch.sh bootstrap/native/release
    git -C "$HOME/release" -c user.name=sandbox -c user.email=sandbox@localhost commit -qm candidate
    publish_upgrade
    mv "$archive" "$archive.offline"
    if ./dotfiles converge > ~/upgrade.log 2>&1; then exit 1; fi
    # An updater that keeps a working launcher returns to the baseline.
    # Releases up to v17.9.0 stay at the new revision.
    stopped="$(git rev-parse HEAD)"
    case "$stopped" in "$baseline" | "$revision") ;; *) exit 1 ;; esac
    check_upgrade "$stopped"
    grep -qF "dotfiles-$platform.tar.gz" ~/upgrade.log
    cached_pin="$HOME/.cache/dotfiles/releases/v0.0.1/$platform.pin"
    cmp "$HOME/$platform.pin" "$cached_pin"
    mv "$HOME/v0.0.1/$platform.pin" "$HOME/pin.offline"
    test ! -e .git/dotfiles-converge.lock
    test ! -e node_modules
    check_backup
    cmp "$HOME/previous.toml" "$HOME/.config/topgrade.toml"
    glab_config="$HOME/.config/glab-cli/config.yml"
    if [ -f "$glab_config" ]; then cp "$glab_config" "$HOME/glab.before"; fi
    receipt="$HOME/.local/state/dotfiles/updates/software-update.json"
    # Run the scheduled native entry point with a private task list, never Topgrade.
    ln -s "$HOME/dotfiles/dotfiles" "$HOME/update"
    scheduled() (
      cd "$HOME"
      ./update software-update -- "$@"
    )
    cat > "$HOME/fixture-tasks" <<'TASKS'
#!/bin/sh
set -eu
"$HOME/update" converge
"$HOME/update" transcripts --history --scheduled
echo 'Fixture completed: Codex history'
"$HOME/update" transcripts --scheduled
echo 'Fixture completed: Transcript archive'
"$HOME/update" hygiene --apply --scheduled
echo 'Fixture completed: Host hygiene'
TASKS
    chmod 755 "$HOME/fixture-tasks"
    slot() { scheduled "$HOME/fixture-tasks"; }
    if slot > ~/retry.log 2>&1; then exit 1; fi
    check_upgrade "$stopped"
    grep -qF "dotfiles-$platform.tar.gz" ~/retry.log
    if [ "$stopped" = "$baseline" ]; then
      grep -qF '"exitCode":1,' "$receipt"
    else
      test ! -e "$receipt"
    fi
    check_backup
    cmp "$HOME/previous.toml" "$HOME/.config/topgrade.toml"
    test ! -e .git/dotfiles-converge.lock
    mv "$archive.offline" "$archive"
    status=0
    scheduled sh -c 'exit 23' || status=$?
    test "$status" -eq 23
    grep -qF '"exitCode":23,' "$receipt"
    scheduled "$HOME/update" converge 2>&1 | tee ~/first-slot.log
    check_upgrade "$revision"
    test ! -e "bootstrap/native/$platform.pin"
    grep -F "Dotfiles converged at $revision" ~/first-slot.log
    ./dotfiles files verify
    check_backup
    grep -qF '"exitCode":0,' "$receipt"
    test -n "$(find "$receipt" -type f -perm 0600)"
    if [ "$(uname)" = Darwin ]; then ./dotfiles files check; else ./dotfiles check; fi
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
        grep -Fx "Fixture completed: $task" ~/cached-slot.log
      done
      test ! -e "$state/transcripts"
      grep -F '"apply": true' "$logs"/hygiene-*.log
      ./update hygiene --apply --scheduled | grep -F 'next run is not due'
      if [ "$(uname)" = Darwin ]; then ./dotfiles/dotfiles files check; else ./dotfiles/dotfiles check; fi
    )
    check_upgrade "$revision"
    awk '/"exitCode":0,/ { successes++ } END { exit successes != 2 }' \
      "$logs"/software-update-history-*.log
    snapshot > ~/after
    diff -u ~/before ~/after
    check_backup
    cmp "$HOME/$platform.pin" "$cached_pin"
    # A cached executable alone cannot authorize this checkout offline.
    mv "$cached_pin" "$HOME/cached.pin"
    if ./dotfiles prepare > ~/missing-pin.log 2>&1; then exit 1; fi
    grep -F "$platform.pin" ~/missing-pin.log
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
  local_release "$PWD"
  candidate() {
    if [ "$(uname)" = Darwin ]; then
      ./dotfiles "$@"
      return
    fi
    local status=0 trace
    trace="$(mktemp -d)"
    # Stop only for process launches. strace falls back to normal tracing if filtering is unavailable.
    strace --seccomp-bpf -ff -qq -s 1 -e trace=execve,execveat -o "$trace/exec" ./dotfiles "$@" || status=$?
    awk -F'"' -v action="$1" -v root="$HOME/.local/share/mise/" '
      /execve(at)?\(.* = 0$/ {
        path = $2
        if (path ~ /\/(node|pnpm|cargo)$/) {
          if (!seen[path]++) print action ": " path
          if (action == "prepare" || action == "diff" || index(path, root) != 1) bad=1
        }
        if (index(path, root "installs/") == 1 && path ~ /\/dotfiles$/) cli=1
        if (path ~ /\/mise$/) mise=1
      }
      END { exit (bad || !mise || (action == "prepare" ? cli : !cli)) }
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
    check_workstation_apps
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
    expect fail 'chezmoi verification failed' candidate files verify
    expect pass "warning: $HOME/.gitconfig differs; the next apply overwrites it" candidate check
    : > ~/.gitconfig
    expect fail "empty $HOME/.gitconfig; remove it, then run ./dotfiles apply" candidate check
    rm ~/.gitconfig
    expect fail 'chezmoi verification failed' candidate files verify
    expect fail "missing $HOME/.gitconfig; run ./dotfiles apply" candidate check
  fi
  test ! -e node_modules
  printf 'SANDBOX PASSED: candidate %s\n' "$*"
  exit
fi
if [ -n "$next" ]; then
  apply_previous
  local_release "$HOME/release"
  git -C "$HOME/release" add -f bootstrap/native/launch.sh "bootstrap/native/$platform.pin"
  git -C "$HOME/release" -c user.name=sandbox -c user.email=sandbox@localhost commit -qm 'Use local release archive'
  publish_upgrade
  ./dotfiles converge
  check_upgrade "$revision"
  cmp "$HOME/$platform.pin" "bootstrap/native/$platform.pin"
  check_backup
  test ! -e node_modules
  export PATH="$HOME/.local/share/mise/shims:$PATH"
  activated "$PWD"
  ./dotfiles prepare
  grep -qx 'export MINE=1' ~/.zshrc
  expect_clean
  printf 'SANDBOX PASSED: upgrade %s\n' "$*"
  exit
fi

activated "$PWD"
if [ -n "${SANDBOX_RELEASE:-}" ]; then local_release "$PWD"; fi
test ! -e node_modules
./dotfiles prepare
test ! -e node_modules
mise trust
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
if [ -f ~/.config/opencode/opencode.jsonc ]; then
  test -f ~/.local/share/agent-plugins/altaywtf-ffss/plugin.json
  grep -Fq '/.local/share/agent-plugins/altaywtf-ffss/skills' ~/.config/opencode/opencode.jsonc
fi
if [ "$1" = workstation ]; then
  grep -q '"browse"' ~/.config/opencode/opencode.jsonc
  check_workstation_apps
  font_home="$(mktemp -d)"
  fonts="$font_home/Library/Fonts"
  mkdir -p "$fonts"
  echo keep > "$fonts/existing.ttf"
  openmono() {
    env MISE_DATA_DIR="$HOME/.local/share/mise" XDG_CACHE_HOME="$HOME/.cache" HOME="$font_home" \
      ./dotfiles darwin "$1" openmono
  }
  openmono apply
  openmono check
  test "$(find "$fonts" -name 'OpenMonoNerd-*.ttf' | wc -l)" -eq 4
  mv "$fonts/OpenMonoNerd-Regular.ttf" "$font_home/regular.ttf"
  ln -s "$font_home/regular.ttf" "$fonts/OpenMonoNerd-Regular.ttf"
  openmono check
  https_proxy=http://127.0.0.1:1 openmono apply
  test -L "$fonts/OpenMonoNerd-Regular.ttf"
  grep -qx keep "$fonts/existing.ttf"
  echo edited > "$fonts/OpenMonoNerd-Bold.ttf"
  if openmono check || openmono apply; then exit 1; fi
  grep -qx edited "$fonts/OpenMonoNerd-Bold.ttf"
  rm "$fonts/OpenMonoNerd-Bold.ttf"
  if openmono check; then exit 1; fi
  ln -s missing "$fonts/OpenMonoNerd-Bold.ttf"
  if openmono check 2>"$font_home/error"; then exit 1; fi
  grep -q 'move it aside and repeat the original' "$font_home/error"
  test -L "$fonts/OpenMonoNerd-Bold.ttf"
  rm "$fonts/OpenMonoNerd-Bold.ttf"
  openmono apply
  openmono check
fi

snapshot > ~/before
./dotfiles apply
snapshot > ~/after
diff ~/before ~/after

if [ "$(uname)" != Darwin ]; then
  printf '\n# mine\n' >> ~/.gitconfig
  expect pass "warning: $HOME/.gitconfig differs; the next apply overwrites it"
  : > ~/.gitconfig
  expect fail "empty $HOME/.gitconfig; remove it, then run ./dotfiles apply"
  printf '\nmine\n' >> ~/.codex/AGENTS.md
  ./dotfiles apply
  expect pass "warning: $HOME/.codex/AGENTS.md differs; review it, then run mise run agents:sync"
  for path in ~/.codex/AGENTS.md ~/.claude/rules/*; do
    mv "$path" ~/kept
    expect fail "missing $path; run mise run agents:sync"
    mv ~/kept "$path"
  done
  manifest="$HOME/.claude/plugins/marketplaces/altaywtf-ffss/.claude-plugin/marketplace.json"
  mv "$manifest" ~/kept
  expect fail "missing $manifest or plugin ffss@altaywtf-ffss; run mise run agents:sync"
  mv ~/kept "$manifest"
  rm ~/.codex/AGENTS.md
  ./dotfiles apply
  expect_clean
fi
printf 'SANDBOX PASSED: %s\n' "$*"
