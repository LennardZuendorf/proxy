import { useId, useState } from "react"

import { Accordion, AccordionContent, AccordionItem, AccordionTrigger } from "@/components/ui/accordion"
import { Card } from "@/components/ui/card"
import { targetProviderLabel } from "@/labels"
import type { ModelTarget, PanelView, RoutingProfile } from "@/status"
import "./profiles.css"

const profileLabels: Record<string, string> = {
  mixed: "Mixed",
  "claude-only": "Claude Only",
  "chatgpt-only": "ChatGPT Only",
  default: "Default",
}

function titleCase(value: string) {
  return value.charAt(0).toUpperCase() + value.slice(1)
}

function modelLabel({ model, effort }: ModelTarget) {
  return effort ? `${model} · ${titleCase(effort)}` : model
}

function TierRoute({
  route: { tier, mode, next, targets, next_position, forecast_stale },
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

  return (
    <AccordionItem value={tier}>
      <AccordionTrigger className="row profile-route">
        <span className="profile-route-summary">
          <span>
            <strong>{titleCase(tier)}</strong>
            <small>{titleCase(mode)}</small>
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
  const [selectedName, setSelectedName] = useState(fallback?.name)
  const selected = profiles?.find(({ name }) => name === selectedName) ?? fallback
  if (selectedName !== selected?.name) setSelectedName(selected?.name)

  const forecastAvailable = view.service === "running" && view.freshness === "fresh" && !view.last_known
  const forecastLabel = view.freshness === "stale"
    ? "Stale forecast"
    : view.last_known
      ? "Last known setup"
      : forecastAvailable
        ? "Next coding session"
        : "Forecast unavailable"

  return (
    <Card className="profiles" role="region" aria-labelledby={headingId}>
      <div className="heading">
        <h2 id={headingId}>Routing profiles</h2>
        {selected && <small>{forecastLabel}</small>}
      </div>
      {selected && profiles ? (
        <>
          {profiles.length > 1 ? (
            <fieldset className="profile-picker">
              <legend className="sr-only">Routing profile</legend>
              {profiles.map(({ name }) => (
                <label key={name}>
                  <input
                    className="sr-only"
                    type="radio"
                    name={pickerName}
                    checked={selected.name === name}
                    onChange={() => setSelectedName(name)}
                  />
                  {profileLabels[name] ?? name}
                </label>
              ))}
            </fieldset>
          ) : (
            <h3 className="profile-name">{profileLabels[selected.name] ?? selected.name}</h3>
          )}
          <Accordion key={selected.name} type="multiple" className="profile-routes">
            {selected.routes.map((route) => (
              <TierRoute key={route.tier} route={route} forecastAvailable={forecastAvailable} />
            ))}
          </Accordion>
        </>
      ) : (
        <p className="profile-empty">
          {profiles ? "No configured profile routes." : "Routing profile details unavailable."}
        </p>
      )}
    </Card>
  )
}
