# OMP genius route

Select rproxy/genius in OMP and complete a tool-assisted conversation through a local Meridian instance. Ship a separate Rust executable alongside the current supervisor. One invocation starts the router and, if needed, the installed Meridian CLI. Bind both services to loopback. Wait for a valid catalog and exit on startup failure. Ctrl-C or SIGTERM releases any owned child. An independently started instance remains available.

Bind to loopback. Accept POST /v1/messages, map the exact genius model to the configured Meridian Opus model and stream the upstream response directly. Preserve the order of prompt and tool definitions, message content, cache directives, metadata.user_id, session and side-request headers. Let Meridian maintain continuity and OMP execute tools. Select the first advertised Opus by default. Allow an explicit GENIUS_MODEL override. Route no other alias. Surface upstream errors and disconnects without retrying a partially delivered turn.

Acceptance requires a read tool call in OMP, a matching tool result, and a continuing primary turn in Meridian's logs with no history replay. A new OMP session must start independently. A deterministic HTTP fixture covers the proxy contract separately from the live check.

Sources: [Meridian client setup](https://github.com/rynfar/meridian/blob/main/docs/agents.md#oh-my-pi), [session diagnostics](https://github.com/rynfar/meridian/blob/main/docs/configuration.md), [OMP model configuration](https://github.com/can1357/oh-my-pi/blob/main/docs/models.md).
