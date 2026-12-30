# Export tracked files only. A clean checkout may still contain credentials,
# SQLite journals, schedules and local workspaces.
package_service() {
  local role=$1 root=$2 commit=$3 binaries=$4 name
  local files=(backend/.env.template scripts/starter.sh scripts/health-check.sh
    scripts/test.sh scripts/upgrade.sh scripts/service.sh)
  local bins=(orchestrator-release)
  case "$role" in
    backend)
      files+=(agents scripts/setup)
      bins+=(orchestrator orchestrator-runtime-worker orchestrator-outbox-worker
        orchestrator-init-db orchestrator-import-runtime-json)
      ;;
    hub)
      files+=(scripts/run_machine_hub.sh scripts/install_machine_hub.sh
        deploy/systemd/orchestrator-machine-hub.service deploy/systemd/system/orchestrator-machine-hub.service
        deploy/launchd/com.yeying.orchestrator.machine-hub.plist)
      bins+=(orchestrator-machine-hub)
      ;;
    *) return 2 ;;
  esac
  mkdir -p "$root/backend/bin"
  git archive "$commit" "${files[@]}" | tar -xf - -C "$root"
  # The installed package layout remains stable across source reorganizations.
  if [[ "$role" == hub ]]; then
    git show "$commit:hub/operations.toml.template" > "$root/backend/operations.toml.template"
  fi
  for name in "${bins[@]}"; do install -m 0755 "$binaries/$name" "$root/backend/bin/$name"; done
  find "$root/scripts" -type f -name '*.sh' -exec chmod 0755 {} +
  if [[ -n "$(find "$root" \( -name runtime -o -name .env -o -name '*.sqlite3*' -o -name .venv \) -print -quit)" ]]; then
    echo "Local configuration or state in service package" >&2
    return 1
  fi
}
