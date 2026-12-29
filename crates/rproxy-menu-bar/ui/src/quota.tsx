import { Accordion, AccordionContent, AccordionItem, AccordionTrigger } from "@/components/ui/accordion"
import { Card } from "@/components/ui/card"
import { ageLabel, localTime, providerLabel } from "@/labels"
import type { NativeProvider, PanelView, ProviderQuota, QuotaReading, Usage, UsageWindow } from "@/status"
import "./quota.css"

const windowLabels: Record<UsageWindow["kind"], string> = {
  five_hour: "Five hours",
  weekly: "Weekly",
  weekly_family: "Weekly model family",
  monthly: "Monthly",
  key_limit: "Provider key limit",
  budget: "Local budget estimate",
  session: "Session",
  rolling: "Rolling",
  balance: "Balance",
  unknown: "Unknown window",
}

const modelQuotaLabels = {
  claude: "Claude",
  chatgpt: "ChatGPT",
  unidentified: "Model allowance",
}

const freshnessLabels = {
  fresh: "Fresh",
  stale: "Stale",
  unknown: "Unknown",
  unavailable: "Unavailable",
  inapplicable: "Not applicable",
}

function percent(remaining: number) {
  return remaining.toLocaleString(undefined, { maximumFractionDigits: 2 }) + "%"
}

function groupLegacyQuota(targets: NonNullable<PanelView["quota"]>["targets"]): ProviderQuota[] {
  const providers = new Map<string, Map<string, QuotaReading>>()
  for (const target of targets) {
    const { provider, freshness, observed_at_ms, windows, blocked, waiting_for_usage, resets_at_ms, plans } = target
    let readings = providers.get(provider)
    if (!readings) {
      readings = new Map()
      providers.set(provider, readings)
    }
    const reading = { freshness, observed_at_ms, windows, blocked, waiting_for_usage, resets_at_ms, plans }
    readings.set(JSON.stringify(reading), reading)
  }
  return [...providers].map(([provider, readings]) => ({
    provider,
    connections: [...readings.values()],
  }))
}

type QuotaGroup = {
  id: string
  label: string
  connections: QuotaReading[]
}

function isNativeProvider(id: string): id is NativeProvider {
  return id === "claude" || id === "chatgpt"
}

function planFor(id: string, connection: QuotaReading) {
  return isNativeProvider(id) ? connection.plans?.[id] : undefined
}

function planLabel({ id, label }: QuotaGroup, plan?: string) {
  if (!plan) return label
  if (id === "claude" && plan === "API") return "Anthropic API"
  return `${label} ${plan}`
}

function groupLabel(group: QuotaGroup) {
  if (!isNativeProvider(group.id)) return group.label
  const plans = new Set<string>()
  for (const connection of group.connections) {
    const plan = planFor(group.id, connection)
    if (plan) plans.add(plan)
    else if (connection.windows.some(({ kind, remaining_percent }) => kind === "weekly" && remaining_percent !== null)) {
      // The weekly reading may belong to a different plan from the one reported.
      return group.label
    }
  }
  return plans.size === 1 ? planLabel(group, [...plans][0]) : group.label
}

function quotaGroups(providers: ProviderQuota[]) {
  const modelGroups = Object.entries(modelQuotaLabels).map(([id, label]): QuotaGroup => ({
    id,
    label,
    connections: [],
  }))
  const groups = new Map(modelGroups.map((group) => [group.id, group]))

  for (const { provider, connections } of providers) {
    if (provider === "meridian") {
      for (const connection of connections) {
        for (const group of modelGroups) {
          const { id } = group
          const windows = connection.windows.filter(({ serves }) => (serves ?? "unidentified") === id)
          const hasLegacyWarning = id === "unidentified" && !connection.windows.length &&
            (connection.waiting_for_usage || connection.blocked)
          if (windows.length || hasLegacyWarning) {
            group.connections.push({ ...connection, windows })
          } else if (isNativeProvider(id) && (connection.serves?.includes(id) || planFor(id, connection))) {
            group.connections.push({ ...connection, windows, freshness: "unavailable", observed_at_ms: null })
          }
        }
      }
    } else {
      const group = groups.get(provider)
      if (group) group.connections.push(...connections)
      else groups.set(provider, { id: provider, label: providerLabel(provider), connections: [...connections] })
    }
  }
  return [...groups.values()].filter(({ connections }) => connections.length > 0)
}

function weeklySummary({ id, connections }: QuotaGroup, legacy: boolean, lastKnown: boolean) {
  const [first] = connections
  if (!first) return "Unavailable"

  const weekly = connections.flatMap(({ windows }) => windows.filter(({ kind }) => kind === "weekly"))
  if (lastKnown && connections.some(({ freshness, windows }) =>
    freshness === "fresh" || freshness === "stale" || windows.length > 0,
  )) {
    return "Last known"
  }

  const nativeProvider = isNativeProvider(id)
  if (nativeProvider && connections.every(({ freshness, windows }) =>
    freshness === "unavailable" && windows.length === 0,
  )) {
    return "Unavailable"
  }
  const reported = weekly.filter(({ remaining_percent }) => remaining_percent !== null)
  // An unreported connection does not make a provider's sole numeric reading ambiguous.
  const relevant = nativeProvider && reported.length ? reported : weekly
  if (relevant.length === 1 && (nativeProvider || connections.length === 1)) {
    const [window] = relevant
    if (window.freshness !== "fresh") return freshnessLabels[window.freshness]
    return window.remaining_percent === null
      ? "Unavailable"
      : <strong>{percent(window.remaining_percent)}</strong>
  }
  if (connections.length > 1) {
    return `${connections.length} ${legacy ? "readings" : "connections"}`
  }
  const hasFreshWindow = first.windows.some(({ freshness }) => freshness === "fresh")
  return hasFreshWindow || first.freshness === "fresh" ? "No weekly summary" : freshnessLabels[first.freshness]
}

function QuotaWindows({
  connection,
  name,
  label,
  reading,
}: {
  connection: QuotaReading
  name?: string
  label: string
  reading: (usage: Usage) => string
}) {
  return (
    <div className="quota-reading">
      {name && <p className="quota-connection">{name}</p>}
      {connection.waiting_for_usage && <p className="warning">Waiting for safe usage</p>}
      {connection.blocked && (
        <p className="warning">
          Blocked
          {connection.resets_at_ms != null && ` · Reset ${localTime(connection.resets_at_ms)}`}
        </p>
      )}
      {!connection.windows.length && (
        <p>{connection.freshness === "unavailable" ? `Quota ${reading(connection).toLowerCase()}` : reading(connection)}</p>
      )}
      {connection.windows.map((window, index) => (
        <div className="quota-window" key={index}>
          <span>{windowLabels[window.kind]}</span>
          <strong>{window.remaining_percent === null ? "Unknown" : percent(window.remaining_percent)}</strong>
          {window.remaining_percent !== null && (
            <meter
              aria-label={`${label} · ${windowLabels[window.kind]} remaining`}
              max={100}
              value={window.remaining_percent}
            />
          )}
          <small>
            {window.resets_at_ms === null ? "Reset unknown" : `Reset ${localTime(window.resets_at_ms)}`}
            {" · "}{reading(window)}
          </small>
        </div>
      ))}
    </div>
  )
}

export function QuotaStatus({ view }: { view: PanelView }) {
  const { quota, dashboard } = view
  const groups = quotaGroups(dashboard?.providers ?? groupLegacyQuota(quota?.targets ?? []))
  const lastKnown = view.last_known || (!dashboard && quota?.current === false)
  const now =
    view.observed_at_ms !== null && view.age_ms !== null ? view.observed_at_ms + view.age_ms : null

  function reading({ freshness, observed_at_ms: at }: Usage) {
    const age = now !== null && at !== null && now >= at ? ageLabel(now - at).toLowerCase() : null
    const state = lastKnown && (freshness === "fresh" || freshness === "stale")
      ? "Last known"
      : freshnessLabels[freshness]
    if (!age) return state
    return state === "Fresh" ? `Read ${age}` : `${state} · ${age}`
  }

  return (
    <Card className="quota" aria-label="Provider quota">
      <div className="heading">
        <h2>Provider quota</h2>
        <small>Weekly remaining</small>
      </div>
      {!dashboard && quota?.truncated && <p>Partial list</p>}
      {lastKnown && <p>Last known usage. Waiting for an update.</p>}
      {groups.length ? (
        <Accordion type="multiple">
          {groups.map((group) => {
            const { id, connections } = group
            const readingType = dashboard ? "Connection" : "Reading"
            return (
              <AccordionItem key={id} value={id}>
                <AccordionTrigger className="row">
                  <span className="summary">
                    <strong>{groupLabel(group)}</strong>
                    <small>{weeklySummary(group, !dashboard, lastKnown)}</small>
                  </span>
                </AccordionTrigger>
                <AccordionContent className="details">
                  {connections.map((connection, index) => {
                    const plan = planFor(id, connection)
                    const label = planLabel(group, plan)
                    const position = `${readingType} ${index + 1}`
                    const name = plan ? `${label} · ${position}` : position
                    return (
                      <QuotaWindows
                        key={index}
                        connection={connection}
                        name={connections.length > 1 ? name : undefined}
                        label={label}
                        reading={reading}
                      />
                    )
                  })}
                </AccordionContent>
              </AccordionItem>
            )
          })}
        </Accordion>
      ) : (
        <p>Provider quota unavailable.</p>
      )}
    </Card>
  )
}
