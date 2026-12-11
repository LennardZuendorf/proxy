---
updated: 2026-12-11
---

# Lessons

Rules learned from failures. Add one entry per lesson.

<!-- Format, one block per lesson: `### Title`, then `**Pattern:** what happened`, `**Rule:** what to do`, `**Tags:** one, two`, `**Date:** YYYY-MM-DD`. Add `**Pinned-by:** reason` to pin one. -->

### OpenCode merges static and runtime provider configuration

**Pattern:** A stale rproxy model in a sibling OpenCode config remained visible after runtime plugin registration.
**Rule:** When migrating an OpenCode provider to a plugin, check the merged file and inline configuration layers for overlapping entries before writing the registration.
**Tags:** opencode, clients, install
**Date:** 2026-12-11
