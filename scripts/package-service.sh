# Export tracked files only. A clean checkout may still contain credentials,
# SQLite journals, schedules and local workspaces.
package_service() {
  local role=$1 root=$2 commit=$3 binaries=$4 name
  local files=(scripts/starter.sh scripts/health-check.sh
    scripts/test.sh scripts/upgrade.sh scripts/service.sh scripts/check-common.sh
    scripts/ensure-runtime-dependencies.sh)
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
  mkdir -p "$root/bin"
  git archive "$commit" "${files[@]}" | tar -xf - -C "$root"
  # The source repository keeps backend/ and hub/, while each installed service
  # is a self-contained package with its configuration and binaries at its root.
  git show "$commit:backend/.env.template" > "$root/.env.template"
  if [[ "$role" == hub ]]; then
    git show "$commit:hub/operations.toml.template" > "$root/operations.toml.template"
  fi
  printf 'v%s-%s\n' "$PACKAGE_UNIT_VERSION" "$PACKAGE_SHORT_COMMIT" > "$root/version"
  for name in "${bins[@]}"; do install -m 0755 "$binaries/$name" "$root/bin/$name"; done
  find "$root/scripts" -type f -name '*.sh' -exec chmod 0755 {} +
}
