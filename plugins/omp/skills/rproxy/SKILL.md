---
name: rproxy
description: Inspect and configure rproxy aliases and providers.
---

Use `rproxy aliases` to inspect routes and `rproxy models` to inspect provider models. Connect Meridian interactively with `rproxy provider connect meridian`; credentials stay in the gateway.

When asked to map an unused tier, preview `rproxy alias set genius --primary meridian/opus --dry-run`, then run `rproxy alias set genius --primary meridian/opus`. Set a fallback with `rproxy alias set genius --fallback chatgpt/MODEL`, or remove it with `rproxy alias set genius --no-fallback`. Run `rproxy settings test genius` only when requested.

If the Meridian catalog is unreachable, say suggestions are unavailable and check `MERIDIAN_ADDR`. If the Meridian CLI is installed, start `meridian` in a second terminal and retry `rproxy provider connect meridian`. Offer manual mapping or skipping setup.

Reload the client after changing aliases. Before native installation in either client, remove only the old static `rproxy` provider block from its models configuration. Keep both plugin source directories in the checkout because OpenCode reads this shared skill.
