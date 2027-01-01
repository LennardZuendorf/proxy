#!/usr/bin/env bash
# Static checks, the same in CI and `task lint`: cargo fmt and clippy, the menu bar UI type
# check and bundle, shell and workflow syntax, and a credential scan of HEAD (locally also of the
# working tree).
# MENU=false leaves out the menu bar crate.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

fail=0
note() { printf '==> %s\n' "$*"; }
bad()  { printf 'xx %s\n' "$*" >&2; fail=1; }
run()  { note "$*"; "$@" || bad "failed: $*"; }

run cargo fmt --all -- --check
run cargo clippy --locked --all-targets -- -D warnings

if [ "${MENU:-true}" = true ]; then
  manifest=crates/rproxy-menu-bar/Cargo.toml
  run cargo fmt --manifest-path "$manifest" -- --check
  # The UI build type checks first; on macOS clippy also needs the bundle it writes.
  run npm --prefix crates/rproxy-menu-bar/ui ci --no-audit --no-fund
  run npm --prefix crates/rproxy-menu-bar/ui run build
  run npm --prefix crates/rproxy-menu-bar/ui test
  run cargo clippy --manifest-path "$manifest" --locked --all-targets -- -D warnings
fi

run sh -n packaging/homebrew/render

# Enumerate the git index, never the working tree.
shfiles=()
while IFS= read -r -d '' f; do
  if [ -f "$f" ]; then shfiles+=("$f"); fi
done < <(git ls-files -z -- '*.sh')
if command -v shellcheck >/dev/null; then
  run shellcheck packaging/homebrew/render
  run shellcheck --severity=warning "${shfiles[@]}"
else
  bad "shellcheck not on PATH"
fi
if command -v actionlint >/dev/null; then
  run actionlint
else
  bad "actionlint not on PATH (https://github.com/rhysd/actionlint)"
fi

run ./scripts/secret-scan.sh
if [ -z "${GITHUB_ACTIONS:-}" ]; then run ./scripts/secret-scan.sh --worktree; fi

if [ "$fail" != 0 ]; then
  printf 'xx lint FAILED\n' >&2
  exit 1
fi
note "lint OK"
