# Shared by the two Bash entry points. Never put HTTP bodies or credentials
# into diagnostics or reports.
source "$(dirname "${BASH_SOURCE[0]}")/service.sh"
umask 077
project=orchestrator
if $hub; then project=orchestrator-hub; fi
base_url="${HEALTH_BASE_URL:-}"
quiet=false
output=""
result=0
items=""
version=source
if [[ -f "$root/backend/version" ]]; then read -r version < "$root/backend/version"; fi

invalid() { echo "$1" >&2; exit 2; }
require_tool() { command -v "$1" >/dev/null || { echo "$1 is required" >&2; exit 3; }; }
millis() { jq -nr 'now * 1000 | floor'; }

begin_checks() {
  require_tool jq
  [[ "$timeout" =~ ^(0|[1-9][0-9]{0,5})(\.[0-9]{1,3})?$ && "$timeout" =~ [1-9] ]] || invalid "Expected positive timeout in seconds"
  if [[ -n "$base_url" ]]; then
    $hub && invalid "Hub does not expose HTTP"
    [[ "$base_url" =~ ^https?://[^/@?#[:space:]]+(/[^@?#[:space:]]*)?$ ]] || invalid "Expected HTTP base URL without credentials, query or fragment"
    base_url="${base_url%/}"
  fi
  started="$(millis)"
  scratch="$(mktemp -d "${TMPDIR:-/tmp}/orchestrator-checks.XXXXXXXX")" || exit 3
  trap 'rm -rf "$scratch"' EXIT
  trap 'exit 3' HUP INT TERM
}

record_check() {
  local name=$1 message=$2 code=$3 start=$4 status=pass
  if ((code != 0)); then
    status=fail
    if ((code > result)); then result=$code; fi
  fi
  items="$items$(jq -cn --arg id "$name" --arg message "$message" --arg status "$status" --argjson start "$start" \
    '{id:$id,name:$id,status:$status,message:$message,duration_ms:((now*1000|floor)-$start)}')"
}

finish_checks() {
  local report
  [[ -n "$items" ]] || invalid "No checks selected"
  report="$(printf '%s' "$items" | jq -cs --arg kind "$kind" --arg selection "$selection" \
    --arg project "$project" --arg version "$version" --argjson start "$started" \
    --arg environment "${ORCHESTRATOR_ENVIRONMENT:-unknown}" --arg run "${TEST_RUN_ID:-$started-$$}" '
    . as $items | map(select(.status=="fail")) | length as $n |
    {schema_version:"1.0",type:$kind,project:$project,version:$version,environment:$environment,
     status:(if $n==0 then "pass" else "fail" end),started_at:($start/1000|floor|todateiso8601),
     duration_ms:((now*1000|floor)-$start),
     summary:{total:($items|length),passed:(($items|length)-$n),failed:$n,skipped:0}}
    + if $kind=="health_check" then {level:$selection,checks:$items}
      else {suite:$selection,run_id:$run,cases:$items} end |
      if .checks then .summary.warned=0 else . end')" || exit 3
  if [[ -n "$output" ]]; then
    [[ ! -d "$output" ]] || output="$output/$project-$selection.$format"
    [[ ! -L "$output" ]] || invalid "Report must not be a symlink"
    exec > "$output" || exit 3
  fi
  case "$format" in
    json) printf '%s\n' "$report" ;;
    text) jq -r --argjson quiet "$quiet" '
      ((.checks // .cases)[] | select(.status=="fail" or ($quiet|not)) |
        "[\(.status|ascii_upcase)] \(.name) \(.message) (\(.duration_ms) ms)"),
      "RESULT status=\(.status) passed=\(.summary.passed) failed=\(.summary.failed) duration_ms=\(.duration_ms)"' <<<"$report" ;;
    junit) jq -r '
      "<testsuite name=\"\(.suite)\" tests=\"\(.summary.total)\" failures=\"\(.summary.failed)\" time=\"\(.duration_ms/1000)\">",
      (.cases[] | "<testcase name=\"\(.id|@html)\" time=\"\(.duration_ms/1000)\">" +
        (if .status=="fail" then "<failure>\(.message|@html)</failure>" else "" end) + "</testcase>"),
      "</testsuite>"' <<<"$report" ;;
  esac
  exit "$result"
}

http_probe() {
  local path=$1 expected=$2 assertion=$3 code rc
  code="$(curl --disable --silent --max-time "$timeout" -o "$scratch/body" -w '%{http_code}' \
      "$base_url/api/v1/public/$path")" || {
    rc=$?
    if [[ $rc == 28 ]]; then return 4; fi
    return 1
  }
  [[ "$code" == "$expected" ]] && jq -e "$assertion" "$scratch/body" >/dev/null 2>&1
}
