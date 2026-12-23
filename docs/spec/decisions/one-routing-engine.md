---
type: decision
updated: 2026-12-23
---

# One routing engine

**Decision:** tiers, custom aliases and named routes are one kind of object: a route with an ordered target list, an optional second list for saving mode, a mode and a reserve policy. The four tiers are routes that exist by default. The separate primary and fallback path is removed.

**Settings:** the file carries a schema version. An alias with a primary and a fallback migrates to a route with two targets in that order. A saved saving list is kept as it is. If an alias and a named route share an ID, the named route wins, as it does today. The migration preview shows the alias it drops, and the backup keeps it. The CLI edits connections, routes, modes and reserves. JSON editing stays possible but is never required.

**Mode:** a migrated alias gets an explicit `default` mode, so a saved global mode does not change it, and a saved Meridian `auto` model still resolves as before. Once live quota works, rproxy offers to switch the tiers to intelligent mode and changes nothing without a yes. Identified sessions are bound in every mode.

**Consequence:** today an alias can fall back on an outage at every request with reusable history. For identified sessions, outage fallback now applies to the first request only, as [session switching](session-switching.md) defines. The changelog says so.

**Why:** two paths mean the names users pick are the ones that miss quota and session logic.

**Instead of:** teaching the alias path about quota, which would duplicate the policy.

See [tech](../tech.md) and [tier names](tier-names.md).
