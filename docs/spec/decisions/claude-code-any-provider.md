---
type: decision
updated: 2026-12-23
---

# Claude Code on any provider

**Decision:** Claude Code can use every provider behind a tier, including ChatGPT. rproxy translates between Anthropic Messages and OpenAI Responses when the chosen target speaks the other protocol. Same-protocol requests pass through unchanged.

**Why the bridge is ours:** Meridian supplies the accounts and quota, but answers a GPT model on `/v1/messages` with a 404 that points to Responses.

**Must carry:** system prompt, text and images, streaming events, tool definitions, parallel tool calls and results, stop reasons, token usage, errors and effort. Reasoning stays with the provider that produced it. A feature with no equivalent fails clearly and is never dropped silently.

**Risk:** Anthropic does not support Claude Code on non-Claude models. New Claude Code fields can break the bridge, so it has a pinned verified version and a contract test.

See [Meridian as subscription gateway](meridian-subscription-gateway.md) and [tech](../tech.md).
