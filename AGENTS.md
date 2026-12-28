# AGENTS.md

Guidance for agents and contributors. `CLAUDE.md` links here; edit only this file.

rproxy is one Rust daemon with client plugins and a menu bar app. Start with
[README.md](README.md) and [docs/spec/](docs/spec/README.md); invoke the `spec` skill before you
change the spec.

## Pull request titles

Always use the Conventional Commits format `type: summary` or `type(scope): summary`.
Choose a prefix that fits the change, such as `feat:`, `fix:`, `chore:`, `docs:`, `ci:`, `test:` or `refactor:`.

## CI and tests

CI runs only what the changed files can affect. The contract is [docs/spec/tech/ci.md](docs/spec/tech/ci.md). Keep it that way:

- **One pull request workflow.** Add a step or job to `ci.yml`, never a second workflow for pull requests. Scheduled checks go in
  `weekly.yml`; `release.yml` runs on tags.
- **Shared names only.** Jobs are `changes`, `spec`, `lint`, `test`, `test (macos)`, `e2e` and `ci`. `ci` is the one check a ruleset requires.
- **The rules say what to skip.** They live in `scripts/changes.py`. When you add a top-level folder, add a
  rule and a case in `scripts/test_changes.py`. A path without a rule runs everything.
- **Tests have a place.** Rust unit tests sit in `src/`; suites against the built binary go in
  `tests/integration/`, runs with real clients in `tests/e2e/`, script tests in `scripts/test_*.py`. Name a test after the behaviour it covers.
- **Test the product.** Do not add tests that pin docs wording, source text or the shape of CI.
- **Run `task check` before you push.** It picks the same checks as a pull request.
