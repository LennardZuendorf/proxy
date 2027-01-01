---
type: hub
updated: 2027-01-01
---

# Design

## Menu bar layout

The macOS accessories share a 416 pt preferred width. Fit the height to the content and the active display. Keep the header and footer visible while the grouped body scrolls. On unusually short screens every control must remain reachable. Use 12 px horizontal insets, 8 px between cards, a 17 px title, 13 px body, 12 px secondary text and controls at least 32 px high.

Use the shadcn/ui Base UI preset (base-nova) for shared buttons and accordions. Use a 22 pt monochrome menu bar template and a 34 px header tile. Compare the painted edges and weight of the normal templates at 1× and 2×. Place source and freshness beneath the title and the outcome at the right. Reserve green for current success. Keep focus, scroll position and expanded rows stable during refresh. Escape dismisses the panel and returns keyboard focus to the menu bar. Quitting exits only the accessory.

Use **rproxy** and **Quit rproxy**. Keep service lifecycle actions separate from quitting. A stale or last-known running observation must remain visibly historical.

## Clients

Connected clients list the mapped tiers and custom routes under the rproxy provider. An unmapped tier stays hidden in clients and visible in the CLI and app. The client owns tool permissions and execution. Preserve streaming, request identity, tool IDs and provider errors.

See [model aliases and client integration](areas/model-aliases.md) for registration and session identity.

## CLI and menu bar app

The [surface responsibilities](tech/surfaces.md) distinguish the current status panel from the planned editor. Keep three answers distinct in both interfaces.

- **Saved settings** show the configured order and mode.
- **Next session** previews what the current conditions would allow.
- **Recent routes** show which target actually accepted a request. A later settings change leaves this history intact.

1. Use the same words in both: tier, provider, mode, project, session.
2. Show a decision as tier, then provider and model, then the reason.
3. Show remaining allowance with its window, reset time and age. Label unknown and stale values in words, not colour alone.
4. Show whether a value is global or set for this project, and offer a way back to the global value.
5. State when a change applies. Reordering targets preserves a binding. An unbound request can see the change on its next turn. If a target is removed or loses eligibility, explain [when a session can choose again](tech/provider-routing.md#session-state-today).
6. Turning on paid usage is a separate, confirmed action.
7. The menu bar app opens on status. Settings are one step away, and routine changes never need a terminal.
8. Errors say what happened and the next step. They never show credentials or raw provider output.

See [product](product.md) for requirements and [project settings](decisions/project-settings.md) for precedence.
