---
type: decision
updated: 2026-12-23
---

# Project settings

**Decision:** a project is identified by its local root path. Its overrides live in rproxy's own configuration directory, never in the repository.

**Root:** the Git top-level directory, resolved through symlinks. A linked worktree uses its main checkout's root, so worktrees share settings. Outside Git, the client's working directory is the root.

**Precedence:** project route, then global route. A project can override a route's targets, mode and reserves. Anything unset inherits. An override that adds a paid target needs its own consent.

**Identity:** clients register the root with the session at start. Claude Code's `SessionStart` hook supplies the session ID and working directory. The path stays local and is never sent upstream. A session without a known project uses global settings.

**Consequence:** moving or renaming a checkout needs a relink, which the CLI and app offer.

**Why:** a cloned repository must not be able to change routing or spending.

See [product](../product.md) and [session switching](session-switching.md).
