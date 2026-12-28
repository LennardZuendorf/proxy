---
name: rproxy
description: Inspect and configure rproxy routes and connections.
---

Use `rproxy route list` and `rproxy connection list` to inspect the setup, `rproxy models` to see the models of Meridian and ChatGPT, and `rproxy quota` to see remaining usage. The tiers, strongest first, are `genius`, `smart`, `responsive` and `efficient`. Connect Meridian interactively with `rproxy provider connect meridian`; credentials stay in the gateway.

When asked to map an unused tier, add a connection if there is none with `rproxy connection add meridian meridian`. Preview `rproxy route set genius --target meridian/fable --dry-run`, then run it without `--dry-run`. Add a fallback with `rproxy route target add genius CONNECTION/MODEL`, or remove one with `rproxy route target remove genius 2`. Set how a route chooses with `rproxy route set genius --mode default`, `intelligent` or `spread`. Add `--help` to `rproxy route` or `rproxy connection` for all flags. Run `rproxy settings test genius` only when requested, because it sends a real request.

Use the numbers from `rproxy route show genius` to edit a target in place, even if it is the only one. Preview with `rproxy route target set genius 1 --reserve 20 --dry-run`. Supply only the requested flags from `--reserve`, `--weight` and `--effort`. Add `--saving` for the separate saving list. Explain the effect on running sessions before saving.

Never allow paid use (`--allow-paid`, `--confirm-paid`) or confirm `--included-only-confirmed` unless the user asks for exactly that. If a command says that the settings are in the 0.3.0 format, show the user `rproxy settings migrate --dry-run` and let them decide: the former `ultra` becomes `genius`, and the former `genius` becomes `smart`.

If the Meridian catalog is unreachable, say suggestions are unavailable and check `MERIDIAN_ADDR`. rproxy starts an installed Meridian itself; if it stays unreachable, run `meridian` to see why, then retry `rproxy provider connect meridian`. Offer manual mapping or skipping setup.

Reload the client after adding or removing a route. Before native installation in either client, remove only the old static `rproxy` provider block from its models configuration. Keep both plugin source directories in the checkout because OpenCode reads this shared skill.
