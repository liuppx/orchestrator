#!/usr/bin/env bash
set -euo pipefail
umask 077
cd "$(dirname "${BASH_SOURCE[0]}")/../backend"
binary="$PWD/bin/orchestrator"
[[ -x "$binary" ]] || binary="$PWD/target/release/orchestrator"
[[ -x "$binary" ]] || { echo "Build backend with cargo build --release --locked --bins" >&2; exit 1; }

# Resolve only non-secret paths with the same dotenv parser as the service.
settings="$("$binary" service-paths)"
runtime="$(printf '%s\n' "$settings" | sed -n '1p')"
bind="$(printf '%s\n' "$settings" | sed -n '2p')"
[[ -n "$runtime" && -n "$bind" ]] || exit 1
mkdir -p "$runtime/logs"
pidfile="$runtime/control-plane.pid"
log="$runtime/logs/control-plane.out.log"

running() {
  [[ "$1" =~ ^[1-9][0-9]*$ ]] && kill -0 "$1" 2>/dev/null
}
owned() {
  [[ "$(ps -p "$1" -o command= 2>/dev/null)" == "$binary serve" ]]
}
start_service() {
  local pid
  if [[ -f "$pidfile" ]] && running "$(cat "$pidfile")"; then
    pid="$(cat "$pidfile")"
    owned "$pid" || { echo "PID belongs to another process" >&2; return 1; }
    echo "Already running pid=$pid"
    return 0
  fi
  nohup "$binary" serve </dev/null >>"$log" 2>&1 &
  pid=$!
  sleep 1
  if ! running "$pid" || ! owned "$pid"; then
    echo "Start failed, see $log" >&2
    return 1
  fi
  printf '%s\n' "$pid" > "$pidfile.$$"
  mv "$pidfile.$$" "$pidfile"
  echo "Started pid=$pid bind=$bind log=$log"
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
  *) echo "Usage: $0 [start|stop|restart]" >&2; exit 2 ;;
esac
