#!/bin/sh
set -eu

if [ "$#" -eq 1 ]; then
  case "$1" in
    -h|--help)
      printf '%s\n' 'Usage: ./dotfiles prepare | maintain | converge | profile' \
        './dotfiles diff|check [ROLE [--personal|--managed]]' \
        './dotfiles apply [ROLE [--personal|--managed] [--switch-profile]] [--agent-source DIR]' \
        './dotfiles identity init --from FILE | plan | apply | doctor | show [--json]' \
        'prepare installs and verifies the pinned CLI; maintain converges the stored profile.'
      exit 0
      ;;
  esac
fi

entry=$(readlink -f "$0")
root=$(dirname "$entry")
case "${1:-}" in
  identity) exec sh "$root/bootstrap/native/launch.sh" "$@" ;;
  apply)
    previous=
    for arg do
      shift
      if [ "$previous" = --agent-source ]; then
        case "$arg" in
          ''|--*|/*|\~|\~/*) ;;
          *) arg="$PWD/$arg" ;;
        esac
      fi
      set -- "$@" "$arg"
      previous=$arg
    done
    ;;
esac
cd "$root"
exec sh bootstrap/native/launch.sh "$@"
