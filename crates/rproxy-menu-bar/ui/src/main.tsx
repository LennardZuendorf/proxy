import { useEffect, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import {
  ArrowDownRight,
  ArrowRight,
  CircleAlert,
  CircleCheck,
  Clock3,
  LoaderCircle,
  LogOut,
  Play,
  RotateCw,
  Square,
} from "lucide-react"

import brandIcon from "../../icons/rproxy.png"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Separator } from "@/components/ui/separator"
import { cn } from "@/lib/utils"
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
  return Number.isNaN(date.valueOf()) ? "time unknown" :
    date.toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" })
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

function ServiceStatus({ view, connectionFailed }: {
  view: PanelView | null
  connectionFailed: boolean
}) {
  const service = view?.service ?? (connectionFailed ? "unavailable" : null)
  const expired = view && view.freshness !== "fresh" && view.observed_at_ms !== null && !view.last_known
  const tone = expired ? "stale" : service
  const failure = view?.last_failure
  const step = expired
    ? "Wait for a new status reading."
    : service === "failed" && view?.allowed_actions.includes("start")
      ? "Check the service settings and listen address, then choose Start to retry."
      : service && guidance[service]

  return (
    <section className="service" aria-label="Local service" aria-live="polite">
      <div className="service-copy">
        <h2>Local service</h2>
        <p><Clock3 size={12} aria-hidden="true" />{observationLabel(view, connectionFailed)}</p>
      </div>
      <Badge className={cn("status-badge", tone && `status-${tone}`)} variant="secondary">
        <span className="status-dot" aria-hidden="true" />
        {service ? serviceLabels[service] : "Checking"}
      </Badge>
      {failure && (
        <p className="service-detail">Last failure · {failures[failure.code]}
          {failure.at_ms !== null && <> · {localTime(failure.at_ms)}</>}
        </p>
      )}
      {step && !view?.pending && <p className="service-detail">{step}</p>}
    </section>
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
        <ArrowDownRight size={12} aria-hidden="true" />{route.reason}
        {route.at_ms !== null && <time>{localTime(route.at_ms)}</time>}
      </p>
    </li>
  )
}

function RouteList({ view, connectionFailed }: {
  view: PanelView | null
  connectionFailed: boolean
}) {
  return (
    <section className="routes" aria-labelledby="routes-heading">
      <h2 id="routes-heading">{view?.last_known ? "Last known routes" : "Recent routes"}</h2>
      {view?.recent_routes.length ? (
        <>
          <ol className="route-list"><RouteRow route={view.recent_routes[0]} /></ol>
          {view.recent_routes.length > 1 && (
            <details>
              <summary>Earlier routes ({view.recent_routes.length - 1})</summary>
              <ol className="route-list">
                {view.recent_routes.slice(1).map((route, index) => <RouteRow key={index} route={route} />)}
              </ol>
            </details>
          )}
        </>
      ) : (
        <p className="empty-routes">
          {(view && !view.history_available) || connectionFailed
            ? "Routing history unavailable."
            : view ? "No recent routing decisions." : "Waiting for status…"}
        </p>
      )}
    </section>
  )
}

function QuotaStatus({ view }: { view: PanelView }) {
  const quota = view.quota
  const now = view.observed_at_ms !== null && view.age_ms !== null ? view.observed_at_ms + view.age_ms : null

  function reading({ freshness, observed_at_ms: at }: Usage) {
    const age = now !== null && at !== null && now >= at ? ageLabel(now - at) : null
    if (!quota?.current && freshness === "fresh") return age ? `Last known · ${age}` : "Last known"
    if (freshness === "fresh" && !age) return "Unknown"
    return age ? `${quotaLabels[freshness]} · ${age}` : quotaLabels[freshness]
  }

  return (
    <section className="quota" aria-label="Quota">
      <div className="quota-heading">
        <h2>Quota{quota?.truncated && " · Partial list"}</h2>
        <span>{quota ? reading(quota) : "Unavailable"}</span>
      </div>
      {quota && !quota.current && <p>Last known usage. Waiting for an update.</p>}
      {quota?.targets.map((target, index) => (
        <div className="quota-target" key={index}>
          <div className="quota-heading">
            <h3>{target.alias}{target.private_ordinal && ` ${target.private_ordinal}`} · {target.provider} · {target.list} {target.position}</h3>
            <span>{reading(target)}</span>
          </div>
          {target.waiting_for_usage && <p className="quota-warning">Waiting for safe usage</p>}
          {target.blocked && <p className="quota-warning">Blocked</p>}
          {target.windows.map((window, index) => (
            <div className="quota-window" key={index}>
              <div>{windowLabels[window.kind]} · {window.remaining_percent === null
                ? "Remaining unknown" : `${window.remaining_percent.toLocaleString(undefined, { maximumFractionDigits: 2 })}% remaining`}</div>
              <span>{reading(window)} · {window.resets_at_ms === null ? "Reset unknown" : `Reset ${localTime(window.resets_at_ms)}`}</span>
            </div>
          ))}
        </div>
      ))}
    </section>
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
    void core.invoke("quit_menu_bar").catch(() => setLocalError("Could not quit rproxy Menu Bar."))
  }

  return (
    <div className="panel">
      <header className="panel-header">
        <img src={brandIcon} alt="" width={34} height={34} className="brand-icon" />
        <h1>rproxy</h1>
      </header>
      <main className="panel-content" tabIndex={0} aria-label="Service status and routing">
        <ServiceStatus view={view} connectionFailed={connectionFailed} />
        <RouteList view={view} connectionFailed={connectionFailed} />
        {view && <QuotaStatus view={view} />}
      </main>
      <footer className="panel-footer">
        <Separator />
        <div className="controls">
          <div className="action-feedback" aria-live="polite" aria-atomic="true">
            {pendingLabel ? (
              <p><LoaderCircle className="pending-icon animate-spin" size={14} aria-hidden="true" />{pendingLabel}</p>
            ) : feedback && (
              <p className={`feedback-${feedback.kind}`}>
                {feedback.kind === "success"
                  ? <CircleCheck size={14} aria-hidden="true" />
                  : <CircleAlert size={14} aria-hidden="true" />}
                {feedback.message}
              </p>
            )}
          </div>
          <div className="service-actions" role="group" aria-label="Service actions">
            {actions.map(({ key, label, Icon }) => (
              <Button
                key={key}
                size="sm"
                variant={key === "start" ? "secondary" : "outline"}
                disabled={Boolean(pending) || !view?.allowed_actions.includes(key)}
                onClick={() => void requestAction(key)}
              >
                <Icon aria-hidden="true" />{label}
              </Button>
            ))}
          </div>
        </div>
        <Separator />
        <div className="quit-row">
          <Button className="quit-button" size="sm" variant="ghost" onClick={quit}>
            Quit rproxy Menu Bar <LogOut aria-hidden="true" />
          </Button>
        </div>
      </footer>
    </div>
  )
}

createRoot(document.getElementById("root")!).render(<Panel />)
