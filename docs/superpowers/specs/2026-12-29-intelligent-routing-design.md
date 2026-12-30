---
updated: 2026-12-29
---

# Intelligent routing policies and provider paths

## Scope

Build on the unified route engine and status v1. A route keeps its existing client-facing ID and ordered targets. A routing profile groups routes and supplies defaults. An existing Meridian account profile still selects an upstream account. An identified new coding session uses one resolved policy. Bound continuations and clients without a routing identity keep their current behavior. No project inheritance, new native Claude transport, or bound-session switchover is part of this feature.

The [settings schema](2026-12-29-intelligent-routing-settings-design.md) defines the wire shape and contains a complete example. The [implementation plan](../plans/2026-12-29-intelligent-routing.md) defines the delivery order.

## Provider, connection, and allowance

**Use Meridian for both Claude and ChatGPT in the new Intelligent setup.** Claude and ChatGPT remain separate model providers with separate policies and quotas. Meridian is the shared transport. The wizard uses a pinned Meridian Claude account and a pinned Meridian ChatGPT seat. The menu bar shows Claude and ChatGPT once each.

| Identity | Example | Used for |
| --- | --- | --- |
| Model provider | `chatgpt`, `claude` | Shared policy defaults and the top-level UI group |
| Connection | `gpt-seat`, `claude-work` | A route target, credential boundary and optional rule overrides |
| Allowance identity | Verified provider account and workspace plus the observed window | Cache, reservations, exhaustion and deduplicated quota |

Keep `connections.*.provider` as the transport ID for compatibility. A v2 connection may declare `model_provider` to constrain it to one logical provider. For Meridian, resolve the logical provider from the typed seat and the model's existing family mapping. `auto` remains Claude. Reject a known seat/model/provider mismatch. Use a pin wherever the new setup depends on matching usage and inference. Distinct verified accounts keep separate windows. Connections with a proven shared allowance share reservations. A connection without verified quota cannot use another account's readings. `quota_group` alone supplies no proof of shared identity.

The built-in toolkit login remains a compatibility path for existing configurations during the [#46 cutover](https://github.com/LennardZuendorf/proxy/issues/46). A v1-to-v2 conversion alone keeps old routes intact. The policy wizard offers a verified Meridian ChatGPT seat for the new setup and previews moving all enabled toolkit-backed ChatGPT targets in the selected settings file, preserving route IDs, models, effort, order and flags. If any target cannot move, stop and show the affected routes so the user can resolve them before saving. Once checks pass and the user confirms, switch the targets in one transaction. Keep the old login and settings backup available for rollback. The wizard does not add the toolkit path as a parallel fallback. Existing bound sessions follow the existing continuity checks. If a target is pinned to the old path, let it finish before cutting over or explicitly start a new session. [Meridian seat and quota documentation](https://github.com/rynfar/meridian/blob/main/docs/configuration.md#chatgpt-subscriptions)

## Resolve once for each route decision

1. **Route-level selection.** Resolve one selection policy for an Intelligent route. Start with Balanced, then expand the profile's preset and apply its explicit selection fields. If the route names a preset, replace the inherited selection block with that preset before applying the route's explicit fields. A route without a preset inherits the profile's selection field by field. The preset never overwrites account quota rules.
2. **Target allowance and uncertainty rules.** Resolve each target separately in the following order, from lowest to highest priority. Apply only fields present in a layer. Scope maps match the logical provider or connection ID.
3. **Dispatch eligibility.** Apply model/protocol compatibility, account identity, hard limits, and existing paid-use checks on the effective target. A policy patch cannot change any of those checks. Pass the same resolved route, target values, and source data to dispatch, explain, and the menu bar forecast.

| Priority | Allowance policy layer |
| --- | --- |
| 1 | Existing route reserve baseline |
| 2 | Global `provider_policies[model_provider]` |
| 3 | `connections[id].quota_policy` |
| 4 | Routing profile overrides, in order provider, connection |
| 5 | Route overrides, in order provider, connection |

Existing per-target numeric `reserve` stays the compatibility override for all applicable windows on that target. Apply it after the table **only where no new reserve rule supplies that window**. This preserves current behavior for untouched windows and makes a new explicit weekly or five-hour rule win. Document this precedence in migration previews. Keep existing session-usage estimates in `routes.*.policy` and show their origins independently of reserve rules. Routing profile membership is valid in every mode. Activate configurable selection and allowance rules only when the effective mode is `intelligent`. The wizard derives this mode for newly created quota-aware routes and reports inactive settings on existing routes in another mode. It asks before changing their mode.

Omit a field to inherit it. A reserve object is replaced as a unit for its window. Use a fixed reserve of zero to explicitly disable a soft floor for that window. Trigger arrays replace the inherited list. Scope specificity applies within a layer, then the higher scope wins. For example, a route provider override beats a profile connection override for the same field. Preserve sources as typed scope plus JSON Pointer. Reject invalid references and duplicate JSON keys using the existing path-based diagnostics. Never echo connection secrets or raw upstream errors.

## Built-in presets

| User label | ID | Selection | Reserve handling | First-turn retry triggers |
| --- | --- | --- | --- | --- |
| Balanced | `balanced` | Quota-ranked. Healthy, tight, unknown, then eligible paid targets, in configured order within each class | Soft. Prefer healthy allowance and permit tight targets | Confirmed exhaustion, rate limit, retryable outage |
| Pace allowance | `pace_allowance` | Quota-ranked among available targets, then explicitly allowed fallback-only unknown targets | Protect. Exclude a target that would cross an effective reserve | Confirmed exhaustion, rate limit, retryable outage |
| Exhaust in order | `exhaust_in_order` | First available target in the user's list, ignoring soft reserve signals | Ignore. Provider limits, paid consent and hard budgets still apply | Confirmed exhaustion |

Explicit selection fields are `strategy`, `reserve_behavior`, and `switch_on`. Account rules include `unknown_quota` and `stale_quota`, each with `allow`, `fallback_only` or `exclude`. Stale observations retain their display value but do not supply a current amount or a confirmed exhaustion event. For explicitly configured v2 profiles, the default is `allow` for unknown and `fallback_only` for stale. The v0/v1 compatibility path retains current behavior, including the existing ordering of tight before unknown. A route with no v2 selection or allowance fields uses that compatibility path even after migration. Run the chosen strategy among normally eligible included targets first, then eligible `fallback_only` targets, then targets that may use paid capacity. Hard limits and protected floors take precedence over uncertainty rules. If one current applicable window crosses a protected floor, the target is excluded even when another window has unknown quota. For multiple uncertain applicable windows, use the most restrictive configured outcome.

Evaluate fixed reserve rules in percentage points of total window allowance. For `per_day_remaining`, multiply the configured percentage points per day by fractional days until the future reset using UTC duration, and clamp to 100. Subtract the sum of relevant pending reservations and the expected session usage from observed remaining allowance. If the projected value is below the effective floor, the target crosses the reserve. Equality is eligible. Evaluate every applicable account-wide and model-family window independently. Missing reset, expired readings, unverified identity and windows that cannot produce a percentage use the configured uncertainty behavior. An explicit `min_percent` may establish a floor and `max_percent` a cap for the time-based curve. Reject a minimum above the maximum.

Example with 2.5 days left, 28% weekly allowance, 2 points reserved and a 5-point estimate. The projected 21% crosses Smart's 25% weekly floor. If the verified Meridian ChatGPT seat has room, Pace allowance picks it after excluding Claude. An unknown reading is governed by the ChatGPT uncertainty rule. Genius's route override of 5 points per day yields a 12.5% floor and permits Claude. If all allowed targets remain excluded, return an explainable no-target result.

An already-confirmed exhausted or incompatible candidate is ineligible when selecting a new session. `switch_on` controls whether a failure **after an attempt and before output** can advance to an eligible alternative. A 429 without identified allowance evidence is a rate limit and does not prove exhaustion. A retryable outage is an eligible transport failure or retryable 5xx under existing classification. Preserve history portability checks, one attempt per eligible target, and the ban on replaying a started stream. Bound continuations and clients without an identity retain existing semantics. Label the forecast accordingly.

## Explain, setup and UI contract

**Explain.** Extend the existing text and JSON outputs additively. Keep the existing top-level `decision` and `candidates`. Add `policy_context` with `scope: "new_identified_session"`, the routing profile ID, the preset ID and per-field values and sources. Add each candidate's logical provider, connection, and allowance windows with recorded remaining, reset, reservations, estimated use, effective floor, projection, eligibility and source. Paths refer to settings or built-in preset IDs. Include profile/account verification state and a reason when quota is missing. Text shows the selected target, the limiting window and the setting that supplied the decisive policy. A read uses cached data and peeks at policy state without consuming quota, replaying a request or advancing Spread.

Example text for Smart with the values above and a healthy ChatGPT seat:

```text
Next identified session: ChatGPT · GPT-6.2 Sol
Mixed uses Pace allowance [routing_profiles.mixed.preset]
Claude: weekly 28% − 2 pp reserved − 5 pp estimated = 21%
  Reserve 25% (10 pp/day × 2.5 days) [provider_policies.claude.reserves.weekly]
  Skipped: weekly reserve would be crossed
ChatGPT: healthy · quota verified for the pinned seat
```

The additive JSON carries structured values and origins. A preset-derived value names both the path that chose the preset and the preset rule it expanded.

```json
{
  "policy_context": {
    "scope": "new_identified_session",
    "routing_profile": "mixed",
    "preset": "pace_allowance",
    "selection": {
      "reserve_behavior": {
        "value": "protect",
        "source": {
          "scope": "profile",
          "path": "/routing_profiles/mixed/preset",
          "preset": "pace_allowance"
        }
      }
    }
  },
  "candidates": [
    {
      "connection": "claude-work",
      "model_provider": "claude",
      "reserve_windows": [
        {
          "window": "weekly",
          "remaining_percent": 28,
          "reserved_percent": 2,
          "expected_percent": 5,
          "projected_percent": 21,
          "floor_percent": 25,
          "crossed": true,
          "rule": {
            "value": { "kind": "per_day_remaining", "percent_per_day": 10 },
            "source": {
              "scope": "provider",
              "path": "/provider_policies/claude/reserves/weekly"
            }
          }
        }
      ]
    }
  ]
}
```

**CLI wizard.** Add `rproxy policy setup` with a Routing policies entry in `rproxy settings`. Share the provider discovery and connection selection steps with the existing provider setup. Let users choose or add a connection, review its account pin and quota status, create a routing profile or select an existing one, choose a preset, map the four tiers, and preview the changes. An Advanced section edits provider, account, profile and route settings with explicit Inherit controls and an effective policy preview. Preserve unrelated routes and CLI profiles. Show protocol compatibility before saving. Login, quota verification and any live inference test remain separate explicit actions. The final review shows the proposed diff, preset, affected routes, v2 migration/backup and any required paid-use confirmation. Cancel and dry run never publish changes. Offline setup can use saved connection IDs and explicit model IDs.

**Menu bar.** Use the dashboard branch as the baseline. Show quota first with one parent per logical provider. Show Claude and ChatGPT separately even though they both use Meridian. Show each verified allowance once and keep independent accounts separate. If the settings still use the legacy toolkit login, show ChatGPT once with unavailable quota and a note that a verified Meridian seat is needed for measured allowance. Keep provider defaults and connection overrides distinguishable in expandable details. Show configured routing profiles below, with the preset, tier, predicted provider, model and effort, and expandable reason and reserve provenance. Label forecasts as applying to the next identified coding session. Keep historical routing collapsed. Retain the last-known and offline states from the current panel.

The regular status payload stays bounded, passive and safe for display. It uses public labels and opaque local ordinals. Keep arbitrary profile names, connection IDs and JSON Pointers out of status v1. The local CLI can show them after validation. If the app exposes named profile editing later, use the separate bounded editor contract in [#61](https://github.com/LennardZuendorf/proxy/issues/61) for names, drafts and apply. For this delivery, the menu bar shows the policy and directs users to the CLI wizard for changes.
