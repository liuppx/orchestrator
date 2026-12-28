#!/usr/bin/env bash
set -euo pipefail

root_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
binary="$root_dir/backend/bin/orchestrator"
[[ -x "$binary" ]] || binary="$root_dir/backend/target/release/orchestrator"
if [[ -x "$binary" ]]; then
  settings="$(cd "$root_dir/backend" && "$binary" service-paths)"
  HUB_RUNTIME_DIR="$(printf '%s\n' "$settings" | sed -n '1p')"
  HUB_BIND_ADDR="$(printf '%s\n' "$settings" | sed -n '2p')"
fi
explicit_url="${HEALTH_BASE_URL:-}"

bind_addr="${HUB_BIND_ADDR:-127.0.0.1:3900}"
base_url="${HEALTH_BASE_URL:-http://${bind_addr}}"
timeout="${HEALTH_TIMEOUT:-5}"
runtime_dir="${HUB_RUNTIME_DIR:-$root_dir/runtime/control-plane}"
pid_file="${HUB_CONTROL_PLANE_PID_FILE:-$runtime_dir/control-plane.pid}"
level="readiness"

usage() {
  printf 'Usage: %s [--level liveness|readiness|all] [--base-url URL] [--timeout seconds]\n' "$(basename "$0")"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --level) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; level=$2; shift 2 ;;
    --base-url) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; base_url=$2; explicit_url=$2; shift 2 ;;
    --timeout) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; timeout=$2; shift 2 ;;
    --help|-h) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
done

[[ "$level" =~ ^(liveness|readiness|all)$ ]] || { usage >&2; exit 2; }
[[ "$timeout" =~ ^[0-9]+([.][0-9]+)?$ ]] || { printf 'Invalid timeout: %s\n' "$timeout" >&2; exit 2; }
command -v curl >/dev/null 2>&1 || { printf 'curl is required\n' >&2; exit 3; }

check_process() {
  local pid
  [[ -f "$pid_file" ]] || { printf 'Control plane pid file is missing: %s\n' "$pid_file" >&2; return 1; }
  pid="$(tr -d '[:space:]' < "$pid_file")"
  [[ "$pid" =~ ^[0-9]+$ ]] && kill -0 "$pid" 2>/dev/null || {
    printf 'Control plane process is not running\n' >&2
    return 1
  }
}

if [[ -z "$explicit_url" ]]; then
  check_process
fi
curl --silent --show-error --fail --max-time "$timeout" "${base_url%/}/api/v1/public/health" >/dev/null
if [[ "$level" != liveness ]]; then
  curl --silent --show-error --fail --max-time "$timeout" "${base_url%/}/api/v1/public/ready" >/dev/null
fi
printf 'orchestrator level=%s status=pass url=%s\n' "$level" "$base_url"
