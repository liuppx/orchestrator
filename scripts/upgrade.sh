#!/usr/bin/env bash
# Invoked from the target package by Deployer or orchestrator-release.
set -euo pipefail
umask 077
[[ $# == 3 ]] || { echo "Usage: $0 prepare|copy-config|post-copy|finalize CURRENT TARGET" >&2; exit 2; }
source "$(dirname "${BASH_SOURCE[0]}")/service.sh"
old="$(cd -P "$2" && pwd -P)"
target="$(cd -P "$3" && pwd -P)"
[[ "$root" == "$target" && "$old" != "$target" && -x "$binary" ]]
[[ -x "$old/backend/bin/${binary##*/}" && -f "$old/backend/.env" && ! -L "$old/backend/.env" ]]
config="$target/backend/.env"
case "$1" in
  prepare)
    [[ ! -e "$config" && ! -L "$config" ]] || { echo "Target already configured" >&2; exit 1; }
    # Parse the current config with the incoming binary before downtime.
    (cd "$old/backend" && release_check)
    ;;
  copy-config)
    draft="$(mktemp "$target/backend/.env.XXXXXXXX")"
    trap 'unlink "$draft"' EXIT
    cat "$old/backend/.env" > "$draft"
    ln "$draft" "$config"
    ;;
  post-copy)
    cd "$target/backend"
    release_check
    if ! $hub; then "$binary" migrate; fi
    ;;
  finalize)
    cmp -s "$old/backend/.env" "$config"
    ;;
  *) echo "Unknown upgrade phase" >&2; exit 2 ;;
esac
