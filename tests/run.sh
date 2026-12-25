#!/usr/bin/env bash
# The offline test arms CI runs on its ubuntu leg: cargo test, cargo build, the integration
# suites against the built binary, the packaging tests, and this repo's tracked shell gate tests
# (tests/unit/*.sh). Invoked by `task test` (Taskfile.yml) and tests/verify.sh (which publishes the
# result as the `vm/tests` commit status).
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
    settings_v0_compat.py \
    settings_migration.py \
    config_cli.py \
    fallback_walk.py \
    hosted_rig.py \
    smart_quota_routing.py \
    quota_routing.py \
    native_quota_routing.py \
    live_usage.py \
    provider_catalog_cache.py \
    session_binding_contract.py \
    status_json.py \
    status_routes.py \
    status_usage.py \
    background_control.py \
    aliases_cli.py
  do
    note "integration: $suite"
    python3 "tests/$suite" "$BIN" || bad "integration failed: $suite"
  done
  note "headless menu bar controller"
  RPROXY_TEST_BIN="$BIN" cargo test --locked --manifest-path crates/rproxy-menu-bar/Cargo.toml --lib controller_candidate_cycle -- --ignored || bad "menu bar controller failed"
  note "integration: quota_identity.py --fixture"
  python3 tests/quota_identity.py "$BIN" --fixture || bad "integration failed: quota_identity.py --fixture"
  note "integration: provider_setup.py --network"
  python3 tests/provider_setup.py "$BIN" --network || bad "integration failed: provider_setup.py --network"
else
  bad "built binary missing: $BIN — integration suites did not run"
fi

note "packaging: scripts/test_update_homebrew.py"
python3 scripts/test_update_homebrew.py || bad "packaging tests failed"

if [ "$fail" != 0 ]; then
  printf 'xx tests FAILED\n' >&2
  exit 1
fi
note "tests OK (gate tests, cargo test, build, integration, packaging)"
