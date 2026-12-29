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
import { ageLabel, localTime, targetProviderLabel } from "@/labels"
import { ProfileRoutes } from "@/profiles"
import { QuotaStatus } from "@/quota"
import { core, type Action, type PanelView, type Route } from "@/status"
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

const actions = [
  { key: "start", label: "Start", status: "Starting service…", Icon: Play },
  { key: "stop", label: "Stop", status: "Stopping service…", Icon: Square },
  { key: "restart", label: "Restart", status: "Restarting service…", Icon: RotateCw },
] as const

function observationLabel(view: PanelView | null, connectionFailed: boolean) {
  if (!view) return connectionFailed ? "Status connection unavailable" : "Reading status…"
  if (view.age_ms == null) {
    return view.observed_at_ms == null ? "No observation available" : "Observation age unknown"
  }
  const age = ageLabel(view.age_ms)
  if (view.last_known) return `Last known · ${age}`
  if (view.freshness === "stale") return `Stale · ${age}`
  if (view.freshness === "unknown") return `Freshness unknown · ${age}`
  return `Updated ${age.toLowerCase()}`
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
          <span className="route-provider">{targetProviderLabel(route.provider, route.model)}</span>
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
    <Card className="routes" aria-label="Recent routing">
      <Accordion type="single" collapsible>
        <AccordionItem value="history">
          <AccordionTrigger className="row">
            <span className="summary">
              <History aria-hidden="true" />
              {view?.last_known ? "Last known routing" : "Recent routing"}
            </span>
          </AccordionTrigger>
          <AccordionContent className="details">
            {view?.recent_routes.length ? (
              <ol className="route-list">
                {view.recent_routes.map((route, index) => (
                  <RouteRow key={index} route={route} />
                ))}
              </ol>
            ) : (
              <p className="empty-routes">
                {(view && !view.history_available) || connectionFailed
                  ? "Routing history unavailable."
                  : view
                    ? "No recent routing decisions."
                    : "Waiting for status…"}
              </p>
            )}
          </AccordionContent>
        </AccordionItem>
      </Accordion>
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
        <span role="status" className={service === "failed" ? "warning" : service === "running" ? "service-running" : ""}>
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
      {view && <QuotaStatus view={view} />}
      {view && <ProfileRoutes view={view} />}
      <RouteList view={view} connectionFailed={connectionFailed} />
    </PanelShell>
  )
}

createRoot(document.getElementById("root")!).render(<Panel />)
