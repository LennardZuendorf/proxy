#!/usr/bin/env bash
# The client-gateway arm: the same pinned harnesses CI installs — OMP 19.6.1, OpenCode v2.5.1,
# Pi 1.10.0 — drive rproxy through the bundled plugins and named routes, and the Codex profile
# test runs against Codex CLI 0.178.0-alpha.5. Invoked by tests/verify.sh (which publishes the
# result as the `vm/gateway` commit status) only after its own prerequisite check passes.
#
# Refuses to run against any other version: a pass on an unpinned client would not mean what the
# CI pin means, so this script goes red itself if invoked directly on the wrong harness.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
export PYTHONDONTWRITEBYTECODE=1

fail=0
note() { printf '==> %s\n' "$*"; }
bad()  { printf 'xx %s\n' "$*" >&2; fail=1; }

require_version() { # <name> <expected> <actual>
  if [ -z "$3" ]; then
    bad "$1 is not on PATH — the gateway arm did not run"
  elif [ "$3" != "$2" ]; then
    bad "$1 version '${3}' is not the CI pin '$2' — the gateway arm did not run"
  else
    note "harness $1: $3"
  fi
}

command -v omp >/dev/null 2>&1 || bad "omp is not on PATH"
command -v opencode >/dev/null 2>&1 || bad "opencode is not on PATH"
command -v pi >/dev/null 2>&1 || bad "pi is not on PATH"
command -v codex >/dev/null 2>&1 || bad "codex is not on PATH"
if [ "$fail" != 0 ]; then
  printf 'xx gateway FAILED: pinned client harnesses are missing\n' >&2
  exit 1
fi

require_version omp 'omp/19.6.1' "$(omp --version 2>/dev/null | head -n 1)"
require_version opencode 'opencode v2.5.1' \
  "$(OPENCODE_DISABLE_MODELS_FETCH=true opencode --version 2>/dev/null | head -n 1)"
require_version pi '1.10.0' "$(PI_OFFLINE=1 pi --version 2>/dev/null | head -n 1)"
require_version codex 'codex-cli 0.178.0-alpha.5' "$(codex --version 2>/dev/null | head -n 1)"
if [ "$fail" != 0 ]; then
  printf 'xx gateway FAILED: client harness versions are not the CI pins\n' >&2
  exit 1
fi

note "cargo build --locked"
cargo build --locked || { printf 'xx gateway FAILED: build failed\n' >&2; exit 1; }
target_dir=$(cargo metadata --format-version 1 --no-deps \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
BIN="$target_dir/debug/rproxy"
[ -x "$BIN" ] || { printf 'xx gateway FAILED: built binary missing: %s\n' "$BIN" >&2; exit 1; }

note "gateway: plugin_gateway.py"
python3 tests/plugin_gateway.py "$BIN" || bad "gateway test failed: plugin_gateway.py"
note "gateway: plugin_session_lifecycle.py"
python3 tests/plugin_session_lifecycle.py "$BIN" || bad "gateway test failed: plugin_session_lifecycle.py"
note "gateway: pi_plugin.py"
python3 tests/pi_plugin.py "$BIN" --pi "$(command -v pi)" || bad "gateway test failed: pi_plugin.py"
note "gateway: codex_profile.py"
python3 tests/codex_profile.py "$BIN" || bad "gateway test failed: codex_profile.py"

if [ "$fail" != 0 ]; then
  printf 'xx gateway FAILED\n' >&2
  exit 1
fi
note "gateway OK (plugin_gateway, plugin_session_lifecycle, pi_plugin, codex_profile)"
