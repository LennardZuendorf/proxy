import { useId, useState } from "react"

import { Accordion, AccordionContent, AccordionItem, AccordionTrigger } from "@/components/ui/accordion"
import { Card } from "@/components/ui/card"
import { percent, providerLabel, targetProviderLabel, windowLabels } from "@/labels"
import type { ModelTarget, PanelView, RoutingProfile } from "@/status"
import "./profiles.css"

const profileLabels: Record<string, string> = {
  mixed: "Mixed",
  "claude-only": "Claude Only",
  "chatgpt-only": "ChatGPT Only",
  default: "Default",
}

const presetLabels = {
  balanced: "Balanced",
  pace_allowance: "Pace allowance",
  exhaust_in_order: "Exhaust in order",
}

const sourceLabels = {
  default: "Built-in default",
  provider: "Provider default",
  connection: "Connection override",
  profile: "Profile override",
  route: "Route override",
  target: "Target override",
  unknown: "Source unavailable",
}

const forecastReasons = {
  healthy: "Quota is above the reserve.",
  reserve_protected: "A preferred target would cross its reserve.",
  tight: "Quota is close to its reserve.",
  quota_unknown: "Quota is unknown.",
  ordered: "Selected in the configured order.",
  pinned: "Route is pinned to this model.",
  weighted: "Selected by route weights.",
  exhausted: "The allowance is exhausted.",
  unavailable: "No eligible target is currently available.",
  unknown: "Reason unavailable.",
}

function profileLabel({ name, ordinal }: RoutingProfile) {
  return name === "custom" ? `Profile ${ordinal}` : profileLabels[name] ?? "Routing profile"
}

function profileKey({ name, ordinal }: RoutingProfile) {
  return ordinal === undefined ? name : `${name}-${ordinal}`
}

function titleCase(value: string) {
  return value.charAt(0).toUpperCase() + value.slice(1)
}

function modelLabel({ model, effort }: ModelTarget) {
  return effort ? `${model} · ${titleCase(effort)}` : model
}

function TierRoute({
  route: { tier, mode, next, targets, next_position, forecast_stale, ordinal, preset, preset_source, forecast_reason, reserve },
  forecastAvailable,
}: {
  route: RoutingProfile["routes"][number]
  forecastAvailable: boolean
}) {
  const forecast = forecastAvailable ? next : null
  const displayMatches = forecast
    ? targets.filter(({ provider, model, effort }) =>
        provider === forecast.provider && model === forecast.model && effort === forecast.effort,
      )
    : []
  const selectedTarget = forecast
    ? next_position ?? (displayMatches.length === 1 ? targets.indexOf(displayMatches[0]) : -1)
    : -1
  const alternatives = targets.filter((_, index) => index !== selectedTarget)
  const tierLabel = tier === "custom" ? `Route ${ordinal}` : titleCase(tier)
  const presetLabel = preset ? presetLabels[preset] : undefined

  return (
    <AccordionItem value={tierLabel} data-panel-item={`tier:${tier}:${ordinal ?? ""}`}>
      <AccordionTrigger className="row profile-route">
        <span className="profile-route-summary">
          <span>
            <strong>{tierLabel}</strong>
            <small>{presetLabel ?? titleCase(mode)}</small>
          </span>
          {forecast ? (
            <span>
              <span>{modelLabel(forecast)}</span>
              <small>
                {targetProviderLabel(forecast.provider, forecast.model)}
                {forecast_stale && <span className="warning"> · Stale quota</span>}
              </small>
            </span>
          ) : (
            <small>Forecast unavailable</small>
          )}
        </span>
      </AccordionTrigger>
      <AccordionContent className="details">
        {presetLabel && preset_source && <p>{presetLabel} · {sourceLabels[preset_source]}</p>}
        {forecastAvailable && forecast_reason && <p>{forecastReasons[forecast_reason]}</p>}
        {forecastAvailable && reserve && (
          <p>
            {providerLabel(reserve.provider)} · {windowLabels[reserve.window]} reserve {percent(reserve.floor_percent)}
            {", "}{percent(reserve.projected_percent)} projected · {sourceLabels[reserve.source]}
          </p>
        )}
        {alternatives.length ? (
          <>
            <p>{selectedTarget >= 0 ? "Configured alternatives" : "Configured targets"}</p>
            <ul>
              {alternatives.map((target, index) => (
                <li key={index}>{modelLabel(target)} · {targetProviderLabel(target.provider, target.model)}</li>
              ))}
            </ul>
          </>
        ) : (
          <p>{selectedTarget >= 0 ? "Single configured target" : "No configured targets"}</p>
        )}
      </AccordionContent>
    </AccordionItem>
  )
}

export function ProfileRoutes({ view }: { view: PanelView }) {
  const headingId = useId()
  const pickerName = useId()
  const profiles = view.dashboard?.profiles
  const fallback = profiles?.find(({ name }) => name === "mixed") ?? profiles?.[0]
  const [selectedKey, setSelectedKey] = useState(() => fallback && profileKey(fallback))
  const selected = profiles?.find((profile) => profileKey(profile) === selectedKey) ?? fallback
  const key = selected && profileKey(selected)
  if (key && selectedKey !== key) setSelectedKey(key)

  const forecastAvailable = view.service === "running" && view.freshness === "fresh" && !view.last_known
  const forecastLabel = view.last_known
    ? "Last known setup"
    : view.freshness === "stale"
      ? "Stale forecast"
      : forecastAvailable
        ? "Next identified coding session"
        : "Forecast unavailable"

  return (
    <Card className="profiles" role="region" aria-labelledby={headingId}>
      <div className="heading">
        <h2 id={headingId}>Routing profiles</h2>
        {selected && <small>{forecastLabel}</small>}
      </div>
      {view.dashboard?.truncated && <p className="profile-empty">Partial routing and quota details.</p>}
      {selected && profiles ? (
        <>
          {profiles.length > 1 ? (
            <fieldset className="profile-picker">
              <legend className="sr-only">Routing profile</legend>
              {profiles.map((profile) => (
                <label key={profileKey(profile)} data-panel-item={`profile:${profileKey(profile)}`}>
                  <input
                    className="sr-only"
                    type="radio"
                    name={pickerName}
                    checked={key === profileKey(profile)}
                    onChange={() => setSelectedKey(profileKey(profile))}
                  />
                  {profileLabel(profile)}
                </label>
              ))}
            </fieldset>
          ) : (
            <h3 className="profile-name">{profileLabel(selected)}</h3>
          )}
          {!selected.routes.length && <p className="profile-empty">No routes configured in this profile.</p>}
          <Accordion key={key} multiple className="profile-routes">
            {selected.routes.map((route) => (
              <TierRoute key={`${route.tier}-${route.ordinal ?? ""}`} route={route} forecastAvailable={forecastAvailable} />
            ))}
          </Accordion>
          {selected.routes.some(({ preset }) => preset) && (
            <p className="profile-empty">Edit routing policies with <code>rproxy policy setup</code>.</p>
          )}
        </>
      ) : (
        <p className="profile-empty">
          {profiles ? "No configured profile routes." : "Routing profile details unavailable."}
        </p>
      )}
    </Card>
  )
}
