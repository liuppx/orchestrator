# Sourced by the packaged lifecycle scripts. Resolve the physical release so a
# symlink switch cannot change the process identity or the working directory.
root="$(cd -P "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
service_root="$root/backend"
if [[ -x "$root/bin/orchestrator" || -x "$root/bin/orchestrator-machine-hub" ]]; then
  service_root="$root"
fi
hub=false
binary="$service_root/bin/orchestrator"
if [[ ! -x "$binary" && -x "$service_root/bin/orchestrator-machine-hub" ]]; then
  hub=true
  binary="$service_root/bin/orchestrator-machine-hub"
elif [[ ! -x "$binary" ]]; then
  binary="$root/target/release/orchestrator"
fi

service_config_root() {
  local directory="$1"
  if [[ -x "$directory/bin/orchestrator" || -x "$directory/bin/orchestrator-machine-hub" ]]; then
    printf '%s\n' "$directory"
  elif [[ -d "$directory/backend" ]]; then
    printf '%s\n' "$directory/backend"
  else
    printf '%s\n' "$directory"
  fi
}

service_paths() {
  local settings
  if $hub; then
    runtime="$(cd "$service_root" && "$binary" --service-paths)" || return 2
    pidfile="$runtime/hub.pid"
    log="$runtime/logs/hub.out.log"
    expected="$binary"
  else
    settings="$(cd "$service_root" && "$binary" service-paths)" || return 2
    runtime="$(printf '%s\n' "$settings" | sed -n '1p')"
    bind="$(printf '%s\n' "$settings" | sed -n '2p')"
    [[ -n "$bind" ]] || return 2
    pidfile="$runtime/control-plane.pid"
    log="$runtime/logs/control-plane.out.log"
    expected="$binary serve"
  fi
  [[ -n "$runtime" ]]
}

running() {
  [[ "$1" =~ ^[1-9][0-9]*$ ]] && kill -0 "$1" 2>/dev/null
}
owned() {
  [[ "$(ps -ww -p "$1" -o command= 2>/dev/null)" == "$expected" ]]
}
service_status() {
  [[ -f "$pidfile" ]] && pid="$(cat "$pidfile")" && running "$pid" && owned "$pid"
}
release_check() {
  command -v jq >/dev/null || { echo "jq is required for health and smoke checks" >&2; return 3; }
  if $hub; then "$binary" --check-release; else
    command -v curl >/dev/null || { echo "curl is required" >&2; return 3; }
    "$binary" check-release
  fi
}
backend_url() {
  case "$bind" in
    0.0.0.0:*) printf 'http://127.0.0.1:%s' "${bind##*:}" ;;
    '[::]:'*) printf 'http://[::1]:%s' "${bind##*:}" ;;
    *) printf 'http://%s' "$bind" ;;
  esac
}
