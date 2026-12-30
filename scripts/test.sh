#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/check-common.sh"
kind=automated_test
selection=unit
format=text
timeout=""
fail_fast=false
cases=""
while (($#)); do
  case "$1" in
    --suite|--format|--timeout|--output|--case|--base-url)
      [[ $# -ge 2 && -n "$2" ]] || invalid "Missing value for $1"
      case "$1" in
        --suite) selection=$2 ;; --timeout) timeout=$2 ;; --base-url) base_url=$2 ;;
        --format) format=$2 ;; --output) output=$2 ;;
        --case) [[ "$2" =~ ^[A-Z0-9-]+$ ]] || invalid "Invalid case ID"; cases="$cases $2" ;;
      esac
      shift 2 ;;
    --quiet) quiet=true; shift ;;
    --fail-fast) fail_fast=true; shift ;;
    --keep-data) invalid "Persistent test data is unsupported" ;;
    -h|--help)
      echo 'Usage: test.sh [--suite unit|integration|smoke|all] [--format text|json|junit] [--case ID] [--output PATH] [--timeout SEC] [--base-url URL] [--fail-fast] [--quiet]'
      echo 'Source: UNIT-RUST, INTEGRATION-POSTGRES. Smoke: SMOKE-READY, SMOKE-VERSION, SMOKE-SESSION or SMOKE-HUB. Browser e2e runs in Tester.'
      exit 0 ;;
    *) invalid "Unknown test option" ;;
  esac
done

[[ "$format" =~ ^(text|json|junit)$ ]] || invalid "Invalid format"
case "$selection" in
  unit) available=UNIT-RUST ;;
  integration) available=INTEGRATION-POSTGRES ;;
  all) available="UNIT-RUST INTEGRATION-POSTGRES" ;;
  smoke)
    if $hub; then available=SMOKE-HUB; else available="SMOKE-READY SMOKE-VERSION SMOKE-SESSION"; fi ;;
  *) invalid "Unsupported suite. Browser e2e runs in Tester." ;;
esac
for name in $cases; do
  [[ " $available " == *" $name "* ]] || invalid "Unknown case for this suite"
done
if [[ "$selection" == smoke ]]; then
  timeout="${timeout:-${HEALTH_TIMEOUT:-30}}"
else
  timeout="${timeout:-600}"
  [[ -f "$root/Cargo.toml" ]] || invalid "Use --suite smoke in a release package"
  require_tool cargo
fi
begin_checks
deadline=$(jq -n --argjson start "$started" --argjson timeout "$timeout" '$start+($timeout*1000|floor)')
if [[ "$selection" == smoke ]] && ! $hub; then
  require_tool curl
  if [[ -z "$base_url" ]]; then
    service_paths || invalid "Invalid Backend configuration"
    base_url="$(backend_url)"
  fi
fi

# Run long tests in a dedicated process group, including any Cargo children.
bounded() {
  local child rc=0
  set -m
  "$@" >"$scratch/case.log" 2>&1 &
  child=$!
  set +m
  while kill -0 "$child" 2>/dev/null; do
    if (( $(millis) >= deadline )); then
      kill -TERM -- "-$child" 2>/dev/null || true
      sleep 0.2
      kill -KILL -- "-$child" 2>/dev/null || true
      wait "$child" 2>/dev/null || true
      return 4
    fi
    sleep 0.1
  done
  wait "$child" || rc=$?
  if ((rc != 0)); then
    if [[ "$selection" != smoke ]]; then
      tail -n 25 "$scratch/case.log" >&2
      if ! grep -q 'test result: FAILED' "$scratch/case.log"; then return 3; fi
    fi
    if ((rc == 4)); then return 4; fi
    return 1
  fi
}

run_case() {
  case "$1" in
    UNIT-RUST)
      bounded cargo test --locked --workspace --manifest-path "$root/Cargo.toml" --lib --bins --test release || return $?
      grep -Eq 'test result: ok. [1-9][0-9]* passed' "$scratch/case.log" || return 3 ;;
    INTEGRATION-POSTGRES)
      [[ -n "${ORCHESTRATOR_TEST_DATABASE_URL:-}" ]] || { echo "Set ORCHESTRATOR_TEST_DATABASE_URL to an isolated test database" >&2; return 2; }
      bounded cargo test --locked --manifest-path "$root/backend/Cargo.toml" --test postgres -- --ignored || return $?
      grep -Eq 'test result: ok. [1-9][0-9]* passed' "$scratch/case.log" || return 3 ;;
    SMOKE-READY)
      http_probe ready 200 '.ok == true' ;;
    SMOKE-VERSION)
      http_probe version 200 '.name=="orchestrator" and (.version | type=="string" and length>0)' || return $?
      if [[ "$version" != source ]]; then jq -e --arg version "$version" '.version==$version' "$scratch/body" >/dev/null || return 1; fi ;;
    SMOKE-SESSION)
      http_probe auth/me 401 '.error_code=="UNAUTHORIZED" and (.request_id|length)>0' ;;
    SMOKE-HUB)
      bounded "$root/scripts/run_machine_hub.sh" --check || return $?
      bounded bash "$root/scripts/health-check.sh" --level all --timeout "$timeout" --quiet ;;
  esac
}

for name in $available; do
  if [[ -n "$cases" && "$cases " != *" $name "* ]]; then continue; fi
  start="$(millis)"
  rc=0
  if ((start >= deadline)); then
    rc=4
  else
    timeout=$(jq -n --argjson start "$start" --argjson deadline_ms "$deadline" '($deadline_ms-$start)/1000')
    run_case "$name" || rc=$?
  fi
  if ((rc == 0)); then message='passed'; else message="failed (exit $rc)"; fi
  record_check "$name" "$message" "$rc" "$start"
  if ((rc == 4)) || { $fail_fast && ((rc != 0)); }; then break; fi
done
finish_checks
