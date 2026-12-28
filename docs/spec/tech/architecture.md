---
type: tech
applies: "src/**/*.rs"
updated: 2026-12-28
---

# One router and two controls

The routing core and its loopback API ship together. Coding agents use the API to make LLM calls. The CLI configures and inspects the router. The macOS menu bar app shows status and controls the service. Its routing editor comes later.

## Running system today

```mermaid
flowchart LR
  subgraph App["Menu bar UI"]
    Tray["Native menu bar"] --> Controller["Status controller"]
    Panel["React panel"] <-->|"PanelView and actions via Tauri"| Controller
  end
  Controller -->|"status JSON and service commands"| CLI["rproxy CLI"]
  Clients["Coding clients"] -->|"discovery and startup"| CLI
  Clients -->|"Messages or Responses over loopback"| Server["Routing core and API"]
  CLI -->|"explain over loopback"| Server
  CLI -->|"service control and status"| Service["Local service and supervisor"]
  Service -->|"runs worker"| Server
  CLI -->|"read and save"| Settings[("Local settings")]
  Server -->|"read per request"| Settings
  Server -->|"forward and stream"| Providers["Meridian and direct providers"]
```

The CLI, supervisor and server are roles of the same Rust binary. The app runs separately. [Service control](../../../src/service.rs) uses a per-instance Unix socket on macOS and Linux. A running worker can still be waiting for quota. [Client integration](../areas/model-aliases.md) varies by host.

In [routing.rs](../../../src/routing.rs), the HTTP handler resolves the requested name. [named_routes.rs](../../../src/named_routes.rs) coordinates sessions, selection, spending checks, retries, provider calls and response formatting. [route_policy.rs](../../../src/route_policy.rs) already selects from candidates, cached observations, reservations and a supplied time. These responsibilities still share modules.

## Where the rules belong

Keep related decisions together in the existing Rust modules. For example, a user moves a target to the top of `smart`. The CLI shows the saved order. In `intelligent` mode a new session may still choose the second target if the first is low on allowance. A bound session can stay with the first.

| Question | Owner | Rule |
|---|---|---|
| What did the user configure? | [Settings](../../../src/settings.rs) | Validate routes and connections together. Save only if the file is unchanged. |
| What can this account serve? | [Provider runtime](../../../src/provider_runtime.rs) and [quota](../../../src/quota.rs) | Supply cached capabilities and usage. Quota for a different account counts as unknown. |
| Which target may answer? | [Route policy](../../../src/route_policy.rs) | Rank eligible targets. Dispatch and status currently share a spending check in `named_routes.rs`. The [refactoring plan](refactoring.md) moves that rule alongside ranking. |
| Can this session move? | [Sessions](../../../src/session_routes.rs) and [history portability](../../../src/portability.rs) | Keep selection and reservation together. A second session must see the first reservation. Make provider calls outside that lock. |
| How does the call reach the provider? | [API and dispatch](../../../src/named_routes.rs) | Decode the request, consult policy and session state, send the request and stream the answer. Never replay a started stream. |

A **target** pairs a connection with a model. A **binding** also preserves the identity and protocol needed to continue. A **recent route** describes an accepted request. Its display label can hide private model names, so it cannot identify a target for editing.

## Two supporting surfaces

- The CLI can edit settings offline. It asks the server for live decisions and formats the result as terminal output or JSON.
- The menu bar app uses the installed CLI. The native status item, Tauri controller and React panel are parts of this one surface. They own interaction state such as an action in progress or an unsaved draft.

## Why this split

Use [domain boundaries](https://martinfowler.com/bliki/BoundedContext.html) where meaning changes. A route, a session binding and a status row serve different purposes. The CLI and app share the same meaning of a route, so they share its rules.

[Rust modules](https://doc.rust-lang.org/stable/book/ch07-00-managing-growing-projects-with-packages-crates-and-modules.html) give us private implementation details and testable functions. The [library pattern](https://doc.rust-lang.org/stable/book/ch12-03-improving-error-handling-and-modularity.html) becomes worth revisiting if another Rust executable needs the router in process. Today the app calls the installed CLI. Keep this boundary and avoid a second management API.

See [provider routing](provider-routing.md) for a request, [surfaces](surfaces.md) for an edit and [tech](../tech.md) for decisions.
