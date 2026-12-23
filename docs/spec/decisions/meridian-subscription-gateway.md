---
type: decision
updated: 2026-12-23
---

# Meridian as subscription gateway

**Decision:** Meridian serves both Claude and ChatGPT subscriptions. It owns sign-in, token renewal and account pools. rproxy chooses the provider, model and Meridian profile, and pins the profile with `x-meridian-profile`.

**Contract:** Meridian 1.83.0 is the first release that serves ChatGPT seats. `GET /v1/usage/quota/all` lists Claude and ChatGPT profiles with their usage windows. A pinned request runs on that profile or fails, so quota for a pinned profile describes the account that serves the request. Model-specific windows limit only their model. A missing, stale or failed read is unknown usage.

**Consequence:** rproxy's own ChatGPT login stays until the Meridian path passes a live check, then it is retired with a migration step. Ollama Cloud and OpenCode Go keep their direct connections.

**Why:** one source for accounts and usage replaces two sign-in paths and a separate Codex quota client.

**Limit:** Meridian answers GPT models on Responses only. See [Claude Code on any provider](claude-code-any-provider.md).

Sources: [ChatGPT subscriptions](https://github.com/rynfar/meridian/blob/main/docs/configuration.md#chatgpt-subscriptions), [profiles](https://github.com/rynfar/meridian/blob/main/docs/profiles.md), [monitoring](https://github.com/rynfar/meridian/blob/main/MONITORING.md). See [tech](../tech.md).
