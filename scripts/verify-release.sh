#!/usr/bin/env bash
# Run on an isolated build/test host with no existing Machine Hub.
set -euo pipefail
set +x
umask 077
[[ $# == 2 ]] || { echo "Usage: $0 OLD_OUTPUT_DIRECTORY NEW_OUTPUT_DIRECTORY" >&2; exit 2; }
if [[ -z "${ORCHESTRATOR_ISOLATED_TEST:-}" ]]; then
  exec env -i LC_ALL=C PATH="$PATH" ORCHESTRATOR_ISOLATED_TEST=1 bash "$0" "$@"
fi
old="$(cd -P "$1" && pwd)"
new="$(cd -P "$2" && pwd)"
release="$(cd -P "$(dirname "$0")/../target/release" && pwd)/orchestrator-release"
[[ -x "$release" ]]
work="$(mktemp -d /tmp/orchestrator-check.XXXXXXXX)"
export HOME="$work"
backend="$work/orchestrator"
hub="$work/orchestrator-hub"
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
cleanup() {
  local dir
  for dir in "$hub" "$backend"; do
    if [[ -f "$(service_config_root "$dir")/.env" ]]; then bash "$dir/scripts/starter.sh" stop || return 1; fi
  done
  if [[ -f "$work/db/postmaster.pid" ]]; then pg_ctl -D "$work/db" -m fast -w stop || return 1; fi
  rm -rf "$work"
}
trap cleanup EXIT
sha() { openssl dgst -sha256 "$1" | awk '{print $NF}'; }
version() {
  jq -er --arg module "$2" '
    . as $manifest
    | $manifest.artifacts[]
    | select(.service_target.module == $module)
    | "v" + .version + "-" + ($manifest.source_commit[0:7])
  ' "$1/release-manifest.json"
}
package_root() {
  local module=$1 version=$2
  if [[ "$module" == orchestrator-hub ]]; then
    printf '%s-%s\n' "$module" "$version"
  else
    printf '%s-service-%s\n' "$module" "$version"
  fi
}
manifest_package_root() {
  jq -er --arg module "$2" '.artifacts[] | select(.service_target.module == $module) | .package_root' "$1/release-manifest.json"
}
install_package() {
  local module=$1 v manifest
  v="$(version "$old" "$module")"
  manifest="$old/release-manifest.json"
  "$release" --unpack --root "$work" --module "$module" --version "$v" \
    --manifest "$manifest" --manifest-sha256 "$(sha "$manifest")"
  package_dir="$work/$(manifest_package_root "$manifest" "$module")"
  [[ -f "$package_dir/.env.template" && -d "$package_dir/bin" && ! -e "$package_dir/backend" ]]
  if [[ "$module" == orchestrator-hub ]]; then
    [[ -f "$package_dir/operations.toml.template" && -x "$package_dir/bin/orchestrator-machine-hub" ]]
  else
    [[ -x "$package_dir/bin/orchestrator" ]]
  fi
  ln -s "$(package_root "$module" "$v")" "$work/$module"
}
upgrade_package() {
  local module=$1 previous next manifest previous_dir
  previous="$(version "$old" "$module")"
  next="$(version "$new" "$module")"
  previous_dir="$work/$(manifest_package_root "$old" "$module")"
  manifest="$new/release-manifest.json"
  local args=(--root "$work" --module "$module" --from "$previous" --version "$next" --manifest "$manifest")
  if "$release" "${args[@]}" --manifest-sha256 "$(printf '%064d' 0)" 2>/dev/null; then exit 1; fi
  bash "$work/$module/scripts/starter.sh" status
  "$release" "${args[@]}" --manifest-sha256 "$(sha "$manifest")"
  [[ "$(readlink "$work/$module")" == "$(package_root "$module" "$next")" ]]
  cmp "$(service_config_root "$work/$module")/.env" "$(service_config_root "$previous_dir")/.env"
  bash "$work/$module/scripts/test.sh" --suite smoke
}

initdb -D "$work/db" -A trust -U postgres --no-locale -E UTF8 >/dev/null
pg_ctl -D "$work/db" -l "$work/db.log" -o "-k $work -p 57748 -c listen_addresses=''" -w start || { cat "$work/db.log" >&2; exit 1; }
dsn="postgresql://postgres@localhost:57748/postgres?host=$work"
install_package orchestrator
install_package orchestrator-hub
[[ ! -e "$backend/bin/orchestrator-machine-hub" && ! -e "$hub/bin/orchestrator" ]]
port="$(node -e "const s = require('net').createServer(); s.listen(0, '127.0.0.1', () => {console.log(s.address().port); s.close()})")"
url="http://127.0.0.1:$port"
admin="$(openssl rand -hex 32)"
cat > "$backend/.env" <<CONFIG
HUB_BIND_ADDR=127.0.0.1:$port
HUB_DATABASE_URL=$dsn
HUB_SESSION_SECRET=$(openssl rand -hex 32)
HUB_ADMIN_TOKEN=$admin
HUB_RUNTIME_DIR=$work/control
HUB_INSTANCES_ROOT=$work/instances
CONFIG
(cd "$backend" && bash scripts/starter.sh start && bash scripts/test.sh --suite smoke)
printf 'Authorization: Bearer %s\n' "$admin" | curl --disable -fsS --max-time 5 -H @- \
  -H 'Content-Type: application/json' -d '{"expires_in_seconds":3600}' \
  "$url/api/v1/internal/hubs/smoke/credentials" | jq -er .token > "$work/credential"
cat > "$hub/.env" <<CONFIG
HUB_ID=smoke
HUB_BACKEND_URL=$url
HUB_CREDENTIAL_FILE=$work/credential
HUB_RUNTIME_DIR=$work/edge
HUB_INSTANCES_ROOT=$work/edge/instances
CONFIG
bash "$hub/scripts/starter.sh" start
bash "$hub/scripts/test.sh" --suite smoke
state="$work/edge/hub-client/smoke"
revision() { psql "$dsn" -XAtc "SELECT inventory_revision FROM machine_hubs WHERE id='smoke'"; }
first="$(revision)"
credential="$(sha "$work/credential")"
inode() { ls -i "$state/state.sqlite3" | awk '{print $1}'; }
journal="$(inode)"
upgrade_package orchestrator
upgrade_package orchestrator-hub
[[ "$(sha "$work/credential")" == "$credential" && "$(inode)" == "$journal" ]]
[[ "$(revision)" -gt "$first" ]]
[[ "$(psql "$dsn" -XAtc "SELECT metadata_json->>'hub_version' FROM machine_hubs WHERE id='smoke'")" == "$(version "$new" orchestrator-hub)" ]]
[[ "$(curl --disable -fsS --max-time 5 "$url/api/v1/public/version" | jq -er .version)" == "$(version "$new" orchestrator)" ]]
# Exercise the actual package entry points from outside the release directory.
for dir in "$backend" "$hub"; do
  bash "$dir/scripts/starter.sh" start
  bash "$dir/scripts/starter.sh" restart
  bash "$dir/scripts/health-check.sh" --level all --format json |
    jq -e '.type=="health_check" and .status=="pass" and .summary.passed>0' >/dev/null
  bash "$dir/scripts/test.sh" --suite smoke --format json |
    jq -e '.type=="automated_test" and .status=="pass" and .summary.failed==0 and .summary.passed>0' >/dev/null
  bash "$dir/scripts/test.sh" --suite smoke --format junit > "$work/report.xml"
  grep -q 'failures="0"' "$work/report.xml"
done
expect_failure() {
  local expected="$1" code=0
  shift
  "$@" >"$work/probe.json" 2>/dev/null || code=$?
  [[ "$code" == "$expected" ]]
  if [[ "$expected" == 1 ]]; then jq -e '.status=="fail" and .summary.failed>0' "$work/probe.json" >/dev/null; fi
}
expect_failure 2 bash "$hub/scripts/health-check.sh" --level unknown
expect_failure 2 bash "$backend/scripts/test.sh" --suite smoke --case UNKNOWN
bash "$hub/scripts/starter.sh" stop
expect_failure 1 bash "$hub/scripts/health-check.sh" --level liveness --format json
pg_ctl -D "$work/db" -m fast -w stop
bash "$backend/scripts/health-check.sh" --level liveness
expect_failure 1 bash "$backend/scripts/health-check.sh" --level dependency --format json
bash "$backend/scripts/starter.sh" stop
expect_failure 1 bash "$backend/scripts/health-check.sh" --level liveness --format json
echo "Backend and Hub upgrades, lifecycle and dependency checks passed"
