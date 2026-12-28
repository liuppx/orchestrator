#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/.." && pwd)"
backend_dir="$repo_root/backend"
hub_python="$backend_dir/.venv/bin/python"

if [[ ! -x "$hub_python" ]]; then
  printf '[error] Machine Hub CLI is not installed. Run: (cd %q && uv sync --locked)\n' "$backend_dir" >&2
  exit 1
fi

cd "$backend_dir"
# Console-script shebangs in a packaged virtualenv may still name the build host.
export PYTHONPATH="$backend_dir/src"
hub_cli=("$hub_python" -m orchestrator.hub_client.cli)
if [[ "${1:-}" == "--check" ]]; then
  shift
  exec "${hub_cli[@]}" --check "$@"
fi

"${hub_cli[@]}" --check "$@"
exec "${hub_cli[@]}" "$@"
