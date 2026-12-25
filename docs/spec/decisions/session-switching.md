---
type: decision
updated: 2026-12-25
---

# Session switching

**Decision:** a bound session keeps the provider and model that answered its first request. Its quota reserve applies when choosing a target for a new session. Exhaustion returns the limit error until the follow-up session switching work adds moves for portable history.

| Situation | Result |
|---|---|
| Provider healthy or tight | Stay |
| Provider exhausted in a bound session | Return the limit error |
| Retryable outage or exhaustion on an unbound request or the first turn, before any output | Outside `pinned`, try each remaining eligible target at most once in routing order where history is portable. When the request needs a binding, bind to the target that answers |
| Outage in a bound continuation or after output starts | Return the error and keep the target |
| Preference changed | Keep existing bindings. Unbound requests and new sessions use current settings |

Requests without a session identity follow the main target order in every mode. `default` also follows that order for identified requests until [all modes bind identified sessions](https://github.com/LennardZuendorf/proxy/issues/51).

A session that stays put may carry provider-specific state such as encrypted reasoning. Portability is checked only for a move. Once exhaustion-driven switching is available, a portable bound session can move, save the new binding and report the reason. A session with history that cannot move receives the limit error and can start over.

**Why:** switching loses the prompt cache and can break reasoning history.

**Instead of:** moving at a reserve threshold, which would trade cache for little gain.

See [product](../product.md) and [provider routing](../tech/provider-routing.md).
