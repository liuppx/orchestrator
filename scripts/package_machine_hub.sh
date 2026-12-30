#!/usr/bin/env bash
# Optional Hub-only build. Use the same manifest and lifecycle as package.sh.
set -euo pipefail
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$script_dir/package-common.sh"
source "$script_dir/package-service.sh"
if [[ $# == 1 && "$1" != -* ]]; then
  # Preserve the local one-directory invocation. Releases supply all four arguments.
  version="$(cargo metadata --no-deps --format-version 1 --locked --manifest-path "$PACKAGE_ROOT_DIR/Cargo.toml" |
    jq -er '.packages[] | select(.name == "orchestrator-machine-hub") | .version')"
  set -- --ref HEAD --source-commit HEAD --version "$version" --output-dir "$1"
fi
package_common_init orchestrator "$@"
cd "$PACKAGE_ROOT_DIR"
export COPYFILE_DISABLE=1
package_make_root orchestrator-hub-service
export ORCHESTRATOR_HUB_VERSION="v$PACKAGE_UNIT_VERSION-$PACKAGE_SHORT_COMMIT"
cargo build --locked --release --bins -p orchestrator-machine-hub -p orchestrator-release --target-dir target
package_service hub "$PACKAGE_DIR" "$PACKAGE_COMMIT" target/release
package_finish_artifact service orchestrator-hub
package_finish
