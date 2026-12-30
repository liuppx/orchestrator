#!/usr/bin/env bash
set -euo pipefail
umask 077
cd "$(dirname "${BASH_SOURCE[0]}")/../backend"
binary="$PWD/bin/orchestrator-machine-hub"
[[ -x "$binary" ]] || binary="$PWD/../target/release/orchestrator-machine-hub"
[[ -x "$binary" ]] || { echo "Build the Hub from the repository root with cargo build --release --locked -p orchestrator-machine-hub" >&2; exit 1; }
exec "$binary" "$@"
