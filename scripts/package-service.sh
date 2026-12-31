# Linux releases must run on the Ubuntu 22.04 deployment baseline. Rust uses
# weak probes for these optional glibc 2.39 functions. Keep them unresolved
# even on newer builders so std::process takes its normal posix_spawn fallback.
package_build_bins() (
  if [[ "$(rustc -vV)" == *"host: x86_64-unknown-linux-gnu"* ]]; then
    local flags="-Clink-arg=-Wl,--wrap=pidfd_spawnp,--wrap=pidfd_getpid"
    if [[ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]]; then
      export CARGO_ENCODED_RUSTFLAGS="$CARGO_ENCODED_RUSTFLAGS"$'\x1f'"$flags"
    else
      export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }$flags"
    fi
  fi
  cargo build --locked --release --bins --target-dir target "$@"
)

package_check_glibc() {
  local file=$1 versions
  [[ "$(uname -s)" == Linux && "$(uname -m)" == x86_64 ]] || return 0
  versions=$(LC_ALL=C readelf --version-info "$file") || package_fail "cannot inspect $file with readelf"
  if ! awk '/Name: GLIBC_[0-9]/ {
      sub(/.*Name: GLIBC_/, "")
      split($1, v, ".")
      if (v[1]+0 > 2 || (v[1]+0 == 2 && v[2]+0 > 35)) exit 1
    }' <<< "$versions"; then
    package_fail "$file requires a newer glibc than 2.35. Build on an Ubuntu 22.04 compatible toolchain."
  fi
}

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
  for name in "${bins[@]}"; do
    package_check_glibc "$binaries/$name"
    install -m 0755 "$binaries/$name" "$root/bin/$name"
  done
  find "$root/scripts" -type f -name '*.sh' -exec chmod 0755 {} +
}
