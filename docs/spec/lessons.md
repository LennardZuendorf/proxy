---
updated: 2026-12-27
---

# Lessons

Rules learned from failures. Add one entry per lesson.

<!-- Format, one block per lesson: `### Title`, then `**Pattern:** what happened`, `**Rule:** what to do`, `**Tags:** one, two`, `**Date:** YYYY-MM-DD`. Add `**Pinned-by:** reason` to pin one. -->

### OpenCode merges static and runtime provider configuration

**Pattern:** A stale rproxy model in a sibling OpenCode config remained visible after runtime plugin registration.
**Rule:** When migrating an OpenCode provider to a plugin, check the merged file and inline configuration layers for overlapping entries before writing the registration.
**Tags:** opencode, clients, install
**Date:** 2026-12-11

### A bad catalog row can hide unrelated models

**Pattern:** A malformed or repeated model ID made a hosted provider catalog unavailable even when other rows were valid.
**Rule:** Validate the catalog container, skip invalid rows, and omit ambiguous IDs while retaining unrelated models.
**Tags:** routing, catalogs, hosted providers
**Date:** 2026-12-16

### A lookup error is different from a missing binding

**Pattern:** A transient lookup failure could send a continued smart session through default routing. OpenCode also retried the gateway conflict when a binding was missing.
**Rule:** Keep continuation intent while lookup is unavailable, let the daemon verify the binding, and treat its conflict as terminal. Check recovery in the same client session.
**Tags:** routing, sessions, opencode, omp
**Date:** 2026-12-16

### A background server inherits whoever started it

**Pattern:** A server started on demand by a client hook kept that client's environment, project folder and short PATH, and passed the client's gateway settings on to its own provider child. Tests with a clean environment passed.
**Rule:** When something other than the user can start a long-lived process, decide its environment, working folder and executable lookup explicitly, and test a start from inside each client.
**Tags:** daemon, clients, meridian
**Date:** 2026-12-27
