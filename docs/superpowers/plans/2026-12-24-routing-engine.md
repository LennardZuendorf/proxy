# Routing Engine Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Put every model name on one routing engine with any number of targets, `intelligent` and `spread` modes, and live usage checks for five providers.

**Architecture:** The named-route path becomes the only path. Behaviour that only aliases have today moves into it first, then a version 1 settings type replaces aliases, with an in-memory loader for 0.3.0 files. Provider calls go through Rig; usage reads stay in background tasks that inference never waits for.

**Tech Stack:** Rust 1.97.1, axum 0.8, rig-core and rig-reqwest 0.47.2, Python 3 loopback suites.

**Spec:** [Routing engine design](../specs/2026-12-24-routing-engine-design.md)

## Global Constraints

- No new runtime dependencies. No change to `Cargo.lock` beyond the crate itself.
- Loading settings never writes. All writes go through `Snapshot::save`.
- Tests use loopback servers and `fixture-` credentials only. Never contact a live provider.
- No credentials, prompts or account IDs in settings, logs, errors or CLI output.
- Unknown usage is reported as unknown. Paid use needs `allow_paid` on the connection and on the route.
- `aliases --catalog` and `aliases --json` keep `schema_version: 1`.
- `docs/spec/**` and `docs/superpowers/**` are frozen during implementation.
- Every task ends with `./tests/lint.sh` and `cargo test --locked` passing. New Python suites are added to `tests/run.sh` and `.github/workflows/ci.yml`.

## Review Focus

1. A hand-written file with a typo or duplicate target: the error names the JSON path and the server keeps answering other routes. Pinned in Task 3.
2. Settings edited in an editor while a CLI write or migration runs: the write is refused and nothing is lost. Pinned in Task 4.
3. A provider returns 200 with a malformed or partial usage body: usage becomes unknown and routing continues. Pinned in Task 7.
4. The client disconnects during a fallback walk: no further target is called. Pinned in Task 1.
5. Every target is exhausted: one clear 429 with the earliest reset time, not a 503. Pinned in Task 2.

---

### Task 1: One set of fallback rules

**Files:** Create `src/portability.rs`, `tests/fallback_walk.py`. Modify `src/named_routes.rs`, `src/routing.rs`, `src/main.rs`.

**Interfaces:**
- Produces: `portability::portable(payload: &Map<String, Value>, same_provider: bool) -> bool`; `named_routes::retry_status(status: u16) -> bool`.

- [ ] **Step 1: Write failing unit tests** in `src/portability.rs`:
  - `responses_self_contained_history_moves`: string input, and a `function_call` or `custom_tool_call` with its output, give `true`.
  - `responses_bound_history_stays`: `previous_response_id`, `conversation`, `prompt`, `store: true`, `item_reference`, `reasoning` with non-null `encrypted_content`, or an output without its call give `false` for both values of `same_provider`.
  - `messages_tools_move_only_within_provider`: a `tool_use`, `tool_result` or `thinking` block gives `portable(p, true) == true` and `portable(p, false) == false`.
- [ ] **Step 2:** Run `cargo test --locked portability`. Expected: compile failure, module missing.
- [ ] **Step 3:** Implement `portable` and delete `named_routes::portable`, `routing::portable_history` and `routing::stored_history`. `retry_status` is true for 429, 500, 502, 503, 504 and 529. Replace the single replacement in `named_routes::inference` with a walk over the remaining eligible targets, each tried once, before any output. `NoFallback` responses and other 4xx end the walk. `pinned` never walks. Remove the up-front "requires portable history" 400.
- [ ] **Step 4: Write `tests/fallback_walk.py`** in the style of `tests/smart_quota_routing.py`, with three targets:
  - 503, 429, 200 gives 200 and three upstream calls in order.
  - 401 on the first target gives one call.
  - Encrypted reasoning with a 503 on the first target gives that 503 and one call.
  - Encrypted reasoning with a healthy first target gives 200.
  - The client closes while target 1 is held open, then target 1 answers 503: target 2 gets no call.
- [ ] **Step 5:** Run `python3 tests/fallback_walk.py target/debug/rproxy`, `python3 tests/settings_routing.py target/debug/rproxy` and `python3 tests/smart_quota_routing.py target/debug/rproxy`. Expected: all pass.
- [ ] **Step 6:** Commit `feat(routing): share one fallback rule set across routes`.

### Task 2: Choosing among n targets

**Files:** Modify `src/route_policy.rs`, `src/quota.rs`, `src/settings.rs` (mode and policy only), `src/named_routes.rs`.

**Interfaces:**
- Produces: `RouteMode::Spread`; `Classification::Paid`; `Window::Budget`; `Scope::Family(String)`; `PolicyValues.budget: f64` (default `1.0`); `Candidate.weight: u32`; `Candidate.reserve: Option<f64>`.
- Produces: `Spread` with `fn pick(&self, route: &str, pool: &[(usize, u32)]) -> Option<usize>` and `fn peek(&self, route: &str, pool: &[(usize, u32)]) -> Option<usize>`, held in `Proxy`.

- [ ] **Step 1: Write failing tests** in `src/route_policy.rs`:
  - `spread_follows_weights`: weights 3 and 1 over 8 picks give 6 and 2, never more than 3 in a row for the first.
  - `peek_does_not_advance`: two `peek` calls and the next `pick` return the same index.
  - `spread_pool_order`: healthy and unknown share the pool; tight is used only when both are absent; paid only after tight; exhausted never.
  - `paid_allowance`: 0% remaining with `PaidAllowed` is `Paid`. A `Window::Budget` bucket at 0%, or a hard block, is `Exhausted`.
  - `default_keeps_paid_in_order`: `[Paid, Healthy]` selects index 0 in `default` and index 1 in `intelligent`.
  - `target_reserve_overrides_mode`: 20% weekly remaining is healthy with the default reserve and tight with `reserve: Some(20.0)`.
  - `family_scope`: `Scope::Family("opus")` limits `opus` and `claude-opus-4-9`, not `claude-opuslike-9`.
- [ ] **Step 2:** Run `cargo test --locked route_policy`. Expected: compile failure.
- [ ] **Step 3:** Implement. `Spread` is smooth weighted round robin: add each weight to its counter, take the highest (first wins ties), subtract the pool's total. Reuse the family matching from `provider_setup::meridian_suggestions`.
- [ ] **Step 4:** In `named_routes`, apply the design's rule for unbound requests: skipping an exhausted first target needs `portable`, otherwise send to the first target. When every target is exhausted, return 429 with a `retry-after` header and the earliest reset time in the message. Extend `tests/smart_quota_routing.py` with both cases.
- [ ] **Step 5:** Run `cargo test --locked` and the suite. Expected: pass.
- [ ] **Step 6:** Commit `feat(routing): add spread mode, weights and paid classification`.

### Task 3: Version 1 settings and removal of the alias path

**Files:** Create `src/settings_v0.rs`, `tests/settings_v0_compat.py`. Modify `src/settings.rs`, `src/routing.rs`, `src/named_routes.rs`, `src/alias_cli.rs`, `src/menu.rs`, `src/provider_setup.rs`, `src/provider_runtime.rs`, `src/connect.rs`, `src/install/codex.rs`, `src/main.rs`.

**Interfaces:**
- Produces: `Settings { version: u32, mode, connections, routes }`; `RouteConfig { targets, saving, mode, policy, allow_paid }`; `RouteTarget { connection, model, effort, weight: u32, reserve: Option<f64> }`; `ConnectionProvider::Openrouter`; `Connection.monthly_budget_usd: Option<f64>`.
- Produces: `Snapshot { settings, legacy: Option<settings_v0::Settings>, .. }`; `Snapshot::save` returns an error naming `rproxy settings migrate` when `legacy` is set.
- Produces: `settings_v0::to_engine(&settings_v0::Settings) -> Settings` (keeps old names); `Settings::resolve(&self, name: &str) -> Option<(&str, &RouteConfig)>` (maps `ultra` to `genius` when no `ultra` route exists); `Settings::speaks_messages(&self, name: &str) -> bool`.

- [ ] **Step 1: Write failing tests** in `src/settings.rs` and `src/settings_v0.rs`:
  - `fresh_settings_have_four_unmapped_tiers`: names are `genius`, `smart`, `responsive`, `efficient`, each with empty `targets`.
  - `newer_version_is_explained`: `{"version": 2}` fails with `Settings version 2 was written by a newer rproxy. Upgrade rproxy to read it.`
  - `errors_name_the_json_path`: an unknown connection gives `routes.genius.targets[1].connection: unknown connection "router"`. Cover duplicate targets, weights 0 and 101, reserve 101, a budget of 0, a budget on `ollama-cloud`, and an empty custom route.
  - `alias_becomes_ordered_route`: primary `meridian/auto` and fallback `chatgpt/gpt` give two targets in that order and `mode: Some(Default)`, also when the saved global mode is `saving`.
  - `named_route_wins_and_saving_survives`, `generated_connection_names_avoid_conflicts`: an existing `meridian` connection of another provider gives `meridian-2`.
  - `messages_support`: Meridian Claude plus OpenRouter is `true`; any `gpt-*`, `chatgpt-*`, `codex*` or `o<digit>*` model on Meridian, or a `chatgpt` connection, is `false`. A 0.3.0 file keeps the old rule.
- [ ] **Step 2:** Run `cargo test --locked settings`. Expected: compile failure.
- [ ] **Step 3:** Implement the types, move the old ones to `settings_v0.rs`, and switch every consumer to routes. Delete `Alias`, `TargetEdit`, `routing::messages_alias` and the alias branch of `routing::inference`. `alias set` edits the first two targets and refuses a route with more. `aliases --json` lists routes with at most two native targets and no profile, effort or saving list.
- [ ] **Step 4:** `install codex` picks a route whose only target is a `chatgpt` connection or a Meridian GPT model, preferring the previous choice, then `genius`. Connect for Claude Code lists every route where `speaks_messages` is true.
- [ ] **Step 5: Write `tests/settings_v0_compat.py`:** a 0.3.0 file with an alias pair, a shadowed alias and a named route serves all names. The file's bytes are unchanged, startup logs a pending migration, and `aliases --catalog` matches a recorded 0.3.0 output. Then write a file with a bad route while the server runs: the response is a configuration error naming no secrets, and restoring the file restores service.
- [ ] **Step 6:** Run `./tests/run.sh` and `python3 tests/codex_profile.py target/debug/rproxy` if Codex is installed. Expected: pass. Update suites that assert the old default names.
- [ ] **Step 7:** Commit `feat(settings)!: move every model name onto routes`.

### Task 4: Migration

**Files:** Create `src/migrate.rs`, `tests/settings_migration.py`. Modify `src/menu.rs`, `src/service.rs`, `src/main.rs`.

**Interfaces:**
- Consumes: `settings_v0::to_engine`, `Snapshot`.
- Produces: `migrate::plan(old: &settings_v0::Settings) -> Result<Plan, Conflict>` with `Plan { settings: Settings, changes: Vec<Change> }`; `service::running() -> io::Result<bool>`.

- [ ] **Step 1: Write failing tests** in `src/migrate.rs`:
  - `renames_both_tiers_at_once`: `ultra=A, genius=B` gives `genius=A, smart=B`.
  - `unmapped_ultra_keeps_genius`: `genius=B` gives `genius=B, smart=B`.
  - `named_routes_rename_with_their_tier`; `existing_smart_conflicts`; `conflicting_named_routes_stop`.
  - `preview_lists_dropped_alias_api_change_and_client_pins`.
- [ ] **Step 2:** Run `cargo test --locked migrate`. Expected: compile failure.
- [ ] **Step 3:** Implement `rproxy settings migrate [--dry-run] [--yes]` in this order: plan, preview, confirm, check that every `key_env` the routes need is set, write `settings.v0.<unix seconds>.json` with `create_new`, stop a running server, save atomically, start it. On a failed save, start the server again on the old file. Without a terminal, require `--yes`.
- [ ] **Step 4: Write `tests/settings_migration.py`:**
  - `--dry-run` changes nothing. `--yes` leaves a backup equal to the original bytes, and a second run reports nothing to do.
  - A running server answers on the new names afterwards. A missing key refuses while the old server keeps running.
  - A file changed between preview and confirm is refused, with the file intact.
  - A read-only directory leaves the original file and a running server.
- [ ] **Step 5:** Run the suite and `python3 tests/background_control.py target/debug/rproxy`. Expected: pass.
- [ ] **Step 6:** Commit `feat(settings): migrate 0.3.0 settings with preview and backup`.

### Task 5: Sessions

**Files:** Modify `src/session_routes.rs`, `src/named_routes.rs`, `tests/session_binding_contract.py`, `tests/plugin_session_lifecycle.py`.

**Interfaces:**
- Produces: `Binding.held: bool` (serde default `true`; `false` records a target without holding the session); `SessionRoutes::observe(&self, key: &SessionKey, target: Target, now: u64) -> io::Result<()>`; `Identity { key: SessionKey, state: SessionState }` with `SessionState::{New, Continue, Implicit}`.

- [ ] **Step 1: Write failing tests:**
  - `observed_target_binds_after_mode_change`: observe on `default`, switch the route to `intelligent`, then `continue` uses the observed target and becomes held.
  - `observe_writes_only_on_change`: the same target twice within an hour writes the file once.
  - `old_store_loads_as_held`: a file without `held` loads with `true`.
  - In the Python contract: Claude Code's header binds on first use; the same session on two routes has two bindings; a deleted store rebinds without 409; Pi's headers behave the same; an rproxy session header wins over Claude Code's.
  - Two parallel requests on a saved Claude Code binding both reach the upstream before either is answered.
- [ ] **Step 2:** Run `cargo test --locked session_routes`. Expected: failure.
- [ ] **Step 3:** Implement. `Implicit` applies to `x-claude-code-session-id` (namespace `claude-code`) and to `x-rproxy-client: pi` without a state; its key includes the route name. The binding lookup reports `unmanaged` for an observed session on a `default` route and `bound` after the mode changes. Release the start guard before dispatch when the binding is already committed.
- [ ] **Step 4:** Run `cargo test --locked` and both suites. The lifecycle suite needs the pinned clients; if they are missing, report it as not run. Expected: pass.
- [ ] **Step 5:** Commit `feat(sessions): bind Claude Code and Pi and survive mode changes`.

### Task 6: Provider calls through Rig, and OpenRouter

**Files:** Create `src/rig_hosted.rs`, `tests/hosted_rig.py`. Modify `src/hosted.rs`, `src/provider_runtime.rs`, `src/named_routes.rs`, `src/provider_setup.rs`.

**Interfaces:**
- Produces: `HostedProvider::Openrouter`; `rig_hosted::encode(provider: HostedProvider, protocol: Protocol, key: &str, base: &str, body: Map<String, Value>) -> Result<http::Request<Bytes>, HostedError>`; `HostedConnection::accepts(&self, protocol: Protocol, body: &Value) -> Result<(), &'static str>`.

- [ ] **Step 1: Write failing tests** in `src/rig_hosted.rs`: for each of the three hosted providers and both protocols, encode a body with tools, `cache_control`, encrypted reasoning, unknown extra fields and `stream: true`, and assert that the parsed result equals the input JSON. Add `effort_keeps_other_reasoning_fields` for Responses and `effort_uses_output_config` for Messages.
- [ ] **Step 2:** Run `cargo test --locked rig_hosted`. Expected: compile failure.
- [ ] **Step 3:** Implement with `AnthropicConfig` and the `compatible` dialect as in `src/rig_meridian.rs`, and `Responses` with native input as in `src/chatgpt.rs`. If a provider cannot pass the equality test, keep its direct request and record the reason in a comment and in the commit body.
- [ ] **Step 4:** OpenRouter uses base `https://openrouter.ai/api`, paths `/v1/responses` and `/v1/messages`, catalog `/v1/models` (IDs in `data[].id`, tools from `supported_parameters`, APIs from `endpoints`) and default key `OPENROUTER_API_KEY`. Map 402 to exhausted for that target. Call `accepts` during eligibility, with the reason `content_unsupported`.
- [ ] **Step 5: Write `tests/hosted_rig.py`:** all three providers stream through the binary; OpenRouter without both `allow_paid` flags gets no call; a request with an image skips a target that cannot carry it; the key never appears in output.
- [ ] **Step 6:** Run it with `python3 tests/provider_catalog_cache.py target/debug/rproxy` and `python3 tests/quota_routing.py target/debug/rproxy`. Expected: pass.
- [ ] **Step 7:** Commit `feat(providers): send hosted calls through Rig and add OpenRouter`.

### Task 7: Live usage and budgets

**Files:** Create `src/openrouter.rs`, `src/meridian_usage.rs`, `tests/live_usage.py`. Modify `src/provider_runtime.rs`, `src/hosted.rs`, `src/meridian.rs`, `src/named_routes.rs`, `src/quota_identity.rs`.

**Interfaces:**
- Produces: `openrouter::normalize_key(value: &Value, monthly_budget: Option<f64>, now: SystemTime) -> Result<Observation, &'static str>`; `meridian_usage::parse(value: &Value, now: SystemTime) -> Result<Vec<ProfileUsage>, &'static str>` with `ProfileUsage { id: String, chatgpt: bool, on_credits: bool, observation: Observation }`; `ProviderRuntime::native_usage(&self, connection: &Connection, model: &str) -> NativeUsage` with `NativeUsage::{Known { profile, snapshot, on_credits }, Unknown(&'static str), ProfileRequired}`.

- [ ] **Step 1: Write failing tests:**
  - `openrouter_key_limit`: limit 10 and `limit_remaining` 4 give a budget bucket at 40%. `limit: null` with no monthly budget gives no bucket and the reason `no_budget`.
  - `openrouter_monthly_budget`: budget 20 and `usage_monthly` 25 give 0%.
  - `meridian_windows`: `utilization: 0.25` gives 75% remaining; `seven_day_opus` has `Scope::Family("opus")`; `resetsAt: null` stays fresh; an unknown window type is ignored; `stale`, `error` or empty windows are unavailable.
  - `meridian_types`: `type: "chatgpt"` serves GPT models only, every other profile Claude models only.
  - `malformed_usage_is_unknown`: `[]`, `{}`, a string percentage, `NaN` text and utilization 1.5 never panic and never read as healthy.
- [ ] **Step 2:** Run `cargo test --locked usage` and `cargo test --locked openrouter`. Expected: compile failure.
- [ ] **Step 3:** Implement. Remove the fixture-only gates on quota reads and keep the fixture loopback guard. One Meridian read serves every connection, through `Proxy::meridian` with its API key. Use the intervals from the design.
- [ ] **Step 4:** Apply the paid rules: a missing or stale reading with `monthly_budget_usd` excludes with `budget_unverified`; Ollama and Go without `allow_paid` need `included_only_confirmed` and a fresh reading above 0%; `servingOnCredits` is exhausted unless paid is allowed on both levels.
- [ ] **Step 5: Write `tests/live_usage.py`:** five loopback providers; `intelligent` avoids the nearly empty one; two Meridian profiles give `profile_required` in `intelligent` and keep working in `default`; a pinned profile sends its header; a Meridian that answers 404 yields unknown usage and the message `Update Meridian to 1.83.0 or newer to read usage.`; a hanging usage read does not delay inference by more than 200 ms.
- [ ] **Step 6:** Extend `rproxy quota verify CONNECTION --json` to all five providers, live and read-only. `--inference` stays fixture-only.
- [ ] **Step 7:** Run `./tests/run.sh`, `python3 tests/quota_identity.py target/debug/rproxy --fixture` and `python3 tests/native_quota_routing.py target/debug/rproxy`. Expected: pass.
- [ ] **Step 8:** Commit `feat(quota): read live usage and budgets for five providers`.

### Task 8: Commands

**Files:** Create `src/config_cli.rs`, `tests/config_cli.py`. Modify `src/route_cli.rs`, `src/menu.rs`, `src/quota_identity.rs`, `src/provider_setup.rs`, `src/named_routes.rs`, `src/main.rs`.

**Interfaces:**
- Consumes: `Snapshot`, `Settings`, `RouteTarget`.
- Produces: `config_cli::command(args: Vec<String>) -> Result<(), Box<dyn Error>>`; daemon endpoint `GET /internal/quota` returning `{"connections":[{"connection","provider","state","windows":[{"id","remaining_percent","resets_at","age_seconds"}]}]}`.

- [ ] **Step 1: Write failing tests** in `tests/config_cli.py`:
  - Build the design's example file with commands only and compare it with the hand-written JSON.
  - `openrouter/vendor/model:free` splits at the first slash.
  - Every write command with `--dry-run` leaves the bytes unchanged.
  - `--allow-paid` without a terminal fails and names `--confirm-paid`. For OpenRouter it also prints that the key's own limit is the hard cap.
  - Removing a connection in use fails and names the routes.
  - `route set genius --mode inherit` removes the mode. `mode intelligent --all` switches every route, and without a terminal or `--all` it only lists them.
  - `settings validate FILE` prints the JSON path and exits 1. Two parallel writes: one is refused.
  - A running server uses a changed route for the next new session.
- [ ] **Step 2:** Run it. Expected: usage error.
- [ ] **Step 3:** Implement the design's command list with the grammar shown there. Text output writes `unknown` and `stale` as words and says that changes apply to new sessions. `route explain` prints readable text without `--json`. The setup wizard writes routes and suggests Fable, Opus, Sonnet and Haiku for Genius, Smart, Responsive and Efficient.
- [ ] **Step 4:** Run `tests/config_cli.py`, `tests/aliases_cli.py` and `tests/provider_setup.py --network`. Expected: pass.
- [ ] **Step 5:** Commit `feat(cli): edit connections, routes, targets and modes`.

### Task 9: Clients, documentation and the full gate

**Files:** Modify `README.md`, `plugins/omp/skills/rproxy/SKILL.md`, `examples/omp/models.yml`, `Cargo.toml` (`include`), `tests/client_plugins.py`, `tests/plugin_gateway.py`.

- [ ] **Step 1:** Rewrite the README's alias, named-route and quota sections around routes: a hand-written example, the same result with commands, the mode table, paid usage and budgets, and the migration. List each provider's live check as `not yet checked`. State that `genius` now means the former `ultra`, that fallback now tries every target, and how to check a provider with `quota verify`.
- [ ] **Step 2:** Update the shared skill and example to the new names and commands. Search `rg -i ultra` and leave only migration code, its tests and the migration text.
- [ ] **Step 3:** Run the README's JSON example through `rproxy settings validate` in `tests/config_cli.py`.
- [ ] **Step 4:** Run `./tests/lint.sh`, `./tests/run.sh`, `./tests/gateway.sh` and `./tests/secret-scan.sh`. Expected: pass, or a gateway arm reported as not run because a pinned client is missing.
- [ ] **Step 5:** Commit `docs: describe routes, modes, budgets and migration`.
