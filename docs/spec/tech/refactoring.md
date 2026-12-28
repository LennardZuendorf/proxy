---
type: tech
applies: "src/**/*.rs"
updated: 2026-12-28
---

# Refactoring plan

Follow the [roadmap](../plan.md). Use [preparatory refactoring](https://martinfowler.com/articles/preparatory-refactoring-example.html) within the issue that needs it. Verify the existing behaviour before and after each move. Then test the new behaviour separately. No feature depends on a general cleanup.

## 1. Solid base · one move in #37, checked with #42

Dispatch and status already call the same function. The benefit is removing a dependency from status on the HTTP handler. This change has no user-visible effect and does not gate the release.

1. Establish a baseline with `cargo test --locked` and the [status](../../../tests/integration/status_usage.py) and [dispatch](../../../tests/integration/live_usage.py) suites against the same built binary. The [test script](../../../scripts/test.sh) resolves the binary path. Add only missing cases.
2. Move `check_spending`, `CreditRisk`, `Spending` and `Refusal` from [named_routes.rs](../../../src/named_routes.rs) to [route_policy.rs](../../../src/route_policy.rs). Keep crate visibility and the existing OpenRouter budget identifier. Update dispatch, [provider runtime](../../../src/provider_runtime.rs) and [status](../../../src/status/usage.rs) imports.
3. Leave provider reads, profile selection, dispatch retries, HTTP mapping and display text with their callers. Repeat the baseline and run [the usual checks](../../verification.md). Preserve both inference endpoints, settings, CLI output and status v1.

| Single-target fixture | Status | Dispatch |
|---|---|---|
| Cold Meridian GPT, paid use lacks route consent | Waiting for usage | 503, no upstream request |
| Same fixture with both consents | No wait for usage | Sends to the eligible GPT target |
| OpenRouter monthly budget spent | Blocked | 429, no upstream request |
| Configured budget cannot be verified | Waiting for usage | 503, no upstream request |

Use the same cached evidence for each comparison. Test a new request and a bound continuation for the budget cases. A status read must never trigger a provider call. If the results change, isolate the discrepancy before proceeding. Keep any behaviour fix separate from the move.

## 2. Smart routing · account evidence before session moves

**#46.** Move `native_reading` beside `NativeUsage` in the provider runtime. Keep its conversion shared by status and dispatch. Preserve stale display data separately from the evidence that permits a request. Check missing, stale, partial, mismatched and multiple profiles. Record a live quota read and inference on the same pinned profile for Claude and ChatGPT before retiring the built-in login.

**#51.** First isolate the current stay decision without changing it. [SessionRoutes](../../../src/session_routes.rs) rejects replacing a committed binding, and [failed first turns](provider-routing.md) have different rules. Add all-mode binding and exhaustion switching as explicit behaviour changes.

- Bind identified sessions in `default` as well. Preserve the main order for unidentified calls. Test resume, conflicting identity or protocol, and restart.
- For a bound turn, require confirmed model exhaustion, [portable history](../../../src/portability.rs) and a fresh spending check before one move. Stay on unknown quota, low reserves, outages and preference changes. Never replay a started stream.
- Serialize competing moves for one session. Reserve under the selection lock and call the provider outside it. Persist the accepted binding and reservation changes together before returning success. On rejection or save failure, preserve the prior binding and reconcile reservations. Test concurrent turns and restart after each failure. A failed save must never report a successful switch.

## 3. Every client, every project · reuse the router

**#54.** Keep the [protocol bridge](../decisions/claude-code-any-provider.md) in the API. Translate only when protocols differ. Reuse routing and sessions. Test tool IDs, errors and interrupted streams in [Claude Code](../../../tests/e2e/claude_code.py), then verify the live multi-turn tool loop.

**#57.** Add one settings resolver that returns effective values and their sources. Pass local project identity from the client session and [route explain](../../../src/route_cli.rs). Use the same resolver for both. Compare with identical inputs for a new session. Keep project paths local.

Share candidate validation and scoped paid-use detection between global and project CLI edits. [The current CLI](../../../src/config_cli.rs) compares global consent flags only. An override adding a paid target needs its own confirmation. Extend [CLI tests](../../../tests/integration/config_cli.py) for two roots, global fallback for an unknown project, reset followed by a global change, separate consent, concurrent writes and unchanged bindings.

## 4. Menu bar app · build one complete edit first

**#61.** Separate preview and apply from terminal prompts in [`Edit::finish`](../../../src/config_cli.rs). Keep advisory catalog lookups optional so offline edits still work. Start with one global target reorder through both the CLI and the [menu bar editor](surfaces.md). Use real editable IDs and keep display-only status data out of writes.

Extend the same operations to models, modes, reserves and project overrides. Check equivalent saved values and refusals, malformed JSON, unsupported versions, changed proposals, stale inherited values and a concurrent save. Polling must preserve a dirty draft. Verify with the packaged app and matching CLI.

Keep the [existing boundaries](architecture.md). Leave display helpers, directory layout and crate structure alone unless a feature needs them. See [tech](../tech.md) for the standing rules.
