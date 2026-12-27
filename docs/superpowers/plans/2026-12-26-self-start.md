# Self-start Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** Nobody starts rproxy or Meridian by hand.

**Architecture:** One idempotent `rproxy ensure` that every client touchpoint calls. The daemon stays the only owner of Meridian. A small supervisor keeps the daemon alive.

**Tech Stack:** Rust (tokio, axum), TypeScript plugins, Python suites in `tests/integration` and `tests/e2e`.

**Spec:** `docs/superpowers/specs/2026-12-26-self-start-design.md`

## Global Constraints

- Nothing registers with launchd, systemd or login items.
- macOS and Linux; other platforms keep foreground only.
- Status output and errors carry no credentials, prompts or project paths.
- Run `task check` before each push.

## Review Focus

- Twenty clients start at once: one server, one Meridian.
- `ensure` under a different `PROXY_ADDR` or `XDG_CONFIG_HOME`: a separate instance, never another profile's.
- A foreign process holds port 8788: `ensure` fails with a clear line and clients are not sent to it silently.
- Meridian missing or not signed in: the server still starts and other routes work.
- Server crashes before the first usage read: paid consent is not bypassed.

Each line gets a case in the suite of the task that owns it (1, 1, 1, 3, 4).

---

## PR 1: first prompt works (fixes the complaint)

### Task 1: `rproxy ensure` and stop intent

**Files:** Modify `src/service.rs`, `src/main.rs`, `src/status/terminal.rs` (help). Test `tests/integration/background_control.py`.
**Produces:** `service::ensure() -> io::Result<()>`; command `rproxy ensure`.

- [ ] Failing cases: `ensure_starts_a_stopped_server`, `concurrent_ensure_gives_one_server`, `ensure_respects_stop`, `start_clears_stop`, `stop_marker_from_another_boot_is_ignored`, `ensure_leaves_foreign_listener`
- [ ] Run `task test`, expect those to fail
- [ ] Add the marker `<hash>.stopped` (boot ID: `/proc/sys/kernel/random/boot_id`, macOS `kern.boottime`) and `ensure` on the existing operations lock
- [ ] Run `task test`, expect pass; commit

### Task 2: client triggers

**Files:** Create `plugins/omp/ensure.ts`. Modify `plugins/{omp,pi,opencode}/index.ts`, `src/install.rs` (embed the new file), `src/connect.rs` (hook), `src/install/codex.rs`, `src/route_cli.rs`, `src/quota_identity.rs`. Test `tests/e2e/client_plugins.py`, `tests/e2e/claude_code.py`.
**Consumes:** `rproxy ensure`. **Produces:** `ensureServer(executable: string): Promise<void>` (never throws).

- [ ] Failing e2e: each of OMP, Pi, OpenCode and Claude Code completes a first prompt with the server stopped
- [ ] Failing case: Connect preview shows the `SessionStart` hook, keeps the user's other hooks, and a second Connect changes nothing
- [ ] Implement the helper (load and before each primary request), the hook, and `ensure` in `route explain`, `route sessions` and `quota verify`
- [ ] Spike: does the Codex provider auth command run before the first request? Wire it if yes, document the limit if no; record in `docs/spec/decisions/self-starting-server.md`
- [ ] `task check`; update README quick start and `docs/agents.md`; commit

## PR 2: no `meridian` terminal

### Task 3: daemon starts Meridian whenever it is needed

**Files:** Modify `src/service.rs` (new control op), `src/main.rs`, `src/meridian.rs`, `src/routing.rs`, `src/provider_setup.rs`, `src/menu.rs`. Test `tests/integration/meridian_lifecycle.py`, `provider_setup.py`.
**Produces:** `service::ensure_meridian() -> io::Result<()>`.

- [ ] Failing cases: `setup_starts_meridian`, `external_meridian_death_costs_no_request`, `meridian_found_without_path`, `missing_meridian_keeps_other_routes`
- [ ] Implement the control op, one retry on connection refused only, and the folder search
- [ ] `task check`; remove "Start Meridian" from README and `docs/providers.md`; commit

## PR 3: stays up

### Task 4: supervisor, crash recovery, upgrade

**Files:** Create `src/service/supervisor.rs`. Modify `src/service.rs`, `src/service/status.rs`, `src/meridian.rs` (join the daemon's group when supervised). Test `tests/integration/background_control.py`, `status_json.py`.
**Consumes:** `ensure`, stop marker. **Produces:** the `S` report (`protocol: 1`, `generation`, `explicitly_stopped`, `can_start`, service fields) that `status.rs` parses.

- [ ] Failing cases: `killed_daemon_returns`, `repeated_crashes_stop_at_cap_and_show_last_failure`, `killed_daemon_leaves_no_meridian`, `newer_binary_replaces_idle_server`, `upgrade_waits_for_active_stream`, `restart_keeps_paid_consent`
- [ ] Implement per the design's backoff values
- [ ] `task check`; flip the self-starting-server row in `docs/spec/plan.md`; commit
