import { useEffect, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import {
  ArrowDownRight,
  ArrowRight,
  CircleAlert,
  CircleCheck,
  History,
  LoaderCircle,
  Play,
  RotateCw,
  Square,
} from "lucide-react"

import brandIcon from "../../../../assets/brand/icon.svg"
import { PanelShell } from "@/components/panel"
import { Card } from "@/components/ui/card"
import { Accordion, AccordionItem, AccordionTrigger, AccordionContent } from "@/components/ui/accordion"
import { Button } from "@/components/ui/button"
import { core, type Action, type PanelView, type Route, type Usage } from "@/status"
import "./panel.css"

const serviceLabels = {
  running: "Running",
  stopped: "Stopped",
  starting: "Starting",
  recovering: "Recovering",
  failed: "Failed",
  unknown: "Unknown",
  unavailable: "Unavailable",
}

const guidance = {
  running: "",
  stopped: "Choose Start to accept requests.",
  starting: "Wait for the service to start before sending requests.",
  recovering: "Wait for the next automatic restart.",
  failed: "Run rproxy status in Terminal for recovery steps.",
  unknown: "Check the installed rproxy version and try again.",
  unavailable: "Check that rproxy is installed and supports status --json.",
}

const failures = {
  startup_failed: "Startup failed",
  unexpected_exit: "Unexpected exit",
  restart_limit: "Restart limit reached",
  other: "Service error",
}

const windowLabels = {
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

const quotaLabels = {
  fresh: "Fresh",
  stale: "Stale",
  unknown: "Unknown",
  unavailable: "Unavailable",
  inapplicable: "Not applicable",
}

const actions = [
  { key: "start", label: "Start", status: "Starting service…", Icon: Play },
  { key: "stop", label: "Stop", status: "Stopping service…", Icon: Square },
  { key: "restart", label: "Restart", status: "Restarting service…", Icon: RotateCw },
] as const

function ageLabel(age: number) {
  const seconds = Math.floor(age / 1_000)
  if (seconds < 1) return "Just now"
  if (seconds < 60) return `${seconds}s ago`
  if (seconds < 3_600) return `${Math.floor(seconds / 60)}m ago`
  if (seconds < 86_400) return `${Math.floor(seconds / 3_600)}h ago`
  return `${Math.floor(seconds / 86_400)}d ago`
}

function localTime(at: number) {
  const date = new Date(at)
  return Number.isNaN(date.valueOf())
    ? "time unknown"
    : date.toLocaleString(undefined, {
        month: "short",
        day: "numeric",
        hour: "numeric",
        minute: "2-digit",
      })
}

function observationLabel(view: PanelView | null, connectionFailed: boolean) {
  if (!view) return connectionFailed ? "Status connection unavailable" : "Reading status…"
  if (view.age_ms == null) {
    return view.observed_at_ms == null ? "No observation available" : "Observation age unknown"
  }
  const age = ageLabel(view.age_ms)
  if (view.last_known) return `Last known · ${age}`
  if (view.freshness === "stale") return `Stale · ${age}`
  if (view.freshness === "unknown") return `Freshness unknown · ${age}`
  return `Observed ${age.toLowerCase()}`
}

function ServiceStatus({
  view,
  connectionFailed,
}: {
  view: PanelView | null
  connectionFailed: boolean
}) {
  const service = view?.service ?? (connectionFailed ? "unavailable" : null)
  const expired = view && view.freshness !== "fresh" && view.observed_at_ms !== null && !view.last_known
  const failure = view?.last_failure
  const step = expired
    ? "Wait for a new status reading."
    : service === "failed" && view?.allowed_actions.includes("start")
      ? "Check the service settings and listen address, then choose Start to retry."
      : service && guidance[service]

  return (
    <div className="service-detail" role="status">
      {failure && (
        <p>
          Last failure · {failures[failure.code]}
          {failure.at_ms !== null && <> · {localTime(failure.at_ms)}</>}
        </p>
      )}
      {step && !view?.pending && <p>{step}</p>}
    </div>
  )
}

function RouteRow({ route }: { route: Route }) {
  return (
    <li className="route">
      <div className="route-decision">
        <code className="route-alias">{route.alias}</code>
        <ArrowRight className="route-arrow" size={13} aria-label="routed to" />
        <div className="route-target">
          <span className="route-provider">{route.provider}</span>
          <span className="route-model">{route.model}</span>
        </div>
      </div>
      <p className="route-reason">
        <ArrowDownRight size={12} aria-hidden="true" />
        {route.reason}
        {route.at_ms !== null && <time>{localTime(route.at_ms)}</time>}
      </p>
    </li>
  )
}

function RouteList({ view, connectionFailed }: { view: PanelView | null; connectionFailed: boolean }) {
  return (
    <Card className="routes" aria-labelledby="routes-heading">
      <h2 className="heading" id="routes-heading">
        {view?.last_known ? "Last known routes" : "Recent routes"}
      </h2>
      {view?.recent_routes.length ? (
        <>
          <ol className="route-list">
            <RouteRow route={view.recent_routes[0]} />
          </ol>
          {view.recent_routes.length > 1 && (
            <Accordion type="single" collapsible>
              <AccordionItem value="history">
                <AccordionTrigger className="row">
                  <span className="summary">
                    <History />
                    Earlier routes ({view.recent_routes.length - 1})
                  </span>
                </AccordionTrigger>
                <AccordionContent className="details">
                  <ol className="route-list">
                    {view.recent_routes.slice(1).map((route, index) => (
                      <RouteRow key={index} route={route} />
                    ))}
                  </ol>
                </AccordionContent>
              </AccordionItem>
            </Accordion>
          )}
        </>
      ) : (
        <p className="empty-routes">
          {(view && !view.history_available) || connectionFailed
            ? "Routing history unavailable."
            : view
              ? "No recent routing decisions."
              : "Waiting for status…"}
        </p>
      )}
    </Card>
  )
}

function targetId(target: NonNullable<PanelView["quota"]>["targets"][number]) {
  return JSON.stringify([
    target.alias,
    target.private_ordinal,
    target.provider,
    target.list,
    target.position,
  ])
}

function QuotaStatus({ view }: { view: PanelView }) {
  const quota = view.quota
  const now =
    view.observed_at_ms !== null && view.age_ms !== null ? view.observed_at_ms + view.age_ms : null

  function reading({ freshness, observed_at_ms: at }: Usage) {
    const age = now !== null && at !== null && now >= at ? ageLabel(now - at) : null
    if (!quota?.current && freshness === "fresh") return age ? `Last known · ${age}` : "Last known"
    if (freshness === "fresh" && !age) return "Unknown"
    return age ? `${quotaLabels[freshness]} · ${age}` : quotaLabels[freshness]
  }

  return (
    <Card className="quota" aria-label="Quota">
      <div className="heading">
        <h2>Quota{quota?.truncated && " · Partial list"}</h2>
        <small>{quota ? reading(quota) : "Unavailable"}</small>
      </div>
      {quota && !quota.current && <p>Last known usage. Waiting for an update.</p>}
      {quota?.targets.length ? (
        <Accordion type="multiple" defaultValue={[targetId(quota.targets[0])]}>
          {quota?.targets.map((target) => (
            <AccordionItem key={targetId(target)} value={targetId(target)}>
              <AccordionTrigger className="row">
                <span className="summary">
                  <span>
                    {target.alias}
                    {target.private_ordinal && ` ${target.private_ordinal}`} · {target.provider} ·{" "}
                    {target.list} {target.position}
                    {target.waiting_for_usage && (
                      <span className="warning"> · Waiting for safe usage</span>
                    )}
                    {target.blocked && <span className="warning"> · Blocked</span>}
                  </span>
                  <small>{reading(target)}</small>
                </span>
              </AccordionTrigger>
              <AccordionContent className="details">
                {target.windows.map((window, index) => (
                  <div className="quota-window" key={index}>
                    <div>
                      {windowLabels[window.kind]} ·{" "}
                      {window.remaining_percent === null
                        ? "Remaining unknown"
                        : `${window.remaining_percent.toLocaleString(undefined, { maximumFractionDigits: 2 })}% remaining`}
                    </div>
                    {window.remaining_percent !== null && (
                      <meter
                        aria-label={windowLabels[window.kind] + " remaining"}
                        max={100}
                        value={window.remaining_percent}
                      />
                    )}
                    <span>
                      {reading(window)} ·{" "}
                      {window.resets_at_ms === null
                        ? "Reset unknown"
                        : `Reset ${localTime(window.resets_at_ms)}`}
                    </span>
                  </div>
                ))}
              </AccordionContent>
            </AccordionItem>
          ))}
        </Accordion>
      ) : null}
    </Card>
  )
}

function Panel() {
  const [view, setView] = useState<PanelView | null>(null)
  const [connectionFailed, setConnectionFailed] = useState(!core)
  const [localError, setLocalError] = useState("")
  const [sendingAction, setSendingAction] = useState<Action | null>(null)
  const requestInFlight = useRef(false)
  const pending = view?.pending ?? sendingAction
  const pendingLabel = actions.find(({ key }) => key === pending)?.status
  const feedback = localError ? { kind: "error", message: localError } : view?.feedback

  useEffect(() => {
    if (!core) return
    const channel = new core.Channel<PanelView>(setView)
    void core.invoke("subscribe_status", { channel }).catch(() => setConnectionFailed(true))

    function onKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape" && !event.repeat) {
        event.preventDefault()
        void core?.invoke("dismiss_status").catch(() => setLocalError("Could not close the panel."))
      }
    }

    window.addEventListener("keydown", onKeyDown)
    return () => window.removeEventListener("keydown", onKeyDown)
  }, [])

  async function requestAction(action: Action) {
    if (!core || requestInFlight.current || pending || !view?.allowed_actions.includes(action)) return
    requestInFlight.current = true
    setLocalError("")
    setSendingAction(action)
    try {
      await core.invoke("request_action", { action })
    } catch {
      setLocalError("Action unavailable. Check status and try again.")
    } finally {
      setSendingAction(null)
      requestInFlight.current = false
    }
  }

  function quit() {
    if (!core) return
    setLocalError("")
    void core.invoke("quit_menu_bar").catch(() => setLocalError("Could not quit rproxy."))
  }

  const service = view?.service ?? (connectionFailed ? "unavailable" : null)
  const showStart = service === "stopped" || view?.allowed_actions.includes("start")
  return (
    <PanelShell
      title="rproxy"
      icon={brandIcon}
      label="Service status and routing"
      subtitle={observationLabel(view, connectionFailed)}
      status={
        <span role="status" className={service === "failed" ? "warning" : ""}>
          {service ? serviceLabels[service] : "Checking"}
          {view && (
            <span className="sr-only">
              {view.last_known
                ? " · Last known"
                : view.freshness === "stale"
                  ? " · Stale"
                  : view.freshness === "unknown"
                    ? " · Freshness unknown"
                    : " · Current"}
            </span>
          )}
        </span>
      }
      backgroundTask="the proxy"
      quit={quit}
      actions={actions
        .filter(
          ({ key }) => key !== (showStart ? "stop" : "start") || view?.allowed_actions.includes(key),
        )
        .map(({ key, label, Icon }) => (
          <Button
            key={key}
            size="sm"
            variant={key === "stop" ? "outline" : "default"}
            disabled={Boolean(pending) || !view?.allowed_actions.includes(key)}
            onClick={() => void requestAction(key)}
          >
            <Icon aria-hidden="true" />
            {label}
          </Button>
        ))}
      feedback={
        pendingLabel ? (
          <p>
            <LoaderCircle className="animate-spin" />
            {pendingLabel}
          </p>
        ) : (
          feedback && (
            <p className={`feedback-${feedback.kind}`}>
              {feedback.kind === "success" ? <CircleCheck /> : <CircleAlert />}
              {feedback.message}
            </p>
          )
        )
      }
    >
      <ServiceStatus view={view} connectionFailed={connectionFailed} />
      <RouteList view={view} connectionFailed={connectionFailed} />
      {view && <QuotaStatus view={view} />}
    </PanelShell>
  )
}

createRoot(document.getElementById("root")!).render(<Panel />)
