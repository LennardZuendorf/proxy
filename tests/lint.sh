#!/usr/bin/env bash
# Static checks: cargo fmt --check, cargo clippy (-D warnings) and the shell arm (sh -n, then
# linting packaging/homebrew/render and this repo's tracked tests/*.sh with shellcheck). Invoked
# by `task lint` (Taskfile.yml) and tests/verify.sh (which publishes the result as the
# `vm/lint` commit status).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

fail=0
note() { printf '==> %s\n' "$*"; }
bad()  { printf 'xx %s\n' "$*" >&2; fail=1; }

note "cargo fmt --all -- --check"
cargo fmt --all -- --check || bad "cargo fmt found formatting drift"

note "cargo clippy --locked --all-targets -- -D warnings"
cargo clippy --locked --all-targets -- -D warnings || bad "cargo clippy failed"

note "sh -n packaging/homebrew/render"
sh -n packaging/homebrew/render || bad "sh -n failed: packaging/homebrew/render"

if command -v shellcheck >/dev/null 2>&1; then
  note "shellcheck packaging/homebrew/render and tracked tests/*.sh"
  shellcheck packaging/homebrew/render || bad "shellcheck failed: packaging/homebrew/render"
  # Enumerate the git index, never the working tree: a gate that walks the tree judges the box.
  shfiles=()
  while IFS= read -r -d '' f; do
    [ -f "$f" ] && shfiles+=("$f")
  done < <(git ls-files -z -- tests | while IFS= read -r -d '' f; do
    case $f in *.sh) printf '%s\0' "$f" ;; esac
  done)
  for f in "${shfiles[@]}"; do
    shellcheck --severity=warning "$f" || bad "shellcheck failed: $f"
  done
else
  bad "shellcheck not on PATH — CI requires it (the Shell scripts step fails without it)"
fi

if [ "$fail" != 0 ]; then
  printf 'xx lint FAILED\n' >&2
  exit 1
fi
note "lint OK"
