---
type: decision
updated: 2026-12-25
---

# One routing engine

**Decision:** tiers, custom aliases and named routes are one kind of object: a route with an ordered target list, an optional second list for saving mode, a mode, a reserve policy and optional target weights. The four tiers are routes that exist by default. The separate primary and fallback path is removed.

**Settings:** the file carries a schema version. An alias with a primary and a fallback migrates to a route with two targets in that order. A saved saving list is kept as it is. If an alias and a named route share an ID, the named route wins, as it does today. The migration preview shows the alias it drops, and the backup keeps it. The CLI edits connections, routes, modes and reserves. JSON editing stays possible but is never required.

**Mode:** a migrated alias gets an explicit `default` mode, so a saved global mode does not change it, and a saved Meridian `auto` model still resolves as before. Once live quota works, rproxy offers to switch the tiers to intelligent mode and changes nothing without a yes. Until [all modes bind identified sessions](https://github.com/LennardZuendorf/proxy/issues/51), `default` follows target order on each request. The other modes bind identified sessions, including Claude Code and Pi when they supply an identity.

**Weighted routing:** `spread` distributes new sessions across eligible targets using their configured weights. OpenRouter is a target provider. Its requests require paid consent on both the connection and the route, and a configured monthly budget must be verifiable and have room.

**Consequence:** unbound routes retain outage fallback on each request with portable history. Once a session is bound, outage fallback applies only to its first request, as [session switching](session-switching.md) defines.

**Why:** two paths mean the names users pick are the ones that miss quota and session logic.

**Instead of:** teaching the alias path about quota, which would duplicate the policy.

See [tech](../tech.md) and [tier names](tier-names.md).
