#!/usr/bin/env bash
# What a pull request runs for your changes: scripts/check.sh [--all] [--base REF]
set -euo pipefail
cd "$(dirname "$0")/.."

plan=$(env -u GITHUB_OUTPUT python3 scripts/changes.py "$@")
printf '%s\n' "$plan"
want() { grep -qx "$1=true" <<< "$plan"; }

failed=()
run() { # <name> <command...>
  local name=$1; shift
  printf '\n### %s\n' "$name"
  "$@" || failed+=("$name")
}
if want menu; then export MENU=true; else export MENU=false; fi

if want spec; then
  if command -v vibe >/dev/null; then run spec vibe spec validate --strict
  else run spec vibe-spec validate --strict; fi
fi
# Every change gets the secret scan, prose included; `lint` has it when it runs.
if want lint; then run lint ./scripts/lint.sh
else
  run secrets ./scripts/secret-scan.sh
  run secrets-worktree ./scripts/secret-scan.sh --worktree
fi
if want test || { want macos && [ "$(uname -s)" = Darwin ]; }; then run test ./scripts/test.sh; fi
if want e2e; then run e2e ./scripts/e2e.sh; fi

if [ ${#failed[@]} != 0 ]; then
  printf '\nxx check FAILED: %s\n' "${failed[*]}" >&2
  exit 1
fi
printf '\n==> check OK\n'
