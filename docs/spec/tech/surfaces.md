---
type: tech
applies: "crates/rproxy-menu-bar/**"
updated: 2026-12-28
---

# CLI and menu bar UI

The [core](architecture.md) decides which changes and requests are valid. Each surface owns the rules of its interaction. For example, the service knows whether a failed worker can restart. The app knows whether its observation is still fresh enough to offer Start.

## Two surfaces today

The CLI includes the interactive terminal menu. The menu bar UI has three cooperating parts. Coding agents are [API clients](../areas/model-aliases.md) and keep control of tool execution.

| Surface or component | Owns | Handoff |
|---|---|---|
| CLI | Parse commands, guide setup, ask for confirmation, render text or JSON. [menu.rs](../../../src/menu.rs) is the interactive terminal menu. | [config_cli.rs](../../../src/config_cli.rs) edits local settings. [route_cli.rs](../../../src/route_cli.rs) asks the server for a forecast. |
| Menu bar · native shell | [Tray](../../../crates/rproxy-menu-bar/src/tray.rs) and [panel](../../../crates/rproxy-menu-bar/src/panel.rs) handle clicks, placement, focus and visibility. | Opening starts polling. Dismissing stops polling. Quitting the app leaves the service running. |
| Menu bar · controller | [Controller](../../../crates/rproxy-menu-bar/src/controller.rs) owns observations, pending actions and which controls are safe to offer. | The [CLI adapter](../../../crates/rproxy-menu-bar/src/cli.rs) runs fixed commands. The controller publishes a safe `PanelView` through Tauri. |
| Menu bar · React panel | [Service controls, recent routes and usage](../../../crates/rproxy-menu-bar/ui/src/main.tsx) own presentation, expansion, local times and feedback. | The WebView can subscribe, request a service action, dismiss or quit through [fixed permissions](../../../crates/rproxy-menu-bar/capabilities/rproxy-status.json). |

The app's [status parser](../../../crates/rproxy-menu-bar/src/status.rs) consumes version 1 of `rproxy status --json`. It also includes `labels.rs` and `quota_view.rs` from the server source tree by path. Keep that shared code limited to the public display contract. A private target can appear as “Private model” in this view.

### Status and control today

1. Opening the panel reads status. Polling is passive, even after an explicit stop. An unavailable read can leave labelled history visible. A new service observation cannot refresh an older quota sample.
2. On click the controller checks freshness and permissions again. It allows one pending action and discards reads invalidated by that action.
3. After the command exits, the controller reads status again, even if the user closed the panel. Command success alone cannot establish that the worker is running.

These behaviours are exercised in [controller tests](../../../crates/rproxy-menu-bar/src/controller.rs), [status JSON](../../../tests/integration/status_json.py) and [route history](../../../tests/integration/status_routes.py).

## When the editor arrives in milestone 4

Today `Edit::finish` mixes validation, paid-use detection, prompts and saving. [Snapshot::save](../../../src/settings.rs) catches a concurrent change since that command read the file. A user can also leave a draft open across many commands. The [app editor](https://github.com/LennardZuendorf/proxy/issues/61) needs to detect changes since the user opened the draft.

Keep the status panel working. Add a route editor alongside it, starting with one global target reorder. Separate project selection when the user can edit a project.

- **Status** owns the last observation, its age and pending service actions. It continues to work while an edit is open.
- **Project selection** owns the selected scope and relink flow. Configuration resolves the local project root and inheritance. Paths stay local and out of status.
- **Route editing** owns the draft, validation feedback, confirmation and conflict display. It needs editable identifiers because status masks names. Never reconstruct settings from status rows.

Reuse the CLI's settings rules for preview and apply. Leave terminal prompts in the CLI and form state in React. The app calls fixed commands through [Tauri capabilities](https://v2.tauri.app/security/capabilities/). The Rust adapter exchanges bounded, versioned JSON with the CLI. Reject malformed or unsupported messages and keep status usable if editing is unavailable. The WebView gets no shell or credential access. Keep the planned app startup trigger separate from passive status reads.

| Step | Editor or terminal | Shared operation |
|---|---|---|
| Load | Select a project and show inherited and overridden values. | Return editable values, their sources and a revision covering the settings used. |
| Edit | Keep a local draft of the target order for `smart`. Status polling leaves the draft alone. | Preview the effective change and its effect on sessions without writing. |
| Confirm | Ask separately for any new paid use. | Identify the exact change and scope that require consent. |
| Apply | Submit the intended change with the original revision and confirmation. | Recheck the revision, validation and consent before an atomic save. Reject a stale edit. |
| Conflict | Refresh the saved view and let the user review the draft against it. | Leave newer settings intact. A changed proposal needs its own consent. |
| Reset | Choose “Use global” for one field. | Remove that override so later global changes flow through. |

**Concurrent edits.** Use an [optimistic concurrency check](https://martinfowler.com/eaaCatalog/optimisticOfflineLock.html). A revision covers the project and the global values it inherits. Check it and publish the change under the same writer protection. One settings file can reuse the existing lock. With separate files, protect all relevant inputs through publication. A revision check followed by an independently locked write leaves a race.

**Parity check.** Open a project draft, change its inherited route in the CLI, then save the old draft. The write must fail without overwriting the CLI change. After refresh, applying the same valid edit from either surface must produce the same effective route and leave existing bindings intact.

See the [refactoring plan](refactoring.md), [tech](../tech.md), [design](../design.md) and [project settings](../decisions/project-settings.md).
