#!/usr/bin/env bash
set -euo pipefail

role="${1:-backend}"
case "$role" in
  backend) required=(jq ps curl) ;;
  hub) required=(jq ps) ;;
  *) echo "Usage: $0 backend|hub" >&2; exit 2 ;;
esac

missing=()
for command_name in "${required[@]}"; do
  command -v "$command_name" >/dev/null 2>&1 || missing+=("$command_name")
done
if ((${#missing[@]} == 0)); then
  echo "Runtime dependencies are ready for $role"
  exit 0
fi

install_privileged() {
  if [[ "$(id -u)" == 0 ]]; then
    "$@"
  elif command -v sudo >/dev/null 2>&1 && sudo -n true >/dev/null 2>&1; then
    sudo -n "$@"
  else
    printf 'Missing runtime tools (%s). Automatic installation needs root or passwordless sudo.\n' \
      "${missing[*]}" >&2
    return 1
  fi
}

os="$(uname -s)"
packages=()
if [[ "$os" == Darwin ]]; then
  command -v brew >/dev/null 2>&1 || {
    echo "Homebrew is required to install missing runtime tools on macOS" >&2
    exit 1
  }
  for command_name in "${missing[@]}"; do
    [[ "$command_name" == ps ]] || packages+=("$command_name")
  done
  if ((${#packages[@]})); then
    echo "Installing missing runtime tools with Homebrew: ${packages[*]}"
    HOMEBREW_NO_AUTO_UPDATE=1 brew install "${packages[@]}"
  fi
elif [[ "$os" == Linux ]]; then
  if command -v apt-get >/dev/null 2>&1; then
    for command_name in "${missing[@]}"; do
      case "$command_name" in
        jq|curl) packages+=("$command_name") ;;
        ps) packages+=(procps) ;;
      esac
    done
    echo "Installing missing runtime tools with apt: ${packages[*]}"
    install_privileged apt-get update
    install_privileged apt-get install -y --no-install-recommends "${packages[@]}"
  elif command -v dnf >/dev/null 2>&1; then
    for command_name in "${missing[@]}"; do
      case "$command_name" in
        jq|curl) packages+=("$command_name") ;;
        ps) packages+=(procps-ng) ;;
      esac
    done
    echo "Installing missing runtime tools with dnf: ${packages[*]}"
    install_privileged dnf install -y "${packages[@]}"
  elif command -v apk >/dev/null 2>&1; then
    for command_name in "${missing[@]}"; do
      case "$command_name" in
        jq|curl) packages+=("$command_name") ;;
        ps) packages+=(procps) ;;
      esac
    done
    echo "Installing missing runtime tools with apk: ${packages[*]}"
    install_privileged apk add --no-cache "${packages[@]}"
  else
    printf 'Cannot install missing runtime tools (%s): supported Linux package managers are apt-get, dnf and apk.\n' \
      "${missing[*]}" >&2
    exit 1
  fi
else
  printf 'Cannot install missing runtime tools (%s) on %s.\n' "${missing[*]}" "$os" >&2
  exit 1
fi

for command_name in "${required[@]}"; do
  command -v "$command_name" >/dev/null 2>&1 || {
    echo "Runtime dependency is still missing after installation: $command_name" >&2
    exit 1
  }
done
echo "Runtime dependencies are ready for $role"
