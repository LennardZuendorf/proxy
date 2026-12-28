---
type: decision
updated: 2026-12-27
---

# Self-starting server

**Decision:** rproxy keeps its own server running. Every rproxy touchpoint, meaning a client plugin or hook, the menu bar app, or a CLI command that needs the server, first ensures it is up. Setup installs these triggers with the client. The user types no start command, and nothing registers with launchd, systemd or login items.

- **Start:** ensuring is idempotent and safe under concurrent callers. The caller waits until the server is ready or gets an actionable error.
- **Stay up:** a small detached supervisor restarts a crashed server with backoff and stops after repeated failures.
- **Stop:** an explicit stop is remembered. Automatic triggers respect it until the user starts the server again or the machine reboots.
- **Upgrade:** a trigger from a newer binary replaces an older idle server without cutting active streams. A server without a supervisor, from an earlier release, cannot say it is idle and needs one `rproxy stop` and `rproxy start`.
- **Credentials:** provider keys come from a stored source, so a start from Finder behaves like a start from a shell.

**Client triggers:** OMP, OpenCode and Pi use their plugin load, and check again before requests. Claude Code uses a `SessionStart` hook, which finishes before the first prompt is sent. Codex uses its provider auth command, which it runs and waits for before the first request.

**Limit:** a client without a trigger needs one earlier touchpoint after a reboot. That is a client wired by hand, or OMP or OpenCode set up with Connect rather than `rproxy install`.

See [product](../product.md) and [tech](../tech.md).
