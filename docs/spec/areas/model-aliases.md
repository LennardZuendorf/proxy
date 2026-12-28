---
type: area
updated: 2026-12-28
code:
  - src/settings.rs
  - src/alias_cli.rs
  - src/install/codex.rs
  - src/routing.rs
  - src/provider_setup.rs
  - src/install.rs
  - src/connect.rs
  - src/meridian.rs
  - plugins/omp
  - plugins/opencode
  - plugins/pi
---

# Model aliases and client integration

## Aliases and setup

A fresh configuration has four unmapped [tiers](../decisions/tier-names.md) called `genius`, `smart`, `responsive` and `efficient`. The offline alias list includes unmapped entries. Clients see mapped names compatible with their protocol.

`rproxy provider connect` and interactive plugin installation offer provider setup. Users can select a catalog model, enter an ID manually, add an alias, or skip mapping. During Meridian setup, rproxy suggests advertised Claude Fable, Opus, Sonnet, and Haiku models for Genius, Smart, Responsive and Efficient respectively. The wizard previews all staged changes and saves them together on confirmation.

## Settings and routing

Tiers and custom names resolve through [one routing engine](../decisions/one-routing-engine.md). Each route has an ordered target list and can have a separate saving list. A target names a connection and model. Catalog refreshes leave saved IDs intact. `rproxy alias set` supports routes with at most two main targets. For longer lists use `rproxy route target add`, `set`, `remove` or `move`. Use `rproxy route set` for mode and reserves.

The terminal menu and CLI commands use the same local settings. The server reads the settings file per request. Legacy files retain their alias tables, including empty tables and Meridian `auto` targets. `GENIUS_MODEL` and `CHATGPT_MODEL` no longer seed fresh settings. A 0.3.0 file remains readable until the user confirms [migration](../../upgrade.md). The [macOS app](../tech/surfaces.md) currently reads status and controls the service.

Meridian manages Claude authentication and upstream sessions. rproxy owns the binding from the client session to a routing target. For Meridian routes, the router uses an existing loopback service or starts the installed CLI, waits for its catalog, and owns that child until shutdown. On macOS, the router keeps its ChatGPT login in Keychain.

With current settings, a route advertises Messages only when every target on both lists supports it. Direct ChatGPT and Meridian GPT targets require Responses. Unmigrated 0.3.0 routes use a provider check alone. They advertise Messages when all targets share one provider other than ChatGPT, even for Meridian GPT. Mixed providers require Responses until migration. The [Claude Code bridge](../decisions/claude-code-any-provider.md) is planned. [Provider routing](../tech/provider-routing.md) covers fallback and history portability.

## Client registration

`rproxy install omp`, `rproxy install opencode`, and `rproxy install pi` register the bundled clients. The Codex installer creates a dedicated Responses profile for a route with one ChatGPT target, either direct or via Meridian, and no saving list. Codex supplies no routing identity. The recorded profile check used Codex CLI 0.178.0-alpha.5.

OMP, OpenCode, and Pi read `rproxy aliases --catalog` for selectable IDs and transports. In a 0.3.0 file a named route shadows a legacy alias of the same name. The original `rproxy aliases --json` feed remains available for legacy consumers. Reload the client to refresh discovery. Claude Code uses Connect for Messages routes.

OMP and OpenCode use the gateway binding lookup for qualified primary sessions. Fresh roots can send `new`, and bound sessions send `continue`. Copied forks use their own identity, and utility requests leave the primary binding alone. Pi and Claude Code can supply an implicit session identity. Tool execution and permissions stay with the client.

Installed plugins, the Claude Code session hook and the Codex provider auth command trigger [automatic startup](../decisions/self-starting-server.md). Static OMP and OpenCode entries lack that trigger.

See [product](../product.md), [tech](../tech.md), and [design](../design.md).
