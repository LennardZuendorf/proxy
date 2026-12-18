---
updated: 2026-12-15
---

# rproxy menu bar for macOS

## Context

- Serves [Product](../../spec/product.md) by showing which provider and model served a local alias and why.
- Constrained-by [Design](../../spec/design.md) and [Tech](../../spec/tech.md). The router owns decisions and service control. Client configuration and tool execution stay untouched.

## Approach

Use Mesh’s native AppKit and Tauri setup. It supports the existing macOS interaction model and gives the accessory its own build and process. A CLI adapter keeps the production boundary at the router’s public commands and lets fixtures exercise the complete view.

## App

Build a standalone Rust crate at `crates/rproxy-menu-bar` with its own lockfile and Tauri v2 app bundle. Keep the root CLI build, release and daemon unchanged. Follow Mesh at e26ee4f. Set LSUIElement and accessory activation. Use objc2 on the main thread to retain an AppKit NSStatusItem with a template image derived from assets/brand/glyph.svg. Use the rproxy icon for the bundle.

Clicking the item toggles one local WebView anchored below the button. Clamp it to the active screen, scroll long lists and dismiss on Escape or focus loss. Show service state and observation age first, then recent alias → provider/model decisions newest first with a reason below each. Show quota freshness separately when supplied. Use text labels alongside color. Keep Start, Stop and Restart separate from Quit rproxy Menu Bar. Quit exits only the accessory. A lifecycle command already launched can finish after the accessory exits.

## Integration

Rust runs a resolved rproxy executable with fixed arguments off the UI thread. Refresh on open, periodically while visible and after actions. Search absolute PATH entries and /opt/homebrew/bin and /usr/local/bin. Skip relative entries. Inherit the same environment for reads and actions. Document that Finder can differ from a shell in PATH, absolute XDG_CONFIG_HOME, HOME and PROXY_ADDR, affecting the selected instance.

Bound status output and use a short read timeout. Lifecycle commands can wait up to 52 seconds for the operation lock and up to another 52 seconds for restart, plus socket I/O. Return pending feedback during the wait and keep the action slot busy until the child exits. Launch actions without inherited pipes and show concise errors based on exit status. Check freshness and action exclusivity again in Rust on every request. Discard reads started before a lifecycle action. Keep controls disabled until a read started after the action exits confirms the new state. Enable Start for confirmed stopped state and Stop and Restart for confirmed running state. Unknown or stale health disables mutations. A failed read yields unavailable status.

Version 0.2.0 accepts bare status only. Report unsupported JSON status as unavailable. The routing thread owns `rproxy status --json`. Keep the field mapping in the Rust status adapter. This provisional fixture contract illustrates version 1. Confirm names, units and exit codes with the producer before live integration.

```json
{
  "schema_version": 1,
  "observed_at_ms": 1800000000000,
  "service": {"state": "running"},
  "recent_routes": [
    {"alias": "genius", "provider": "meridian", "model": "example", "reason": "primary"}
  ],
  "quota": {"freshness": "fresh", "observed_at_ms": 1799999990000}
}
```

Use Unix milliseconds and show routes in producer order, newest first. Ignore extra fields and skip malformed optional entries. Missing routes get an empty state. Preserve producer quota states fresh, stale, unavailable and inapplicable. Show unrecognized service and quota states as Unknown. Missing quota supplies no freshness claim. Unsupported versions, invalid required fields and missing CLI get an unavailable state. Poll every five seconds while visible. Label observations stale once their age exceeds ten seconds. An observation dated in the future has unknown freshness. On read failure mark any retained snapshot as last known. A last-known quota value can never appear current. Never recompute route reasons or quota policy.

Build the panel in React and shadcn/ui. Bundle the local assets with Vite and load them under a restrictive content security policy. Limit IPC to the panel and expose only display data, panel controls, quit and fixed lifecycle actions mapped to `rproxy start`, `rproxy stop` and `rproxy restart`. Render values as text. Keep raw command output, credentials and arbitrary shell access outside the WebView.

## Verification

Run the independent app build and inspect the bundle and plist. Launch running, stale and offline previews with isolated fixtures and a controlled clock. Fixture mode bypasses CLI lookup and rejects lifecycle calls in Rust. Check anchoring, dismissal, status text, route reasons and quota labels. Test invalid versions, extra fields, stale transitions and missing data. Use a fake executable to verify action arguments, busy handling, errors, refresh and quit without touching the installed service. Document the independent build, preview commands and pending producer contract in the crate README.
