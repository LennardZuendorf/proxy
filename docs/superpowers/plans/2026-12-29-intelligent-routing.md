---
updated: 2026-12-29
---

# Intelligent routing implementation plan

**Goal:** Ship configurable Intelligent presets with policy inheritance across providers, accounts, routing profiles, and routes, plus explain, setup, and menu bar surfaces.

**Architecture:** Keep one route engine. Resolve selection and allowance rules once, attach their sources to the result, and reuse that result across dispatch and the read-only views. The provider runtime owns verified allowance identity and cached readings. The CLI owns configuration changes. The menu bar consumes safe status data.

**Tech stack:** Rust, Serde, the existing settings shape validator, JSON Schema Draft 2020-12, Python loopback fixtures, and the Tauri/React menu bar.

**Spec:** [Design](../specs/2026-12-29-intelligent-routing-design.md) · [Settings schema and complete example](../specs/2026-12-29-intelligent-routing-settings-design.md)

## Order and scope

Baseline is upstream `c2d66c3`, following the v0.6.0 release. The menu bar dashboard work is in a separate session. Integrate its status and grouping changes before Task 5. Tasks 1–3 are reviewable without that branch. Task 4 can begin with the v2 parser and typed settings APIs, but its final preview depends on Tasks 2–3.

- Keep strict validation of settings v0/v1 and existing behavior on unmodified configurations. A v2 save is opt-in. Preserve route IDs, connections, existing modes, priorities, weights, saving lists and paid-use flags.
- Use Meridian for both Claude and ChatGPT in the new setup. Keep the existing toolkit login as a compatibility path until verified cutover. The wizard never adds it as a parallel fallback. Avoid introducing native Claude or a second inference stack.
- Keep one classifier, selector and retry flow. Preserve session binding, protocol and history checks. No bound-continuation policy switch and no replay after output.
- Keep control and quota reads passive. No account IDs, raw profile names, credentials or arbitrary setting values in general menu bar status. Keep older CLI and app combinations usable.
- Deliver changes in staged reviewable units. Keep publication, installation and live provider acceptance separate from fixture test results.

## Task 1 · Settings version, schema and migration

**Files:** `src/settings.rs`, `src/settings_shape.rs`, `src/settings_v0.rs`, `src/migrate.rs`, `src/config_cli.rs`, `tests/integration/settings_migration.py` and `tests/integration/settings_v0_compat.py`. Publish the schema in `docs/settings-v2.schema.json` in the implementation branch and add a reference from `docs/versions.md` and `docs/upgrade.md`.

- [ ] Add positive and negative parser fixtures for the proposed schema. Include the complete example with one pinned seat per provider, duplicates, unknown keys, invalid ranges, missing reference IDs, incompatible transport/model-provider pairings, and a migration that round-trips paid-use flags, saving lists and user-defined names. Use sterile values and assert errors name paths without echoing credentials.
- [ ] Keep separate version shapes. Add typed preset, selection, quota patch, reserve rule and override map types. Keep `profile` on Meridian connections for the upstream seat. Use `routing_profiles` and `routes.*.routing_profile` for the coding grouping. Check effective policy references after deserialization. Add schema-versus-Rust fixtures for structural parity. Keep semantic validation in Rust, including cross-field references.
- [ ] Read v0 and v1 without rewriting on startup, status, or ordinary v1 edits. Add `rproxy settings migrate --to 2 --dry-run` and explicit apply, preserving current `settings migrate` semantics when `--to` is absent. A v0-to-v2 request goes through the existing v1 conversion and retains v0 backup and binding migration behavior. A v1-to-v2 conversion copies the existing settings and adds no policy automatically. The wizard can stage v2 migration and the new rules in one validated transaction. Compare the revision and save under the existing writer lock. Retain the old settings backup and document pairing it with the older binary for rollback. Before publishing v2 at the live settings path, verify the running worker can read v2. If the installed CLI is newer than the worker, require a coordinated restart after active streams finish or defer the migration. Test mixed CLI/worker versions so an old worker never observes an unreadable live file.
- [ ] Verify on the selected daemon build with `cargo test --locked settings`, `cargo test --locked migrate`, `python3 tests/integration/settings_migration.py "$BIN"`, and `python3 tests/integration/settings_v0_compat.py "$BIN"`.

## Task 2 · Allowance identity and effective policy

**Files:** `src/provider_runtime.rs`, `src/meridian_usage.rs`, `src/quota.rs`, `src/session_routes.rs` for shared reservation identity only, `src/route_policy.rs`, a focused resolver module under `src/route_policy/`, `src/named_routes.rs`, `tests/integration/native_quota_routing.py` and `tests/integration/quota_verify.py`.

- [ ] Add precedence and identity tests first. Cover provider, connection, profile and route patches affecting different fields at once. Include fixed zero replacing an inherited floor, a route preset replacing the profile's selection block, and a numeric legacy reserve remaining effective for a window without a new rule. Always assert value and origin.
- [ ] Resolve a model provider and connection from each eligible target. Reuse typed Meridian account, workspace and generation checks and the existing handling for `auto`. For quota-aware setup, match the pinned account for both cached usage and inference. Keep user-owned connection IDs separate from verified allowance IDs. Test two references to one verified seat, two independent seats, unverified identity, wrong workspace and credential rotation. Keep invalidated quota out of both selection and menu bar display.
- [ ] Merge typed selection and allowance values using the design's precedence. Record a source for each effective value before applying it. Expand built-in presets into explicit values. Connect the resolved reserve, uncertainty and strategy values to the existing assessor. Inject a single clock and evaluate each applicable window independently. Keep the existing quota-cache and reservation ownership.
- [ ] Add calculation tests for 2.5 days × 10 points, equality at the threshold, overlapping account/model-family windows, missing reset, stale and expired readings, 0% and 100% rounding/clamps, invalid min/max, and active reservations shared between routes using the same account. Verify legacy toolkit ChatGPT remains unknown until migrated and that a Meridian seat with unverified usage is unknown.
- [ ] Verify with `cargo test --locked route_policy`, `cargo test --locked quota`, `python3 tests/integration/native_quota_routing.py "$BIN"`, and `python3 tests/integration/quota_verify.py "$BIN"`.

## Task 3 · Routing, switchover and explain

**Files:** `src/named_routes.rs`, `src/route_policy.rs`, `src/route_cli.rs`, `docs/routing.md`, `tests/integration/intelligent_routing.py`, `tests/integration/fallback_walk.py` and `tests/integration/session_binding.py`.

- [ ] Add a preset matrix for an identified new session. Balanced keeps present ranking. Pace allowance protects a crossed floor and can pick an unknown fallback only when policy allows it. Exhaust in order keeps the first target while it can serve and moves after confirmed exhaustion. Exercise temporary 429, confirmed provider-limit evidence, retryable 5xx, authentication rejection, incompatible history, started streams and concurrency.
- [ ] Reuse the same policy for initial dispatch and ordered pre-output fallback. Classify live failures before consulting `switch_on`. Protect existing bindings and verify the no-identity order stays as before. Preserve existing behavior when all v2 policy fields are absent. Paid permission and provider budgets must still gate every attempt.
- [ ] Extend `rproxy route explain ROUTE` and `--json` with the resolved preset, policy scope, source pointers, provider/connection, projected allowance and fallback reason. Keep the existing JSON decision and candidates. Add golden assertions that verify the Smart and Genius example, plus effort and connection distinctions for matching model IDs. Compare forecast to the next dispatch with a fixed clock, identity, quota sample and session-store state. Repeated explains cannot start providers, claim reservations or advance Spread.
- [ ] Verify with `python3 tests/integration/intelligent_routing.py "$BIN"`, `python3 tests/integration/fallback_walk.py "$BIN"`, `python3 tests/integration/session_binding.py "$BIN"`, and the CLI's existing status/route forecast tests.

## Task 4 · Wizard and local editing

**Files:** `src/menu.rs`, `src/provider_setup.rs`, `src/config_cli.rs`, `src/main.rs`, `docs/providers.md`, `docs/routing.md`, and `tests/integration/policy_setup.py`.

- [ ] Add `rproxy policy setup [--dry-run]` and expose it in the interactive settings menu. Use the existing provider setup and settings writer. The steps are **Connection → Routing profile → Preset → Tier targets → Advanced → Review**. Allow skipping a step to edit a saved scope. Offer editing provider and connection rules separately and routing-profile, route or tier overrides from the profile editor.
- [ ] On Connection, offer Claude and ChatGPT through Meridian. Reuse existing login/account tooling and explicit account pins. Detect an existing toolkit setup and preview replacing all enabled toolkit-backed ChatGPT targets in the selected settings file. Verify the Meridian seat can serve every mapped model and supplies quota for that same seat. Detect old-path bound sessions and block the cutover until they finish or the user explicitly starts fresh. If any target cannot move, defer the cutover and keep the existing setup. Keep the old login for rollback. Let offline runs draft with saved connections and exact model IDs. Show verification status and require it before applying a toolkit cutover. Keep credentials out of the draft.
- [ ] Seed editable Genius, Smart, Responsive and Efficient tier mappings only within the selected profile. Keep existing route IDs unless the user explicitly renames one. Show inheritance badges or source text for edited fields. Review the diff, v2 upgrade, protocol changes, missing quota, account pin, affected routes and paid consent before apply. A precedence preview must identify which routes a provider or profile edit will change. On external edits, offer to reload and preview the revised draft. Do not retry apply using stale consent.
- [ ] Use a scripted wizard fixture to create a mixed profile from v1, reopen it to change a provider reserve, add a connection-specific quota rule, edit one tier, and inspect effective sources. Verify one save on success and unchanged bytes on cancel, dry run, invalid input and revision conflict. Test successful toolkit-to-Meridian cutover, rejected or incomplete seat verification, active bindings, model incompatibility for Claude Code/Codex, fallback-only unknown usage, offline drafts, and paid consent. Reuse the existing install commands for client registration after saving.
- [ ] Verify with `python3 tests/integration/policy_setup.py "$BIN"`, the existing provider setup fixtures, and smoke commands `rproxy settings validate` and `rproxy route explain mixed-smart --json` in a temporary profile.

## Task 5 · Menu bar forecast and quota groups

**Dependency:** integrate the existing menu bar dashboard work first. Keep native controls and legacy v1 status fallback.

**Files:** `src/status.rs`, the status dashboard and quota projection modules, `crates/rproxy-menu-bar/src/status.rs`, existing React quota/profile components and fixtures, `crates/rproxy-menu-bar/tests/status.rs`, and `tests/integration/status_usage.py`.

- [ ] Group quota by logical provider. Show **Claude** and **ChatGPT** once each even when both use Meridian. Keep independent or unverified accounts separate within their provider and deduplicate references to one verified allowance. For an existing toolkit installation, show the single ChatGPT provider with unavailable quota and a Meridian cutover note. No summing of percentages across accounts. Show quota status, reset time, and freshness. Support one default profile and multiple configured routing profiles. Use allowlisted or numbered names in passive status.
- [ ] Each route row shows preset or strategy, next identified-session forecast, provider, model and effort. Expand it to show alternatives and safe source labels such as **Provider default**, **Connection override**, **Profile override**, and **Route override**. The menu bar directs edits to the CLI wizard. Full editing and raw identifiers use a later separate settings editor contract. Keep history collapsed and stale predictions clearly labeled or omitted.
- [ ] Add fixture tests for single ChatGPT provider after cutover, shared seat references, separate accounts, unavailable legacy toolkit quota, old status payloads, stale snapshots, and route/provider overrides. Confirm polling does not contact upstream, move bound sessions or advance weighted state. Check headlessly with the detached candidate, including short panels, controls, keyboard disclosure and legacy CLI.
- [ ] Verify with `python3 tests/integration/status_usage.py "$BIN"`, `npm --prefix crates/rproxy-menu-bar/ui run build`, `cargo test --manifest-path crates/rproxy-menu-bar/Cargo.toml --locked`, and the headless controller candidate cycle against `"$BIN"`.

## Task 6 · Document, verify and stage rollout

- [ ] Run `task check -- --all` and `vibe-spec validate --strict`. Record fixture, packaged-app and account acceptance separately. Use the project verification guide for pinned clients and the packaged app workflow.
- [ ] Use a disposable configuration to verify packaged daemon/app compatibility and two-way version skew. With explicit live-account approval, check one pinned Claude and one pinned ChatGPT Meridian seat where available. Confirm that each pinned seat reporting quota serves inference and no toolkit-backed ChatGPT target remains after the wizard cutover. Keep secret values, account names and prompt history out of the verification record.
- [ ] Document the one-path cutover for existing toolkit installations and rollback to the saved settings and login. Keep removal of the legacy login behind the #46 verification gate. Native Claude and switching bound continuations remain separate work.
