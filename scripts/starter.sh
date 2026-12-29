#!/usr/bin/env bash
set -euo pipefail
umask 077
source "$(dirname "${BASH_SOURCE[0]}")/service.sh"
cd "$root/backend"
service_paths

start_service() {
  local pid
  if [[ -f "$pidfile" ]] && running "$(cat "$pidfile")"; then
    pid="$(cat "$pidfile")"
    owned "$pid" || { echo "PID belongs to another process" >&2; return 1; }
    echo "Already running pid=$pid"
    return 0
  fi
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
  echo "Started pid=$pid log=$log"
}
stop_service() {
  local pid i
  [[ -f "$pidfile" ]] || return 0
  pid="$(cat "$pidfile")"
  if running "$pid"; then
    owned "$pid" || { echo "Refusing to stop an unrelated process" >&2; return 1; }
    kill -TERM "$pid"
    for ((i=0; i<15; i++)); do
      running "$pid" || break
      sleep 1
    done
    if running "$pid"; then
      echo "Graceful stop timed out, keeping PID file" >&2
      return 1
    fi
  fi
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
