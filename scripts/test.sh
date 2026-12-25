#!/usr/bin/env bash
# Unit and integration tests, the same in CI and `task test`: cargo test, the integration suites
# against the built binary, the release script tests and the menu bar crate (MENU=false leaves it
# out). CODEX_BIN=/path/to/codex also sends a turn through that real Codex CLI (macOS in CI).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
export PYTHONDONTWRITEBYTECODE=1

fail=0
note() { printf '==> %s\n' "$*"; }
bad()  { printf 'xx %s\n' "$*" >&2; fail=1; }

note "cargo test --locked"
cargo test --locked || bad "cargo test failed"

note "cargo build --locked"
cargo build --locked || bad "cargo build failed"

# The binary path follows cargo's own target directory: on this box .cargo/config.toml points
# `target-dir` at the shared build tree, so a hard-coded ./target/debug/rproxy would not exist.
target_dir=$(cargo metadata --format-version 1 --no-deps \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
BIN="$target_dir/debug/rproxy"
if [ -x "$BIN" ]; then
  codex=()
  if [ -n "${CODEX_BIN:-}" ]; then codex=(--codex "$CODEX_BIN"); fi
  for suite in tests/integration/*.py; do
    args=()
    if [ "$suite" = tests/integration/codex_profile.py ]; then args=("${codex[@]+"${codex[@]}"}"); fi
    note "integration: $suite"
    python3 "$suite" "$BIN" "${args[@]+"${args[@]}"}" || bad "integration failed: $suite"
  done
else
  bad "built binary missing: $BIN — integration suites did not run"
fi

note "release and change detection scripts"
python3 -m unittest discover -s scripts -p 'test_*.py' || bad "script tests failed"

if [ "${MENU:-true}" = true ]; then
  # On macOS the crate embeds the UI bundle at compile time.
  if [ "$(uname -s)" = Darwin ]; then
    { npm --prefix crates/rproxy-menu-bar/ui ci --no-audit --no-fund &&
      npm --prefix crates/rproxy-menu-bar/ui run build; } || bad "menu bar UI build failed"
  fi
  note "menu bar: cargo test"
  cargo test --manifest-path crates/rproxy-menu-bar/Cargo.toml --locked || bad "menu bar tests failed"
  if [ -x "$BIN" ]; then
    note "headless menu bar controller"
    RPROXY_TEST_BIN="$BIN" cargo test --manifest-path crates/rproxy-menu-bar/Cargo.toml --locked \
      --lib controller_candidate_cycle -- --ignored || bad "menu bar controller failed"
  fi
fi

if [ "$fail" != 0 ]; then
  printf 'xx tests FAILED\n' >&2
  exit 1
fi
note "tests OK"
