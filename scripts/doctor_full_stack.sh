#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENV_FILE="$ROOT_DIR/backend/.env"

echo "[doctor] repo=$ROOT_DIR"

for cmd in bash curl jq; do
  if command -v "$cmd" >/dev/null 2>&1; then
    echo "[ok] $cmd"
  else
    echo "[warn] missing command: $cmd"
  fi
done

binary="$ROOT_DIR/backend/bin/orchestrator"
[[ -x "$binary" ]] || binary="$ROOT_DIR/backend/target/release/orchestrator"
if [[ -x "$binary" ]]; then
  echo "[ok] Orchestrator binary ready"
elif command -v cargo >/dev/null; then
  echo "[info] $(cargo --version)"
  echo "[next] (cd backend && cargo build --release --locked --bins)"
else
  echo "[warn] Install the service package or Rust toolchain"
fi

if command -v openclaw >/dev/null 2>&1; then
  echo "[ok] openclaw $(openclaw --version 2>/dev/null || true)"
else
  echo "[warn] openclaw missing"
fi

if [[ -f "$ENV_FILE" ]]; then
  echo "[ok] env file exists: $ENV_FILE"
  if [[ -x "$binary" ]]; then
    if (cd "$ROOT_DIR/backend" && "$binary" check-router); then
      echo "[ok] router endpoint reachable"
    else
      echo "[warn] router check failed"
    fi
  fi
else
  echo "[warn] env file missing: $ENV_FILE (copy backend/.env.template to backend/.env)"
fi

echo "[next] run:       bash $ROOT_DIR/scripts/starter.sh start"
