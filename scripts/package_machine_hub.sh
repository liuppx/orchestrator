#!/usr/bin/env bash
# Build a host-native, Hub-only bundle from a clean checkout.
set -euo pipefail
if [[ $# != 1 || -z "$1" ]]; then
  echo "Usage: scripts/package_machine_hub.sh OUTPUT_DIRECTORY" >&2
  exit 2
fi
mkdir -p "$1"
output="$(cd "$1" && pwd -P)"
cd "$(dirname "${BASH_SOURCE[0]}")/.."
commit="$(git rev-parse --verify HEAD)"
if [[ -n "$(git status --porcelain -- backend scripts deploy docs/openapi docs/protocols)" ]]; then
  echo "Use a clean checkout to package Machine Hub." >&2
  exit 1
fi
target="$(rustc -vV | awk '/^host:/ {print $2}')"
[[ "$target" =~ ^[a-zA-Z0-9_.-]+$ ]]
name="orchestrator-machine-hub-$target-${commit:0:12}"
stage="$(mktemp -d "$output/.hub.XXXXXXXX")"
trap 'rm -rf "$stage"' EXIT
root="$stage/$name"
source scripts/package-service.sh
export ORCHESTRATOR_HUB_VERSION="${commit:0:12}"
cargo build --locked --release --manifest-path backend/Cargo.toml --target "$target" \
  --target-dir backend/target --bin orchestrator-machine-hub --bin orchestrator-release
package_service hub "$root" "$commit" "backend/target/$target/release"
COPYFILE_DISABLE=1 tar -czf "$stage/$name.tar.gz" -C "$stage" "$name"
# Publish atomically without overwriting a previously distributed package.
ln "$stage/$name.tar.gz" "$output/$name.tar.gz"
echo "$output/$name.tar.gz"
