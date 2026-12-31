#!/usr/bin/env bash
# Invoked from the target package by Deployer or orchestrator-release.
set -euo pipefail
umask 077
[[ $# == 3 ]] || { echo "Usage: $0 prepare|copy-config|post-copy|finalize CURRENT TARGET" >&2; exit 2; }
source "$(dirname "${BASH_SOURCE[0]}")/service.sh"
old="$(cd -P "$2" && pwd -P)"
target="$(cd -P "$3" && pwd -P)"
[[ "$root" == "$target" && "$old" != "$target" && -x "$binary" ]]
old_service_root="$(service_config_root "$old")"
target_service_root="$(service_config_root "$target")"
old_config="$old_service_root/.env"
config="$target_service_root/.env"
[[ -x "$old_service_root/bin/${binary##*/}" && -f "$old_config" && ! -L "$old_config" ]]
case "$1" in
  prepare)
    [[ ! -e "$config" && ! -L "$config" ]] || { echo "Target already configured" >&2; exit 1; }
    # Parse the current config with the incoming binary before downtime.
    (cd "$old_service_root" && release_check)
    ;;
  copy-config)
    draft="$(mktemp "$target_service_root/.env.XXXXXXXX")"
    trap 'unlink "$draft"' EXIT
    cat "$old_config" > "$draft"
    ln "$draft" "$config"
    ;;
  post-copy)
    cd "$target_service_root"
    release_check
    ;;
  finalize)
    cmp -s "$old_config" "$config"
    ;;
  *) echo "Unknown upgrade phase" >&2; exit 2 ;;
esac
