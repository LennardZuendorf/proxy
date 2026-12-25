---
type: question
updated: 2026-12-24
---

# Routing engine scope is wider than the spec

The user widened issue #37 on 2026-12-24. The [routing engine design](../../superpowers/specs/2026-12-24-routing-engine-design.md) follows the user. These rules need a strategy edit before the branch merges:

- [Plan](../plan.md): live usage for new sessions moves from milestone 2 to milestone 1. CLI editing (#39) and part of #46 ship with #37.
- [One routing engine](../decisions/one-routing-engine.md): add the `spread` mode, target weights and OpenRouter. "Identified sessions are bound in every mode" holds only after #51; until then `default` routes stay unbound.
- [Session switching](../decisions/session-switching.md): "try the next target once" becomes "try each remaining target once". Unidentified requests follow the target order in every mode.
- [Product](../product.md): the non-goal about spreading one provider's load across accounts stays. `spread` works between targets.
