#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/package-common.sh"
source "$SCRIPT_DIR/package-service.sh"
package_common_init orchestrator "$@"
cd "$PACKAGE_ROOT_DIR"
export COPYFILE_DISABLE=1
for command_name in npm cargo; do command -v "$command_name" >/dev/null 2>&1 || package_fail "$command_name is required"; done
[[ -f "$PACKAGE_ROOT_DIR/backend/Cargo.lock" ]] || package_fail 'backend/Cargo.lock is required'
(cd "$PACKAGE_ROOT_DIR/web" && npm install --no-audit --no-fund && npm run build)
[[ -f web/dist/index.html ]] || package_fail 'web build output is missing'
package_make_root orchestrator-service
export ORCHESTRATOR_BACKEND_VERSION="v$PACKAGE_UNIT_VERSION-$PACKAGE_SHORT_COMMIT"
package_make_root orchestrator-hub-service
export ORCHESTRATOR_HUB_VERSION="v$PACKAGE_UNIT_VERSION-$PACKAGE_SHORT_COMMIT"
(cd backend && cargo build --locked --release --bins --target-dir target)
package_service hub "$PACKAGE_DIR" "$PACKAGE_COMMIT" backend/target/release
package_finish_artifact service orchestrator-hub

package_make_root orchestrator-service
package_service backend "$PACKAGE_DIR" "$PACKAGE_COMMIT" backend/target/release
package_finish_artifact service orchestrator

package_make_root orchestrator-web
PACKAGE_HEALTH_PATH=/index.html
cp -R "$PACKAGE_ROOT_DIR/web/dist/." "$PACKAGE_DIR/"
package_finish_artifact static
package_finish
