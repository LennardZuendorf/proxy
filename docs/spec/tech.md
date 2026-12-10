---
type: hub
updated: 2026-12-10
---

# Tech

The existing TypeScript application supervises Headroom and configures OpenCode. The new Rust service sends Anthropic Messages over loopback HTTP to Meridian. At startup it reuses an existing service or launches the installed Meridian CLI, waits for its catalog and owns that child until shutdown. Meridian owns Claude sessions and upstream authentication.

Rig connects the two routes. For genius it sends native Anthropic Messages to Meridian. For chatgpt it sends streamed Responses to the ChatGPT subscription endpoint. OMP retains tool execution on both routes. On macOS, the gateway keeps its Rig login in Keychain.
