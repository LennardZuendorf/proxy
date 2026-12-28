---
type: tech
updated: 2026-12-27
applies: ".github/workflows/**"
---

# CI

`ci.yml` runs on pull requests and `main`. `weekly.yml` audits dependencies.

| Job | Command | Holds |
|---|---|---|
| `changes` | `scripts/secret-scan.sh`, `scripts/changes.py` | secret scan; which jobs run |
| `spec` | `task spec` | the spec tree |
| `lint` | `task lint` | format, clippy, UI types, shell, workflows, secret scan |
| `test`, `test (macos)` | `task test` | unit, integration, release scripts, menu bar |
| `e2e` | `task e2e` | the built binary with real clients |


## Rules

- A pull request runs one workflow. `ci` is the only check a ruleset requires; it fails unless
  every check succeeded or was skipped on purpose.
- The change rules name what may be skipped. No rule, an empty or failed comparison and a manual
  run select everything, so a forgotten path costs time, never safety.
- The secret scan is never skipped. `task check` also scans uncommitted files.
- Check names and `task` commands are the same in all of the owner's repositories.
- A newer push cancels the pull request's older run. Runs on `main` are never cancelled.
- `scripts/changes.py` holds the rules for CI and `task check`.
  [Verification](../../verification.md) lists what each change runs.

## Tests

- `tests/integration/` drives the built binary, `tests/e2e/` real clients. Script tests are
  `scripts/test_*.py`.
- A test covers product behaviour. Docs wording, source text and the shape of CI are not tested;
  the change rules are, because a wrong rule skips a real check.
