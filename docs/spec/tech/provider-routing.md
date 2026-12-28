---
type: tech
applies: src/**/*.rs
updated: 2026-12-28
code:
  - src/hosted.rs
  - src/named_routes.rs
  - src/provider_runtime.rs
  - src/quota.rs
  - src/session_routes.rs
  - src/route_policy.rs
  - src/routing.rs
  - src/portability.rs
---

# Provider routing

The daemon refreshes hosted capabilities and verified quota in background tasks. Inference and route explanations read cached data. Catalog refreshes retain valid exact model IDs and omit ambiguous duplicates. Quota stays scoped to the credential context that supplied it. Stale and unavailable quota are visible in route explanations. Live hosted paid dispatch requires connection and route opt-in.

## From a route to an answer

1. **Resolve.** Look up the tier or custom name in current settings. Check the protocol, client identity and any previous binding. A request without an identity uses the main target order in every mode.
2. **Choose.** For a new identified session, check capabilities and spending permission, then rank eligible targets using the mode, usage and existing reservations. For example, with 12% left and no reservations, an expected 10% session would leave 2%. That falls below a 5% reserve. In `intelligent` mode a healthy second target wins.
3. **Dispatch.** A session that needs a binding can reserve allowance provisionally. Before output, an unbound request or first turn outside `pinned` can try each remaining eligible target once after a retryable failure, subject to history portability. Never replay a started stream.
4. **Record.** On upstream acceptance, persist any required binding before returning success. Record the accepting target and reason in recent routes. A later stream error does not undo that acceptance.

`route explain` uses the same selector to preview a new session. It reads reservations and peeks at the next weighted turn without consuming it. It cannot predict a bound continuation. A preview never appears in recent routes.

## Session state today

- **Observed.** An unbound `default` request follows target order each turn. The server can remember the last answer to protect non-portable history. Switching back to `default` can preserve an existing held binding.
- **Provisional.** A competing start for the same identity waits. A definitive first-turn rejection releases the reservation. An ambiguous failure can retain it because the upstream may still be working. Once the attempt ends without an answer, the next request can choose again.
- **Bound.** An identified session outside `default` keeps the answering target. A low reserve, temporary outage or preference change cannot silently move it. Exhaustion currently returns a limit error. [Session switching](../decisions/session-switching.md) describes the planned exception for portable history.

The local binding lookup reports `bound`, `conflict`, `pending`, `unbound` or `unmanaged` without refreshing provider data. If the saved target leaves the route or loses eligibility, a client sending only a session ID can bind again. An explicit continuation fails when its binding is lost. A temporary outage does not invalidate the target. Hosted bindings survive a restart with the same credential and endpoint. Changing either requires a new binding.

See [session binding tests](../../../tests/integration/session_binding.py), [fallback tests](../../../tests/integration/fallback_walk.py) and the [domain map](architecture.md).

## Recorded live checks

Meridian with OMP, Messages: The Rig acceptance test ran on 2026-12-10 with OMP 19.4.11. OMP read a random marker. Meridian request 04ec8ba3 resumed checkpoint 56a769ab for the tool result. The next user turn b5fe5b3c resumed checkpoint 3a9008e8 and recalled the marker with zero tool calls. The control session 233b77f1 started a new lineage.

See [Tech](../tech.md) and [model aliases and client integration](../areas/model-aliases.md).
