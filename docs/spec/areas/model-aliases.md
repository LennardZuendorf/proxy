---
type: area
updated: 2026-12-11
code:
  - src/settings.rs
  - src/routing.rs
  - src/provider_setup.rs
  - src/install.rs
  - src/connect.rs
  - src/meridian.rs
  - plugins/omp
  - plugins/opencode
---

# Model aliases and client integration

## Aliases and setup

A fresh configuration lists Ultra (`rproxy/ultra`), Genius (`rproxy/genius`), Responsive (`rproxy/responsive`), and Efficient (`rproxy/efficient`). These provider-neutral aliases start unmapped. The offline alias list includes unmapped entries. The router's model list, client pickers, and static Connect expose only mapped aliases.

`rproxy provider connect` and interactive plugin installation offer provider setup. Users can select a catalog model, enter an ID manually, add an alias, or skip mapping. During Meridian setup, rproxy suggests advertised Claude Fable, Opus, Sonnet, and Haiku models for Ultra, Genius, Responsive, and Efficient respectively. The wizard previews all staged changes and saves them together on confirmation.

## Settings and routing

The daemon, CLI, and menu share one validated JSON settings file. Each alias has an optional primary and, once mapped, at most one user-configured fallback. Setup saves the exact chosen provider and model ID. Catalog changes leave saved IDs intact. Existing alias tables remain authoritative, including empty tables, custom mappings, and legacy Meridian `auto` targets. The former `GENIUS_MODEL` and `CHATGPT_MODEL` variables no longer seed fresh settings.

Meridian owns Claude sessions and upstream authentication. For Meridian routes, the router uses an existing loopback service or starts the installed CLI, waits for its catalog, and owns that child until shutdown. On macOS, the router keeps its ChatGPT login in Keychain.

Meridian-only routes use native Anthropic Messages. Routes involving ChatGPT use Responses. Mixed-provider routes require self-contained history. Each request tries the primary first. A configured fallback is attempted at most once for eligible failures before streaming starts, when the request history can be reused.

## Client registration

`rproxy install omp` and `rproxy install opencode` register the bundled packages. Both clients also support native installation from the checkout, with `rproxy` on PATH. The packages expose the same `rproxy` configuration skill through OMP package skills and the OpenCode skill transform.

The OMP extension provider and OpenCode v2 server provider transform read the offline alias feed and register mapped aliases and their transports. Reloading the client refreshes those registrations. Route settings apply on the next request. Static Connect remains available for OMP, OpenCode v2, and Claude Code. Claude Code receives only Meridian-only routes. The client retains tool permissions and execution.

See [product](../product.md), [tech](../tech.md), and [design](../design.md).
