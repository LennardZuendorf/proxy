---
type: hub
updated: 2026-12-18
---

# Tech

The local Rust service uses Rig to route native Anthropic Messages to Meridian and streamed Responses to the ChatGPT subscription endpoint. A per-instance Unix socket provides background process control on macOS and Linux.

See [model aliases and client integration](areas/model-aliases.md) for shared settings, exact model pins, provider lifecycle, and transport selection.

Releasing is a procedure with three artifacts and one human gate: see [release](areas/release.md).

See [provider routing](tech/provider-routing.md) for runtime catalogs, quota diagnostics, and named-route session bindings.
