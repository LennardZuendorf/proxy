# Self-starting rproxy and Meridian: design

## Context

- **Serves:** R5 (always available), R7 (two equal controls).
- **Constrained-by:** self-starting-server (no launchd, systemd or login items), meridian-subscription-gateway.
- **Issue:** #40, which absorbed #41, #43 and #44. Status contract: #42.

## Why

A request to a stopped rproxy gets "connection refused". The user must run `rproxy start`,
and during setup must also run `meridian` in a second terminal.

## Observed (debug build at 6bb34cd, fake Meridian)

| Case | Result |
|---|---|
| Server stopped, client sends a request | Connection refused. Nothing starts |
| Plugin model feed (`aliases --catalog`) | Answers offline. Server stays stopped |
| `rproxy start`, then a request | 200. The daemon started Meridian itself |
| Owned Meridian killed | Next request restarts it |
| External Meridian killed | One 502, then restarted |
| Daemon killed with SIGKILL | Not restarted. Its Meridian child is orphaned |

Read from code: `provider connect`, `models` and `settings` only probe Meridian. They never start it.

## Goals

1. After `rproxy install <client>`, or Connect for Claude Code, the first prompt works with nothing started by hand, also after a reboot. Connect for OMP or OpenCode writes a static entry with no trigger.
2. Setup needs no `meridian` terminal.
3. A crash of the server or Meridian recovers without the user.
4. `rproxy stop` stays in effect until `rproxy start` or a reboot.

## Non-goals

`claude auth login` and `meridian profile add` stay manual. No service registration. Provider key storage (#40, was #44).

## Approaches

| | How | Trade-off |
|---|---|---|
| **A. Ensure from every touchpoint (recommended)** | Plugins, a Claude Code hook, a Codex trigger and CLI commands call one idempotent `rproxy ensure` | Follows the recorded decision. A client wired by hand has no trigger |
| B. Socket activation (launchd, systemd) | The OS listens on 8788 and starts rproxy on the first connection | True first-request start for any client. Reverses the self-starting-server decision |
| C. Supervisor only | Keep a started server alive | Fixes crashes, not the first start or a reboot |

A, plus the supervisor the decision already requires.

## Design

- **`rproxy ensure`:** returns at once when the server is ready; otherwise starts it and waits. Exit 0 when ready. Non-zero with one line on stderr when stopped on purpose or failed. Safe under concurrent callers (reuses the `start` operations lock).
- **Stop intent:** `rproxy stop` writes a marker beside the settings, holding the boot ID. A system may clean the socket folder. `ensure` obeys it. `start` and `restart` clear it. A marker from an earlier boot is ignored.
- **Plugins:** ensure at load and before each primary request (cheap when running). A failure warns and lets the request proceed.
- **Claude Code:** Connect adds a `SessionStart` hook running `rproxy ensure`, silent on stdout. On failure it exits 2, which shows the reason and still opens the session. Connect has no removal command today; removing the hook means restoring the previewed block by hand. Flagged below.
- **Codex:** check whether the provider auth command runs before the first request; record the answer in the decision.
- **Meridian at setup:** new control operation asks the daemon to ensure Meridian, so the daemon stays its only owner. `provider connect`, `models` and `settings` use it.
- **External Meridian gone:** before forwarding, check that something listens; if the connection is refused, start Meridian first. Nothing is sent twice.
- **Finding `meridian`:** when PATH lacks it (Finder start), search the Homebrew and npm global folders.
- **Supervisor:** `ensure` and `start` spawn a detached supervisor that spawns the daemon in its own process group, restarts it with backoff (1, 2, 4, 8, 16 s; give up after 5 failures in 10 minutes), and kills that group after a crash so no Meridian is orphaned. It answers the `S` report that `src/service/status.rs` already reads. Bare `rproxy` stays a foreground server.
- **Upgrade:** `ensure` from a newer version restarts an idle older server; a busy one finishes its streams first.

## Changes to recorded rules

The decision lists plugin *load* as the plugin trigger. This adds a check before each request. Record it in the decision.

## Open for the user

1. Approach A, or B (reverses a decision).
2. Is an `rproxy` command to remove the Claude Code hook wanted? #40 says removal restores the previous configuration.

## Shape changes

- `decisions/self-starting-server.md`: the plugin check before each request, the Codex result and the upgrade limit.
- `plan.md`: the self-starting server row.
