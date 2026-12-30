#!/usr/bin/env bash
set -euo pipefail
umask 077
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
bash "$root/scripts/ensure-runtime-dependencies.sh" hub
cd "$root/backend"
binary="$PWD/bin/orchestrator-machine-hub"
[[ -x "$binary" ]] || binary="$PWD/../target/release/orchestrator-machine-hub"
[[ -x "$binary" ]] || { echo "Build the Hub from the repository root with cargo build --release --locked -p orchestrator-machine-hub" >&2; exit 1; }
exec "$binary" "$@"
