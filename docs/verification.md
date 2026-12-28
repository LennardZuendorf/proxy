# Verification

CI (`.github/workflows/ci.yml`) and `task check` run the same scripts.

| Job | Task | Script | What it runs |
|---|---|---|---|
| `spec` | `task spec` | `vibe spec validate --strict` | The `docs/spec/` tree |
| `lint` | `task lint` | `scripts/lint.sh` | `cargo fmt` and clippy (CLI and menu bar crate), menu bar UI type check and bundle, `shellcheck`, `actionlint`, secret scan of `HEAD`, and locally of the working tree; a change that skips `lint` still gets the scan |
| `test` | `task test` | `scripts/test.sh` | `cargo test`, `tests/integration/` against the built binary, the release script tests, the menu bar crate tests |
| `test (macos)` | `task test` on a Mac | `scripts/test.sh` | The same, with the macOS code and app compiled and a turn through the real Codex CLI (`CODEX_BIN`) |
| `e2e` | `task e2e` | `scripts/e2e.sh` | `tests/e2e/`: the built binary driven by real OMP, OpenCode, Pi and Claude Code through the plugins, the installer and named routes |
| `ci` | | | Fails unless every job passed or was skipped on purpose. It is the check to require |

`weekly.yml` runs `task audit` (known-vulnerable Cargo and npm dependencies).

## What a change runs

`scripts/changes.py` holds the rules. CI compares a pull request with its merge base and a push with
the previous commit. `task check` compares your work, uncommitted files included, with `origin/main`;
pass `-- --base <ref>` for another base or `-- --all` for everything.

| Changed | Runs |
|---|---|
| `docs/spec/`, `docs/superpowers/` | `spec` |
| Other docs, `README.md`, `AGENTS.md`, `LICENSE`, `assets/` | nothing |
| `src/` | `lint`, `test`, `test (macos)`, `e2e` |
| `plugins/` | `lint`, `test`, `e2e` |
| `crates/rproxy-menu-bar/` | `lint`, `test`, `test (macos)` |
| Release scripts, `packaging/`, release tests | `lint`, `test` |
| `tests/integration/` | `lint`, `test`, `test (macos)` |
| `tests/e2e/` | `lint`, `e2e` |
| Anything else, or a failed comparison | everything |

## Prerequisites

`bash`, `python3` 3.11 or later, `git`, the toolchain in `rust-toolchain.toml` with `rustfmt` and
`clippy`, Node.js 24, `shellcheck` and `actionlint`. `task e2e` needs the pinned clients: OMP
`19.6.1`, OpenCode `v2.5.1`, Pi `1.10.0`, Claude Code `2.1.358`, and `rg`. It refuses other versions.
`task check` runs `test (macos)` only on a Mac.

None of this proves a live provider account. Every suite talks to loopback fixtures.

## When GitHub Actions is unavailable

Run `task check -- --all` (old name: `task verify`) and report its output on the pull request.
Nothing publishes commit statuses.
