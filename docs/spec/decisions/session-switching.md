---
type: decision
updated: 2026-12-23
---

# Session switching

**Decision:** the provider is chosen when a session starts. The session keeps it until that provider is exhausted for the session's model. It then moves only if its history is portable. A session counts as started once its first response begins. Low remaining usage affects new sessions, never running ones.

| Situation | Result |
|---|---|
| Provider healthy or tight | Stay |
| Provider exhausted, history portable | Move once, save the new binding, report the reason |
| Provider exhausted, history not portable | Return the limit error with the reset time and suggest a new session |
| Outage or exhaustion on the first request, before any output | Try the next target once if the history is portable, then bind to the one that answers |
| Outage in a running session, or after a stream started | Return the error, no move |
| Preference changed | New sessions only |

A request without a session identity is treated as a first request every time.

A session that stays put may carry provider-specific state such as encrypted reasoning. Portability is checked only for a move.

**Why:** switching loses the prompt cache and can break reasoning history.

**Instead of:** moving at a reserve threshold, which would trade cache for little gain.

See [product](../product.md) and [provider routing](../tech/provider-routing.md).
