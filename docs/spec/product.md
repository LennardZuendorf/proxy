---
type: hub
updated: 2026-12-25
---

# Product

**One-liner:** one local model router that sends every coding client to the right subscription, without the user watching usage limits.

## Story

A developer pays for several model subscriptions and works in several coding clients and repositories. Each client is wired to one provider, limits run out mid-week, and moving work means editing configuration. rproxy gives every client the same four model names and picks the provider behind them.

**User:** a developer on their own machine with two or more model subscriptions.

## Requirements

- **R1 Tiers:** four default names, Genius, Smart, Responsive and Efficient, work in every connected client. See [tier names](decisions/tier-names.md).
- **R2 Usage-aware routing:** a new session goes to a provider with room left, following the route's mode, order and reserves.
- **R3 Stable sessions:** a bound session keeps its provider until that provider is exhausted. See [session switching](decisions/session-switching.md).
- **R4 Any client, any provider:** Claude Code reaches ChatGPT models under the same names. See [Claude Code on any provider](decisions/claude-code-any-provider.md).
- **R5 Always available:** the server starts on first use and stays up. The user never starts it or registers a service. See [self-starting server](decisions/self-starting-server.md).
- **R6 Project preferences:** a local project can override the global routing. See [project settings](decisions/project-settings.md).
- **R7 Two equal controls:** everything in the menu bar app can also be done in the CLI, and routine routing changes need neither a file edit nor a restart.
- **R8 Explainable:** the user can see which provider served a session, why, and how much allowance remains.

## Principles

1. Unknown usage is shown as unknown, never as available.
2. Paid usage needs explicit consent. Routing never spends money on its own.
3. Changing a preference keeps existing session bindings. Unbound requests use current settings.
4. A cloned repository cannot change routing or spending.
5. Tools and permissions stay with the client.

## Non-goals

Choosing a tier by reading the prompt, team or remote hosting, and pooling accounts within a target. Meridian handles account pools. Spread mode distributes work across configured targets.

See [plan](plan.md) for milestones, [tech](tech.md) for architecture, [design](design.md) for interface rules and [model aliases](areas/model-aliases.md) for current client behaviour.
