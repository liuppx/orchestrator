#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/check-common.sh"
kind=health_check
selection=readiness
timeout="${HEALTH_TIMEOUT:-10}"
retries="${HEALTH_RETRIES:-0}"
interval="${HEALTH_INTERVAL:-2}"
format="${HEALTH_FORMAT:-text}"
while (($#)); do
  case "$1" in
    --level|--timeout|--retries|--interval|--base-url|--format)
      [[ $# -ge 2 && -n "$2" ]] || invalid "Missing value for $1"
      case "$1" in
        --level) selection=$2 ;; --timeout) timeout=$2 ;; --base-url) base_url=$2 ;;
        --retries) retries=$2 ;; --interval) interval=$2 ;; --format) format=$2 ;;
      esac
      shift 2 ;;
    --quiet) quiet=true; shift ;;
    --help|-h)
      echo 'Usage: health-check.sh [--level liveness|readiness|dependency|all] [--timeout SEC] [--retries N] [--interval SEC] [--format text|json] [--quiet] [--base-url URL]'
      exit 0 ;;
    *) invalid "Unknown health-check option" ;;
  esac
done
[[ "$selection" =~ ^(liveness|readiness|dependency|all)$ ]] || invalid "Invalid level"
[[ "$format" =~ ^(text|json)$ ]] || invalid "Invalid format"
[[ "$retries" =~ ^(0|[1-9][0-9]{0,3})$ && "$interval" =~ ^(0|[1-9][0-9]{0,4})(\.[0-9]+)?$ ]] || invalid "Invalid retries or interval"
begin_checks
if ! $hub; then require_tool curl; fi
local_process=false
if [[ -z "$base_url" ]]; then
  local_process=true
  [[ -x "$binary" ]] || { echo "Missing service executable" >&2; exit 3; }
  service_paths || invalid "Invalid service configuration"
  if ! $hub; then
    pidfile="${HUB_CONTROL_PLANE_PID_FILE:-$pidfile}"
    base_url="$(backend_url)"
  fi
fi

recent_sync() {
  local owner sync_time age end
  end=$(jq -nr --argjson timeout "$timeout" 'now + $timeout | .*1000 | floor')
  while service_status; do
    if [[ -f "$runtime/ready" ]] && read -r owner sync_time < "$runtime/ready" &&
       [[ "$owner" == "$pid" && "$sync_time" =~ ^[1-9][0-9]{0,10}$ ]]; then
      age=$(( $(date +%s) - sync_time ))
      if ((age >= 0 && age <= 90)); then return 0; fi
    fi
    (( $(millis) < end )) || return 4
    sleep 0.1
  done
  return 1
}

probe() {
  local name=$1 description=$2 start rc attempt
  shift 2
  start="$(millis)"
  for ((attempt=0; attempt<=retries; attempt++)); do
    if "$@"; then rc=0; break; else rc=$?; fi
    if ((attempt<retries)); then sleep "$interval"; fi
  done
  record_check "$name" "$description" "$rc" "$start"
}

if $local_process; then probe process "current release process" service_status; fi
if $hub; then
  if [[ "$selection" != liveness ]]; then probe synchronization "recent Backend synchronization" recent_sync; fi
else
  if [[ "$selection" != dependency ]]; then
    probe liveness "Backend HTTP service" http_probe health 200 '.ok==true and .service=="orchestrator"'
  fi
  if [[ "$selection" != liveness ]]; then
    probe readiness "Backend storage and migrations" http_probe ready 200 '.ok==true'
  fi
  if [[ "$selection" == dependency || "$selection" == all ]]; then
    probe database "PostgreSQL schema" http_probe ready 200 '.ok==true and .storage=="database" and (.schema_version|length)>0'
  fi
fi
finish_checks
