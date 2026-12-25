---
type: tech
applies: src/**/*.rs
updated: 2026-12-25
code:
  - src/hosted.rs
  - src/named_routes.rs
  - src/provider_runtime.rs
  - src/quota.rs
  - src/session_routes.rs
---

# Provider routing

The daemon refreshes hosted capabilities and verified quota in background tasks. Inference and route explanations read cached data. Catalog refreshes retain valid exact model IDs and omit ambiguous duplicates. Quota stays scoped to the credential context that supplied it. Stale and unavailable quota are visible in route explanations. Live hosted paid dispatch requires connection and route opt-in.

Named routes can bind the client's namespace, session ID, alias, and protocol to a target. A new request can save a provisional binding. A continuation requires an existing binding and keeps its target, including while the binding is provisional. The local binding lookup reports `bound`, `conflict`, `pending`, `unbound`, or `unmanaged` without refreshing provider data. Hosted bindings retain their target across a daemon restart with the same provider credential and endpoint. Credential or endpoint changes require a new binding. A hosted binding created by an earlier draft with a process-local account ID requires a new session.

Before output, a first turn on an unpinned route can try each remaining eligible target once after a qualifying rejection, subject to history portability. An unidentified request follows the main target order. The daemon saves the selected binding before returning success. A definitive upstream rejection of a first turn releases its quota reservation. A later client request can continue on that same provisional target. A successful response or a later stream failure ends fallback eligibility.

## Recorded live checks

Meridian with OMP, Messages: The Rig acceptance test ran on 2026-12-10 with OMP 19.4.11. OMP read a random marker. Meridian request 04ec8ba3 resumed checkpoint 56a769ab for the tool result. The next user turn b5fe5b3c resumed checkpoint 3a9008e8 and recalled the marker with zero tool calls. The control session 233b77f1 started a new lineage.

See [Tech](../tech.md) and [model aliases and client integration](../areas/model-aliases.md).
