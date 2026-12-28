#!/usr/bin/env bash
# End to end, the same in CI and `task e2e`: the built rproxy driven by the pinned real clients
# (OMP, OpenCode, Pi, Claude Code) through the bundled plugins, the installer and named routes.
#
# Refuses any other version: a pass on an unpinned client would not mean what the pin means.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
export PYTHONDONTWRITEBYTECODE=1

fail=0
note() { printf '==> %s\n' "$*"; }
bad()  { printf 'xx %s\n' "$*" >&2; fail=1; }

require_version() { # <name> <expected> <actual>
  if [ "$3" != "$2" ]; then
    bad "$1 version '${3:-not on PATH}' is not the pin '$2'"
  else
    note "harness $1: $3"
  fi
}

version_home=$(mktemp -d)
trap 'rm -rf "$version_home"' EXIT
version() { env HOME="$version_home" "$@" --version 2>/dev/null | head -n 1 || true; }
require_version omp 'omp/19.6.1' "$(version omp)"
require_version opencode 'opencode v2.5.1' "$(OPENCODE_DISABLE_MODELS_FETCH=true version opencode)"
require_version pi '1.10.0' "$(PI_OFFLINE=1 version pi)"
require_version claude '2.1.358 (Claude Code)' "$(version claude)"
if [ "$fail" != 0 ]; then
  printf 'xx e2e FAILED: the pinned clients are not installed\n' >&2
  exit 1
fi

note "cargo build --locked"
cargo build --locked || { printf 'xx e2e FAILED: build failed\n' >&2; exit 1; }
target_dir=$(cargo metadata --format-version 1 --no-deps \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
BIN="$target_dir/debug/rproxy"

run() { # <script> [args...]
  local script=$1; shift
  note "e2e: $script $*"
  python3 "tests/e2e/$script" "$BIN" "$@" </dev/null || bad "e2e failed: $script $*"
}
run plugin_gateway.py
run plugin_session_lifecycle.py
run pi_plugin.py --pi "$(command -v pi)"
run client_plugins.py --installation native
run client_plugins.py --installation rproxy
run claude_code.py
run self_start.py

if [ "$fail" != 0 ]; then
  printf 'xx e2e FAILED\n' >&2
  exit 1
fi
note "e2e OK"
