#!/usr/bin/env bash
# Exercises tests/verify.sh against a throwaway repo with a stubbed `gh`: a clean run publishes
# vm/lint + vm/tests + vm/gateway + vm/secret-scan as success on the head SHA; a broken suite
# publishes vm/tests failure; missing credentials exit non-zero and publish nothing; the gateway
# arm without its pinned client harnesses publishes pending with the missing prerequisite (never
# success); a checkout that is not the PR head, a dirty tree, or a --sha for another tree is
# refused instead of being described as that commit's verdict; --dry-run publishes nothing.
#
# No network, no clients, no gh: everything the gate shells out to lives in the fixture's bin/.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
GATE=$ROOT/tests/verify.sh
SCANNER=$ROOT/tests/secret-scan.sh
[ -f "$GATE" ] || { echo "FAIL: missing $GATE" >&2; exit 1; }
[ -f "$SCANNER" ] || { echo "FAIL: missing $SCANNER" >&2; exit 1; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
ok() { printf 'OK: %s\n' "$*"; }

# --- fixture: a tiny repo whose arm scripts print the real scripts' summary lines --------------
repo=$tmp/repo
mkdir -p "$repo/tests" "$repo/bin"
cp "$GATE" "$repo/tests/verify.sh"
cp "$SCANNER" "$repo/tests/secret-scan.sh"
cat > "$repo/tests/lint.sh" <<'SH'
#!/usr/bin/env bash
echo "==> lint OK"
SH
cat > "$repo/tests/run.sh" <<'SH'
#!/usr/bin/env bash
echo "==> tests OK"
SH
cat > "$repo/tests/gateway.sh" <<'SH'
#!/usr/bin/env bash
echo "==> gateway OK"
SH
chmod +x "$repo/tests/lint.sh" "$repo/tests/run.sh" "$repo/tests/gateway.sh"
printf '# fixture\n' > "$repo/README.md"
# bin/ holds the stubbed gh and harnesses; keeping it untracked lets a test add or remove a stub
# without making the worktree dirty (the gate refuses to judge a dirty tree).
printf 'bin/\n' > "$repo/.gitignore"

# Stub gh: records every invocation as one argv line, answers auth/pr view/api from the env.
cat > "$repo/bin/gh" <<'SH'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "${GH_LOG:?GH_LOG must name the recording file}"
case "$*" in
  "auth status"*) exit "${GH_AUTH_EXIT:-0}" ;;
  "pr view"*) cat "${GH_PR_JSON:?GH_PR_JSON must name the canned PR JSON}" ;;
  *) printf '{}\n' ;;
esac
SH
chmod +x "$repo/bin/gh"

# Pinned client harness stubs, the versions CI installs. A test that needs one absent deletes it.
write_harness() { # <name> <version line>
  printf '#!/usr/bin/env bash\nprintf "%%s\\n" "%s"\n' "$2" > "$repo/bin/$1"
  chmod +x "$repo/bin/$1"
}
write_harness omp 'omp/19.6.1'
write_harness opencode 'opencode v2.5.1'
write_harness pi '1.10.0'
write_harness codex 'codex-cli 0.178.0-alpha.5'
# rg is looked up on PATH too; the fixture pins it so the host's copy cannot decide the verdict.
write_harness rg 'ripgrep 14.1.1'
# The lint and test arms only need `command -v` here: the fixture's tests/lint.sh and
# tests/run.sh are stubs, so cargo and shellcheck are never actually executed.
write_harness cargo 'cargo 1.97.1'
write_harness shellcheck 'ShellCheck 0.10.0'

git -C "$repo" init -q
git -C "$repo" config user.email test@example.invalid
git -C "$repo" config user.name test
git -C "$repo" add -A
git -C "$repo" -c commit.gpgsign=false commit -q -m "fixture baseline"
git -C "$repo" remote add origin https://github.com/acme/rproxy
sha=$(git -C "$repo" rev-parse HEAD)
write_pr_json() { # <head sha>
  cat > "$tmp/pr.json" <<JSON
{"headRefOid": "$1", "url": "https://github.com/acme/rproxy/pull/7"}
JSON
}
write_pr_json "$sha"

# A controlled PATH: the fixture's bin first, then the system tools the gate needs. No cargo,
# no node, no real client harnesses.
run_gate() { # <log-file> [args...]
  local log=$1; shift
  : > "$log"
  ( cd "$repo" && PATH="$repo/bin:/usr/bin:/bin" GH_LOG="$log" bash tests/verify.sh "$@" )
}

# --- 1. clean commit: four success statuses on the head SHA ------------------------------------
log=$tmp/clean.log
s=0
out=$(run_gate "$log" --sha "$sha" 2>&1) || s=$?
[ "$s" = 0 ] || fail "clean run exited $s: $out"
for ctx in vm/lint vm/tests vm/gateway vm/secret-scan; do
  grep -q -- "statuses/$sha -f state=success -f context=$ctx" "$log" \
    || fail "no success status for $ctx: $(cat "$log")"
done
posts=$(grep -c -- '--method POST' "$log" || true)
[ "$posts" = 4 ] || fail "expected 4 status posts, got $posts: $(cat "$log")"
ok "a clean commit publishes vm/lint, vm/tests, vm/gateway and vm/secret-scan as success"

# --- 2. a broken suite publishes vm/tests failure and the run exits non-zero -------------------
cat > "$repo/tests/run.sh" <<'SH'
#!/usr/bin/env bash
echo "xx tests FAILED (2/3 arms passed)" >&2
exit 1
SH
git -C "$repo" add -A
git -C "$repo" -c commit.gpgsign=false commit -q -m "break an assertion"
broken=$(git -C "$repo" rev-parse HEAD)
log=$tmp/red.log
s=0
out=$(run_gate "$log" --sha "$broken" 2>&1) || s=$?
[ "$s" = 1 ] || fail "a failing suite must exit 1, exited $s: $out"
grep -q -- "statuses/$broken -f state=failure -f context=vm/tests" "$log" \
  || fail "vm/tests did not post failure: $(cat "$log")"
grep -q -- "state=success -f context=vm/lint" "$log" || fail "vm/lint was not published on the red commit"
ok "a broken suite is published as vm/tests failure, by the tool"

# restore the passing suite for the later cases
cat > "$repo/tests/run.sh" <<'SH'
#!/usr/bin/env bash
echo "==> tests OK"
SH
git -C "$repo" add -A
git -C "$repo" -c commit.gpgsign=false commit -q -m "restore the suite"
sha=$(git -C "$repo" rev-parse HEAD)

# --- 3. missing client harness: vm/gateway is pending with the reason, never success -----------
rm -f "$repo/bin/omp" "$repo/bin/pi"
log=$tmp/nogateway.log
s=0
out=$(run_gate "$log" --sha "$sha" 2>&1) || s=$?
[ "$s" = 3 ] || fail "a skipped arm must exit 3, exited $s: $out"
grep -q -- "statuses/$sha -f state=pending -f context=vm/gateway" "$log" \
  || fail "vm/gateway did not post pending: $(cat "$log")"
grep -q -- 'omp' "$log" || fail "the pending reason does not name omp: $(cat "$log")"
grep -q -- 'pi' "$log" || fail "the pending reason does not name pi: $(cat "$log")"
if grep -q -- 'state=success -f context=vm/gateway' "$log"; then
  fail "a skipped arm was marked success"
fi
for ctx in vm/lint vm/tests vm/secret-scan; do
  grep -q -- "state=success -f context=$ctx" "$log" \
    || fail "the other arms should still be success, $ctx is not: $(cat "$log")"
done
ok "a gateway arm without its pinned harnesses posts pending, never success"

# --- 3b. a harness at the wrong version is a missing prerequisite too ---------------------------
write_harness omp 'omp/19.6.1'
write_harness pi '1.10.0'
write_harness opencode 'opencode v2.3.2'
log=$tmp/wrongversion.log
s=0
out=$(run_gate "$log" --sha "$sha" 2>&1) || s=$?
[ "$s" = 3 ] || fail "a version-mismatched harness must exit 3, exited $s: $out"
grep -q -- "statuses/$sha -f state=pending -f context=vm/gateway" "$log" \
  || fail "a version-mismatched harness did not post pending: $(cat "$log")"
grep -q -- 'opencode' "$log" || fail "the pending reason does not name opencode: $(cat "$log")"
if grep -q -- 'state=success -f context=vm/gateway' "$log"; then
  fail "a version-mismatched harness was marked success"
fi
write_harness opencode 'opencode v2.5.1'
ok "a harness at the wrong version is pending, not run as if it were the pinned one"

# --- 4. no credentials: non-zero, and not a single status is posted -----------------------------
# The stub answers `api --method POST` happily even though `auth status` fails, so only the
# gate's own credential preflight stands between an unauthenticated run and posted statuses.
log=$tmp/noauth.log
s=0
out=$(GH_AUTH_EXIT=1 GH_PR_JSON="$tmp/pr.json" run_gate "$log" --pr 7 2>&1) || s=$?
[ "$s" = 2 ] || fail "missing gh credentials must exit 2, exited $s: $out"
if grep -q -- '--method POST' "$log"; then
  fail "an unauthenticated run posted statuses: $(cat "$log")"
fi
ok "without gh credentials the gate exits non-zero and publishes nothing"

# --- 5. a checkout that is not the PR head is refused, not described as that commit's verdict ---
git -C "$repo" checkout -q -b ahead
printf 'ahead\n' > "$repo/AHEAD.md"
git -C "$repo" add -A
git -C "$repo" -c commit.gpgsign=false commit -q -m "ahead of the PR head"
write_pr_json "$sha"
log=$tmp/mismatch.log
s=0
out=$(GH_PR_JSON="$tmp/pr.json" run_gate "$log" --pr 7 2>&1) || s=$?
[ "$s" = 3 ] || fail "a checkout ahead of the PR head must exit 3, exited $s: $out"
if grep -q -- 'state=success' "$log"; then
  fail "a mismatched checkout posted success: $(cat "$log")"
fi
grep -q -- 'state=error' "$log" || fail "a mismatched checkout must post error: $(cat "$log")"
ok "a checkout that is not the PR head is refused instead of vouching for that commit"

# --- 6. a dirty tree is refused for the same reason ---------------------------------------------
git -C "$repo" checkout -q -B main "$sha"
printf 'local edit\n' >> "$repo/README.md"
log=$tmp/dirty.log
s=0
out=$(run_gate "$log" --sha "$sha" 2>&1) || s=$?
[ "$s" = 3 ] || fail "a dirty tree must exit 3, exited $s: $out"
if grep -q -- 'state=success' "$log"; then
  fail "a dirty tree posted success: $(cat "$log")"
fi
grep -q -- 'state=error' "$log" || fail "a dirty tree must post error: $(cat "$log")"
git -C "$repo" checkout -q -- README.md
ok "a dirty worktree is refused instead of being published as the commit's verdict"

# --- 6b. --sha naming a different tree than the one checked out is refused too ------------------
printf 'a different tree\n' > "$repo/OTHER.md"
git -C "$repo" add -A
git -C "$repo" -c commit.gpgsign=false commit -q -m "a different tree"
log=$tmp/tree.log
s=0
out=$(run_gate "$log" --sha "$sha" 2>&1) || s=$?
[ "$s" = 3 ] || fail "--sha for another tree must exit 3, exited $s: $out"
if grep -q -- 'state=success' "$log"; then
  fail "--sha for another tree posted success: $(cat "$log")"
fi
grep -q -- 'state=error' "$log" || fail "--sha for another tree must post error: $(cat "$log")"
git -C "$repo" reset -q --hard "$sha"
ok "--sha whose tree is not checked out is refused"

# --- 7. --dry-run exercises the gate and publishes nothing --------------------------------------
log=$tmp/dry.log
s=0
out=$(run_gate "$log" --sha "$sha" --dry-run 2>&1) || s=$?
[ "$s" = 0 ] || fail "dry run exited $s: $out"
if grep -q -- '--method POST' "$log"; then
  fail "--dry-run posted statuses: $(cat "$log")"
fi
case $out in
  *"would post"*) ok "--dry-run runs the gate and publishes nothing" ;;
  *) fail "--dry-run did not report what it would post: $out" ;;
esac

echo "all verify-gate assertions passed"
