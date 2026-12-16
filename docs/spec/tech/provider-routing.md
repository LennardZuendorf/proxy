---
type: tech
applies: src/**/*.rs
updated: 2026-12-16
code:
  - src/hosted.rs
  - src/named_routes.rs
  - src/provider_runtime.rs
  - src/quota.rs
  - src/session_routes.rs
---

# Provider routing

The daemon refreshes hosted capabilities and verified quota in background tasks. Inference and route explanations read cached data. Catalog refreshes retain valid exact model IDs and omit ambiguous duplicates. Quota stays scoped to the credential context that supplied it. Stale and unavailable quota are visible in route explanations. Live hosted paid dispatch requires connection and route opt-in.

Named routes can bind the client's namespace, session ID, alias, and protocol to a target. A new request can save a binding. A continuation requires a committed binding and keeps its target. The local binding lookup reports `bound`, `conflict`, `pending`, `unbound`, or `unmanaged` without refreshing provider data.

A fresh unpinned session can try one replacement after a qualifying rejection with portable history. The daemon saves the selected binding before returning success. A successful response or a later stream failure ends fallback eligibility.

See [Tech](../tech.md) and [model aliases and client integration](../areas/model-aliases.md).
