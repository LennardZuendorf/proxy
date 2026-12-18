---
type: area
updated: 2026-12-16
code:
  - src/settings.rs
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

A fresh configuration lists Ultra (`rproxy/ultra`), Genius (`rproxy/genius`), Responsive (`rproxy/responsive`), and Efficient (`rproxy/efficient`). These provider-neutral aliases start unmapped. The offline alias list includes unmapped entries. The router’s model list, client pickers, and static Connect expose mapped aliases and supported named routes.

`rproxy provider connect` and interactive plugin installation offer provider setup. Users can select a catalog model, enter an ID manually, add an alias, or skip mapping. During Meridian setup, rproxy suggests advertised Claude Fable, Opus, Sonnet, and Haiku models for Ultra, Genius, Responsive, and Efficient respectively. The wizard previews all staged changes and saves them together on confirmation.

## Settings and routing

The daemon, CLI, and menu share one validated JSON settings file. Each alias has an optional primary and, once mapped, at most one user-configured fallback. Setup saves the exact chosen provider and model ID. Catalog changes leave saved IDs intact. Existing alias tables remain authoritative, including empty tables, custom mappings, and legacy Meridian `auto` targets. The former `GENIUS_MODEL` and `CHATGPT_MODEL` variables no longer seed fresh settings.

Meridian owns Claude sessions and upstream authentication. For Meridian routes, the router uses an existing loopback service or starts the installed CLI, waits for its catalog, and owns that child until shutdown. On macOS, the router keeps its ChatGPT login in Keychain.

Meridian-only routes use native Anthropic Messages. Routes involving ChatGPT use Responses. Mixed-provider routes require self-contained history. Each request tries the primary first. A configured fallback is attempted at most once for eligible failures before streaming starts, when the request history can be reused.

## Client registration

`rproxy install omp`, `rproxy install opencode`, and `rproxy install pi` register the bundled clients. The Codex installer creates a dedicated Responses profile for an unshadowed legacy alias with a single ChatGPT primary. Codex CLI 0.178.0-alpha.5 is the verified host for that profile.

OMP, OpenCode, and Pi read `rproxy aliases --catalog` for selectable IDs and transports. A named route shadows a legacy alias of the same name. The original `rproxy aliases --json` feed remains available for legacy consumers. Reload the client to refresh discovery. Claude Code uses static Connect for Meridian Messages aliases.

OMP and OpenCode use the gateway binding lookup for qualified primary sessions. Fresh roots can send `new`, and bound sessions send `continue`. Copied forks use their own identity, and utility requests leave the primary binding alone. Pi supplies coding identity for qualifying requests. Tool execution and permissions stay with the client.

See [product](../product.md), [tech](../tech.md), and [design](../design.md).
