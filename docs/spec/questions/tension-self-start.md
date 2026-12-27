---
type: question
updated: 2026-12-27
---

# The self-starting server decision is behind the code

[The decision](../decisions/self-starting-server.md) needs these updates in strategy:

- Codex runs a provider's auth command and waits for it before the first request. The Codex check is no longer pending.
- OMP, OpenCode and Pi also ensure the server before gateway requests, not only when the plugin loads.
- An idle server is replaced by a newer release only when it has a supervisor. An older one needs one `rproxy stop` and `rproxy start`.

Still open against the decision: provider keys from a stored source ([#40](https://github.com/LennardZuendorf/proxy/issues/40)) and clean removal ([#82](https://github.com/LennardZuendorf/proxy/issues/82)).
