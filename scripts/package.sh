#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/package-common.sh"
package_common_init orchestrator "$@"
for command_name in npm cargo; do command -v "$command_name" >/dev/null 2>&1 || package_fail "$command_name is required"; done
[[ -f "$PACKAGE_ROOT_DIR/backend/Cargo.lock" ]] || package_fail 'backend/Cargo.lock is required'
(cd "$PACKAGE_ROOT_DIR/web" && npm install --no-audit --no-fund && npm run build)
(cd "$PACKAGE_ROOT_DIR/backend" && cargo build --locked --release --bins)
[[ -f "$PACKAGE_ROOT_DIR/web/dist/index.html" ]] || package_fail 'web build output is missing'
package_make_root orchestrator-service
# Export tracked sources only. A clean checkout can still contain an ignored
# backend/.env, local machine credentials, schedules or agent workspaces.
git -C "$PACKAGE_ROOT_DIR" archive "$PACKAGE_COMMIT" agents backend/.env.template backend/operations.toml.template deploy scripts | tar -xf - -C "$PACKAGE_DIR"
mkdir -p "$PACKAGE_DIR/backend/bin"
for name in orchestrator orchestrator-machine-hub orchestrator-runtime-worker orchestrator-outbox-worker orchestrator-init-db orchestrator-import-runtime-json; do
  install -m 755 "$PACKAGE_ROOT_DIR/backend/target/release/$name" "$PACKAGE_DIR/backend/bin/$name"
done
find "$PACKAGE_DIR/scripts" -type f -name '*.sh' -exec chmod 0755 {} +
if find "$PACKAGE_DIR" \( -name runtime -o -name .env -o -name .venv \) -print -quit | grep -q .; then
  package_fail 'service package contains local configuration or state'
fi
package_strip_build_files "$PACKAGE_DIR"
package_finish_artifact service orchestrator

package_make_root orchestrator-web
PACKAGE_HEALTH_PATH=/index.html
cp -R "$PACKAGE_ROOT_DIR/web/dist/." "$PACKAGE_DIR/"
package_finish_artifact static
package_finish
