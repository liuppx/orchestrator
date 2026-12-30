#!/usr/bin/env bash
set -euo pipefail
umask 077
source "$(dirname "${BASH_SOURCE[0]}")/service.sh"
[[ $# -le 1 ]] || { echo "Expected at most one action" >&2; exit 2; }
stop_timeout="${STOP_TIMEOUT_SECONDS:-30}"
force_timeout="${FORCE_STOP_TIMEOUT_SECONDS:-5}"
for seconds in "$stop_timeout" "$force_timeout"; do
  [[ "$seconds" =~ ^(0|[1-9][0-9]{0,4})$ ]] || { echo "Invalid stop timeout" >&2; exit 2; }
done
cd "$root/backend"
service_paths

start_service() {
  local pid role=backend startup_timeout deadline
  if [[ -f "$pidfile" ]] && running "$(cat "$pidfile")"; then
    pid="$(cat "$pidfile")"
    owned "$pid" || { echo "PID belongs to another process" >&2; return 1; }
    echo "Already running pid=$pid"
    return 0
  fi
  if $hub; then role=hub; fi
  bash "$root/scripts/ensure-runtime-dependencies.sh" "$role"
  startup_timeout="${STARTUP_TIMEOUT_SECONDS:-120}"
  [[ "$startup_timeout" =~ ^([1-9][0-9]{0,3})$ && "$startup_timeout" -le 3600 ]] || {
    echo "Invalid STARTUP_TIMEOUT_SECONDS" >&2
    return 2
  }
  if [[ "$binary" == "$root/backend/bin/"* ]]; then release_check; fi
  mkdir -p "$runtime/logs"
  if $hub; then
    rm -f "$runtime/ready"
    nohup "$binary" </dev/null >>"$log" 2>&1 &
  else
    nohup "$binary" serve </dev/null >>"$log" 2>&1 &
  fi
  pid=$!
  sleep 1
  if ! running "$pid" || ! owned "$pid"; then
    echo "Start failed, see $log" >&2
    return 1
  fi
  printf '%s\n' "$pid" > "$pidfile.$$"
  mv "$pidfile.$$" "$pidfile"
  if ! $hub; then
    deadline=$((SECONDS + startup_timeout))
    while ((SECONDS <= deadline)); do
      if ! running "$pid" || ! owned "$pid"; then
        [[ "$(cat "$pidfile" 2>/dev/null || true)" != "$pid" ]] || rm -f "$pidfile"
        echo "Backend exited before readiness; inspect $log" >&2
        return 1
      fi
      if curl --disable --silent --fail --max-time 2 "$(backend_url)/api/v1/public/ready" \
        | jq -e '.ok == true' >/dev/null 2>&1; then
        echo "Started pid=$pid log=$log"
        return 0
      fi
      sleep 1
    done
    echo "Backend readiness timed out after ${startup_timeout}s; stopping pid=$pid" >&2
    stop_service || echo "Backend shutdown after readiness timeout needs attention" >&2
    return 1
  fi
  echo "Started pid=$pid log=$log"
}
wait_for_exit() {
  local pid=$1 seconds=$2 i
  for ((i=0; i<seconds; i++)); do
    running "$pid" || return 0
    sleep 1
  done
  ! running "$pid"
}
stop_service() {
  local pid
  [[ -f "$pidfile" ]] || return 0
  pid="$(cat "$pidfile")"
  if running "$pid"; then
    owned "$pid" || { echo "Refusing to stop an unrelated process" >&2; return 1; }
    kill -TERM "$pid"
    if ! wait_for_exit "$pid" "$stop_timeout"; then
      # Revalidate the executable and PID file immediately before escalation.
      [[ "$(cat "$pidfile")" == "$pid" ]] && owned "$pid" || {
        echo "Process identity changed, keeping PID file" >&2; return 1;
      }
      kill -KILL "$pid"
      wait_for_exit "$pid" "$force_timeout" || {
        echo "Forced stop unconfirmed, keeping PID file" >&2; return 1;
      }
    fi
  fi
  [[ "$(cat "$pidfile")" == "$pid" ]] || return 1
  rm -f "$pidfile"
  echo "Stopped"
}
case "${1:-start}" in
  start) start_service ;;
  stop) stop_service ;;
  restart) stop_service; start_service ;;
  status) service_status || { echo "No running process for this release" >&2; exit 1; }
    echo "Running pid=$pid" ;;
  *) echo "Usage: $0 [start|stop|restart|status]" >&2; exit 2 ;;
esac
