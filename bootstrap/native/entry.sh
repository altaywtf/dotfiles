#!/bin/sh
set -eu

if [ "$#" -eq 1 ]; then
  case "$1" in
    -h|--help)
      printf '%s\n' 'Usage: ./dotfiles prepare | maintain | converge | profile' \
        './dotfiles diff [ROLE [--personal|--managed]]' \
        './dotfiles check [ROLE [--personal|--managed] | --profile PROFILE] [--desktop]' \
        './dotfiles apply [ROLE [--personal|--managed] [--switch-profile]] [--agent-source DIR]' \
        './dotfiles files apply|diff|check|verify [ROLE | --profile PROFILE]' \
        './dotfiles agents check|sync [--profile PROFILE] [--update (sync only)]' \
        './dotfiles agents doctor [--profile PROFILE] [--json]' \
        './dotfiles schedule enable|disable|run|status' \
        './dotfiles transcripts [--scheduled] [--history | --health]' \
        './dotfiles hygiene [--apply] [--scheduled] [--dry-run]' \
        './dotfiles identity init --from FILE | plan | apply | doctor | show [--json]' \
        './dotfiles identity configure-git [--profile PROFILE]' \
        './dotfiles identity sudo [--nested] -- COMMAND [ARGS...]' \
        './dotfiles audit repo|host|workstation|devbox [--json]' \
        './dotfiles darwin apply|check|cleanup packages --profile PROFILE' \
        './dotfiles darwin apply|check openmono|slopwake|browse|xcode|desktop' \
        './dotfiles darwin apply|check power [--profile PROFILE]' \
        './dotfiles darwin apply helium [--skip-running]' \
        './dotfiles darwin apply app-store [--dry-run]' \
        './dotfiles devbox-services' \
        'prepare installs and verifies the pinned CLI; maintain converges the stored profile.'
      exit 0
      ;;
  esac
fi

if ! command -v mise >/dev/null 2>&1; then
  printf 'FAILED: mise is required; see docs/bootstrap.md\n' >&2
  case "$#:${1:-}" in
    1:prepare|1:maintain) exit 127 ;;
  esac
  exit 1
fi

entry=$(readlink -f "$0")
root=$(dirname "$entry")
case "${1:-}" in
  identity|software-update) exec sh "$root/bootstrap/native/launch.sh" "$@" ;;
  audit)
    # Scanners need the checkout as cwd; explicit paths belong to the caller.
    caller=$(pwd -P)
    previous=
    for arg do
      shift
      prefix=
      case "$arg" in
        --keep-artifacts=*|--mscp-script=*|--mscp-dir=*|--config=*)
          previous=${arg%%=*}
          prefix=$previous=
          arg=${arg#*=}
          ;;
      esac
      case "$previous" in
        --keep-artifacts|--mscp-script|--mscp-dir|--config)
          case "$arg" in
            ''|-*|/*) ;;
            *) arg="$caller/$arg" ;;
          esac
          ;;
      esac
      previous=$prefix$arg
      set -- "$@" "$previous"
    done
    ;;
  apply|--personal|--managed|--switch-profile|--agent-source)
    action=
    previous=
    for arg do
      shift
      if [ "$previous" = --agent-source ]; then
        case "$arg" in
          ''|--*|/*|\~|\~/*) ;;
          *) arg="$(pwd -P)/$arg" ;;
        esac
      elif [ -z "$action" ]; then
        case "$arg" in
          apply|diff|check) action=$arg; continue ;;
          --personal|--managed|--switch-profile|--agent-source) ;;
          *) echo 'invalid operator arguments' >&2; exit 2 ;;
        esac
      fi
      set -- "$@" "$arg"
      previous=$arg
    done
    set -- "$action" "$@"
    ;;
esac
cd "$root"
exec sh bootstrap/native/launch.sh "$@"
