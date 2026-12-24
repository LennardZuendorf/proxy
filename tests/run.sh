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

# --- shell gate tests (tracked only: an untracked test cannot gate a commit) -------------------
if ! git -C "$ROOT" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  bad "tests FAILED: $ROOT is not a git work tree — cannot enumerate the tests this commit contains"
  exit 1
fi
unit=()
while IFS= read -r -d '' f; do
  case $f in
    tests/unit/*/*) continue ;;
    tests/unit/*.sh) unit+=("$f") ;;
  esac
done < <(git -C "$ROOT" ls-files -z -- tests/unit)
for t in "${unit[@]}"; do
  [ -f "$t" ] || { bad "tracked test file is missing from the working tree: $t"; continue; }
  note "gate test: $t"
  bash "$t" || bad "gate test failed: $t"
done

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
  for suite in \
    meridian_loopback.py \
    meridian_lifecycle.py \
    rig_chatgpt.py \
    settings_routing.py \
    provider_catalog_cache.py \
    session_binding_contract.py \
    background_control.py \
    aliases_cli.py \
    provider_setup.py \
    quota_identity.py \
    quota_routing.py \
    smart_quota_routing.py \
    native_quota_routing.py \
    corrupt_session_store.py
  do
    note "integration: $suite"
    python3 "tests/$suite" "$BIN" || bad "integration failed: $suite"
  done
  note "integration: codex_profile.py"
  codex=()
  if [ -n "${CODEX_BIN:-}" ]; then codex=(--codex "$CODEX_BIN"); fi
  python3 tests/codex_profile.py "$BIN" "${codex[@]+"${codex[@]}"}" || bad "integration failed: codex_profile.py"
else
  bad "built binary missing: $BIN — integration suites did not run"
fi

note "release and change detection scripts"
python3 tests/release_packaging.py || bad "tests/release_packaging.py failed"
python3 tests/release_publish.py || bad "tests/release_publish.py failed"
python3 -m unittest discover -s scripts -p 'test_*.py' || bad "script tests failed"

if [ "${MENU:-true}" = true ]; then
  # On macOS the crate embeds the UI bundle at compile time.
  if [ "$(uname -s)" = Darwin ]; then
    { npm --prefix crates/rproxy-menu-bar/ui ci --no-audit --no-fund &&
      npm --prefix crates/rproxy-menu-bar/ui run build; } || bad "menu bar UI build failed"
  fi
  note "menu bar: cargo test"
  cargo test --manifest-path crates/rproxy-menu-bar/Cargo.toml --locked || bad "menu bar tests failed"
fi

if [ "$fail" != 0 ]; then
  printf 'xx tests FAILED\n' >&2
  exit 1
fi
note "tests OK"
