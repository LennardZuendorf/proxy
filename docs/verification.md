# Verification gate

`tests/verify.sh` runs this repository's gate **on the machine it is invoked on** and publishes
each outcome as a GitHub **commit status** on a commit SHA. It exists so a pull request can still
be gated while GitHub Actions is unavailable (or, on a private repo, out of hosted minutes):
posting a status is one API call, not a workflow run, and consumes no hosted minutes.

```sh
task verify -- --pr 42            # gate the PR's head commit and publish four statuses
task verify -- --sha <sha>        # gate an explicit commit (default: HEAD)
task verify -- --dry-run          # run the gate, print what would be published, publish nothing
./tests/verify.sh --pr 42         # the same, without go-task
```

## Status contexts

| context | script | maps to CI (`.github/workflows/ci.yml`) |
|---|---|---|
| `vm/lint` | `tests/lint.sh` | *Check formatting* (`cargo fmt --all -- --check`), *Lint* (`cargo clippy --locked --all-targets -- -D warnings`), *Shell scripts* (`sh -n` + `shellcheck packaging/homebrew/render`), plus shellcheck over the tracked `tests/*.sh` |
| `vm/tests` | `tests/run.sh` | *Unit tests* (`cargo test --locked`), *Build* (`cargo build --locked`), *Packaging tests* (`python3 scripts/test_update_homebrew.py`), *Integration tests* (the nine `tests/*.py` suites CI runs, against the built `rproxy`), and the tracked shell gate tests in `tests/unit/*.sh` |
| `vm/gateway` | `tests/gateway.sh` | *OMP, OpenCode, and Pi gateway tests* and the Linux *Codex profile and gateway tests*: `plugin_gateway.py`, `plugin_session_lifecycle.py`, `pi_plugin.py`, `codex_profile.py` |
| `vm/secret-scan` | `tests/secret-scan.sh` | A commit-scoped tracked-path invariant plus a high-signal token scan of the commit at the gated SHA (`git grep <sha>`), sharing `.gitleaks.toml`'s path allowlist with CI when that file exists |

Not covered here: the macOS-only CI leg (menu bar app build/tests; the Codex arm with macOS
`sandbox-exec`) and `tests/client_plugins.py` installation checks, which CI does not run either.

## Prerequisites

`vm/lint`, `vm/tests` and `vm/secret-scan` need `bash`, `python3`, `git`, `jq`, the Rust
toolchain with `rustfmt` and `clippy` components, and `shellcheck`. `vm/gateway` additionally
needs the **pinned** client harnesses CI installs: OMP `19.6.1`, OpenCode `v2.5.1`, Pi `1.10.0`,
Codex CLI `0.178.0-alpha.5` and `rg` on `PATH`. A missing harness — or one at another version —
publishes `vm/gateway` as `pending` naming the gap; it never falls back to a partial run or a
`success`.

## Rules the script enforces, and why

- **Nothing is published as `success` that did not actually run.** An arm whose prerequisite is
  missing posts `pending` with the reason; a failing arm posts `failure`, produced by the tool.
  `tests/verify.sh` exits `3` when anything was skipped and `1` when anything failed, so a green
  local terminal is not a green commit.
- **No credentials means no publication.** `gh auth status` is checked before any check runs;
  without it the script exits `2` and posts nothing. `--dry-run` is the way to get a local verdict
  without publishing.
- **It only vouches for the commit it judged.** A worktree that is not the PR head, that has
  uncommitted tracked changes, or a `--sha` whose tree is not the one checked out, posts `error`
  for every arm rather than describing a different tree as that commit's verdict. The secret scan
  reads the commit (`git grep <sha>`), not the working tree.
- **It is read-only.** The gate never writes to the repository: the suites are invoked as they
  are, with no autofix and no rewrite, and the only side effect is the status post.

`gh pr checks <n>` lists these contexts next to any Actions checks. Merging still requires the
usual approval; `task verify` publishes *static* evidence (build, lint, tests on this machine),
never a live deployment, a release, or a tag. `tests/unit/verify-gate.sh` pins the rules above
against a throwaway repo with a stubbed `gh`.
