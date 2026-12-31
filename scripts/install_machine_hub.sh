#!/usr/bin/env bash
# First install from a verified, unpacked Machine Hub bundle, as the service user.
set +x
set -euo pipefail
umask 077
fail() { printf '%s\n' "$*" >&2; exit 1; }
configure=false
if [[ ${1:-} == --configure-only ]]; then configure=true; shift; fi
foreground=false
if ! $configure && [[ ${1:-} == --foreground ]]; then foreground=true; shift; fi
[[ $# == 2 ]] || fail "Usage: scripts/install_machine_hub.sh [--foreground|--configure-only] BACKEND_ORIGIN HUB_ID"
[[ $EUID -ne 0 ]] || fail "Run as the dedicated Hub user, without sudo."
origin=$1
hub=$2
[[ $hub =~ ^[a-z0-9][a-z0-9.-]{0,63}$ ]] || fail "Invalid Hub ID"
[[ $origin =~ ^https?://[a-zA-Z0-9.:-]+$ || $origin =~ ^https?://\[[a-fA-F0-9:]+\](:[0-9]+)?$ ]] || fail "Invalid Backend origin"
[[ $HOME =~ ^/[a-zA-Z0-9./_-]+$ ]] || fail "Use a dedicated account with a simple absolute home directory"
cd -P "$(dirname "${BASH_SOURCE[0]}")/.."
service_root="$PWD"
if [[ ! -x "$service_root/bin/orchestrator-machine-hub" ]]; then service_root="$PWD/backend"; fi
[[ -x "$service_root/bin/orchestrator-machine-hub" && -x scripts/run_machine_hub.sh ]] || fail "Use a complete Machine Hub release bundle"
[[ ! -e "$service_root/.env" && ! -L "$service_root/.env" ]] || fail ".env exists. Refusing to replace an installation."
state="$HOME/.local/state/orchestrator"
unit=orchestrator-machine-hub.service
destination="$HOME/.config/systemd/user/$unit"
if ! $foreground && ! $configure; then
  [[ $(uname -s) == Linux && $PWD =~ ^/[a-zA-Z0-9./_-]+$ ]] || fail "Use a stable Linux install path or --foreground"
  [[ ! -e $destination && ! -L $destination ]] || fail "A user unit already exists"
  systemctl --user show-environment >/dev/null || fail "A systemd user session is required"
  [[ $(loginctl show-user "$(id -un)" -p Linger --value) == yes ]] || fail "Enable linger for the service account before installation"
  mkdir -p "$(dirname "$destination")"
fi
mkdir -p "$state"
draft=$(mktemp "$service_root/.env.XXXXXXXX")
trap 'unlink "$draft"' EXIT
printf 'HUB_ID=%s\nHUB_BACKEND_URL=%s\nHUB_RUNTIME_DIR=%s\nHUB_INSTANCES_ROOT=%s/instances\n' \
  "$hub" "$origin" "$state" "$state" > "$draft"

# No codes in command arguments, shell history, environment or the .env file.
unset code
if [[ -t 0 ]]; then
  IFS= read -r -s -p 'One-time enrollment code: ' code
  printf '\n' >&2
else
  IFS= read -r code || [[ -n $code ]]
fi
run_hub() {
  env -i PATH="$PATH" HOME="$HOME" USER="$(id -un)" "$PWD/scripts/run_machine_hub.sh" "$@"
}
printf '%s\n' "$code" | env -i PATH="$PATH" HOME="$HOME" USER="$(id -un)" HUB_ID="$hub" \
  HUB_BACKEND_URL="$origin" HUB_RUNTIME_DIR="$state" "$PWD/scripts/run_machine_hub.sh" --enroll
unset code
ln "$draft" "$service_root/.env"
unlink "$draft"
trap - EXIT
run_hub --check
if $configure; then exit 0; fi
if $foreground; then
  exec env -i PATH="$PATH" HOME="$HOME" USER="$(id -un)" "$PWD/scripts/run_machine_hub.sh"
fi
( set -C; sed "s|__REPO_ROOT__|$PWD|g" "deploy/systemd/$unit" > "$destination" )
systemctl --user daemon-reload
systemctl --user enable --now "$unit"
systemctl --user is-active "$unit"
