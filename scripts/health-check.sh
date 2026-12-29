#!/usr/bin/env bash
set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/service.sh"
explicit_url="${HEALTH_BASE_URL:-}"
base_url="$explicit_url"
timeout="${HEALTH_TIMEOUT:-5}"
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
if $hub; then
  [[ -z "$explicit_url" ]] || { echo "Hub does not expose HTTP" >&2; exit 2; }
  service_paths
  for ((i=0; i<=${timeout%%.*}; i++)); do
    service_status || { echo "Hub process is not running for this release" >&2; exit 1; }
    if [[ "$level" == liveness ]]; then break; fi
    if [[ -f "$runtime/ready" ]] && read -r owner sync_time < "$runtime/ready" &&
       [[ "$owner" == "$pid" && "$sync_time" =~ ^[0-9]+$ ]]; then
      age=$(( $(date +%s) - sync_time ))
      if (( age >= 0 && age <= 90 )); then break; fi
    fi
    if (( i == ${timeout%%.*} )); then echo "No recent Hub synchronization for pid=$pid" >&2; exit 1; fi
    sleep 1
  done
  echo "orchestrator-hub level=$level status=pass pid=$pid"
  exit 0
fi
if [[ -z "$explicit_url" ]]; then
  service_paths
  pidfile="${HUB_CONTROL_PLANE_PID_FILE:-$pidfile}"
  service_status || { echo "Backend process is not running for this release" >&2; exit 1; }
  base_url="$(backend_url)"
fi
curl --silent --show-error --fail --max-time "$timeout" "${base_url%/}/api/v1/public/health" >/dev/null
if [[ "$level" != liveness ]]; then
  curl --silent --show-error --fail --max-time "$timeout" "${base_url%/}/api/v1/public/ready" >/dev/null
fi
printf 'orchestrator level=%s status=pass url=%s\n' "$level" "$base_url"
