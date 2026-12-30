#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/package-common.sh"
source "$SCRIPT_DIR/package-service.sh"
package_common_init orchestrator "$@"
cd "$PACKAGE_ROOT_DIR"
export COPYFILE_DISABLE=1
for command_name in node npm cargo rustc; do command -v "$command_name" >/dev/null 2>&1 || package_fail "$command_name is required"; done
[[ -f "$PACKAGE_ROOT_DIR/Cargo.lock" ]] || package_fail 'Cargo.lock is required'
node -e 'const [major,minor] = process.versions.node.split(".").map(Number); process.exit(major>22 || (major===22 && minor>=12) ? 0 : 1)' || package_fail 'Node.js 22.12+ is required'
# Build only tracked Web assets. Local Vite dotenv files and ignored public
# resources must never be copied into a release.
git archive "$PACKAGE_COMMIT" web | tar -xf - -C "$PACKAGE_STAGE"
(cd "$PACKAGE_STAGE/web" && npm install --prefer-offline --no-audit --no-fund && npm run build)
[[ -s "$PACKAGE_STAGE/web/dist/index.html" ]] || package_fail 'web build output is missing'
package_make_root orchestrator-service
export ORCHESTRATOR_BACKEND_VERSION="v$PACKAGE_UNIT_VERSION-$PACKAGE_SHORT_COMMIT"
package_make_root orchestrator-hub-service
export ORCHESTRATOR_HUB_VERSION="v$PACKAGE_UNIT_VERSION-$PACKAGE_SHORT_COMMIT"
cargo build --workspace --locked --release --bins --target-dir target
package_service hub "$PACKAGE_DIR" "$PACKAGE_COMMIT" target/release
package_finish_artifact service orchestrator-hub

package_make_root orchestrator-service
package_service backend "$PACKAGE_DIR" "$PACKAGE_COMMIT" target/release
package_finish_artifact service orchestrator

package_make_root orchestrator-web
PACKAGE_HEALTH_PATH=/index.html
cp -R "$PACKAGE_STAGE/web/dist/." "$PACKAGE_DIR/"
package_finish_artifact static
package_finish
