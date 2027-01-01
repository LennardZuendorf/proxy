import { useEffect, useLayoutEffect, useRef, useState } from "react"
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
import {
  acceptPanelUpdate,
  capturePanelPosition,
  restorePanelPosition,
  serviceLabels,
  servicePresentation,
} from "@/panel-state"
import { core, type Action, type PanelUpdate, type PanelView, type Route } from "@/status"
import "./panel.css"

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
  const age = view.age_ms === null ? null : ageLabel(view.age_ms)
  const previous = view.last_service ?? view.service
  const outcome = previous === "unavailable" ? "" : ` · ${serviceLabels[previous]}`
  if (view.last_known) return `Last known${outcome}${age ? ` · ${age}` : ""}`
  if (view.freshness === "stale") return `Last observed${outcome}${age ? ` · ${age}` : ""}`
  if (view.observed_at_ms === null) return "No observation available"
  if (view.freshness === "unknown" || age === null) return `Freshness unknown${outcome}`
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
    <div className="service-detail">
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
    <Card className="routes" role="region" aria-label="Recent routing">
      <Accordion>
        <AccordionItem value="history" data-panel-item="routing-history">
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
  const mainRef = useRef<HTMLElement>(null)
  const revision = useRef<string | null>(null)
  const position = useRef<ReturnType<typeof capturePanelPosition> | null>(null)
  const resetPosition = useRef(false)
  const scheduleFit = useRef<(() => void) | null>(null)
  const [update, setUpdate] = useState<PanelUpdate | null>(null)
  const [connectionFailed, setConnectionFailed] = useState(!core)
  const [localError, setLocalError] = useState("")
  const [sendingAction, setSendingAction] = useState<Action | null>(null)
  const awaitingStatus = useRef<Action | null>(null)
  const committedRevision = useRef<string | null>(null)
  const view = update?.model ?? null
  const pending = view?.pending ?? sendingAction
  const pendingLabel = actions.find(({ key }) => key === pending)?.status
  const feedback = localError ? { kind: "error", message: localError } : view?.feedback
  const presentation = servicePresentation(view, connectionFailed)
  const previous = view?.last_service ?? view?.service
  const historical = previous && previous !== "unavailable" && presentation.label !== serviceLabels[previous]
  const serviceAnnouncement = historical
    ? `${presentation.label} · Last observed ${serviceLabels[previous]}`
    : presentation.label

  useLayoutEffect(() => {
    const main = mainRef.current!
    committedRevision.current = update?.revision ?? null
    if (resetPosition.current) {
      main.scrollTop = 0
      if (main.parentElement) main.parentElement.scrollTop = 0
      main.focus({ preventScroll: true })
    } else if (position.current) {
      restorePanelPosition(main, position.current)
    }
    resetPosition.current = false
    position.current = null
    scheduleFit.current?.()
  }, [update])

  useEffect(() => {
    if (!core) return
    const native = core
    const main = mainRef.current!
    const panel = main.parentElement!
    const regions = [panel.querySelector("header")!, main.firstElementChild!, panel.querySelector("footer")!]
    let frame = 0
    let measurement = 0
    let confirmedHeight = 0
    let confirmedMeasurement = 0
    let fitPending = false
    let requested = { revision: "", height: 0 }
    function measure() {
      frame = 0
      const rendered = committedRevision.current
      if (rendered === null) return
      const height = Math.ceil(regions.reduce((sum, node) => sum + node.getBoundingClientRect().height, 0))
      if ((!fitPending && height === confirmedHeight) || (rendered === requested.revision && height === requested.height)) {
        return
      }
      requested = { revision: rendered, height }
      fitPending = true
      const attempt = ++measurement
      void native.invoke<boolean>("fit_status", { revision: rendered, measurement: attempt, contentHeight: height })
        .then((accepted) => {
          if (accepted && attempt > confirmedMeasurement) {
            confirmedHeight = height
            confirmedMeasurement = attempt
          }
        })
        .catch(() => {})
        .finally(() => {
          if (measurement === attempt) fitPending = false
        })
    }
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(measure)
    }
    scheduleFit.current = schedule
    const observer = new ResizeObserver(schedule)
    for (const region of regions) observer.observe(region)

    const channel = new native.Channel<PanelUpdate>((next) => {
      if (!acceptPanelUpdate(next, revision.current) || !next.model) return
      revision.current = next.revision
      if (awaitingStatus.current && next.model.pending === awaitingStatus.current) {
        awaitingStatus.current = null
        setSendingAction(null)
      }
      if (next.type === "opened") {
        resetPosition.current = true
        setLocalError("")
      } else if (!position.current) {
        position.current = capturePanelPosition(main)
      }
      setUpdate(next)
    })
    void native.invoke("subscribe_status", { channel }).catch(() => setConnectionFailed(true))

    function onKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape" && !event.repeat) {
        event.preventDefault()
        void native.invoke("dismiss_status").catch(() => setLocalError("Could not close the panel."))
      }
    }

    window.addEventListener("keydown", onKeyDown)
    return () => {
      observer.disconnect()
      cancelAnimationFrame(frame)
      scheduleFit.current = null
      window.removeEventListener("keydown", onKeyDown)
    }
  }, [])

  async function requestAction(action: Action) {
    if (!core || awaitingStatus.current || pending || !view?.allowed_actions.includes(action)) return
    awaitingStatus.current = action
    setLocalError("")
    setSendingAction(action)
    try {
      await core.invoke("request_action", { action })
    } catch {
      awaitingStatus.current = null
      setSendingAction(null)
      setLocalError("Action unavailable. Check status and try again.")
    }
  }

  function quit() {
    if (!core) return
    setLocalError("")
    void core.invoke("quit_menu_bar").catch(() => setLocalError("Could not quit rproxy."))
  }

  const showStart = pending === "start" || previous === "stopped" || previous === "failed"
  return (
    <PanelShell
      title="rproxy"
      icon={brandIcon}
      label="Service status and routing"
      scrollRef={mainRef}
      subtitle={observationLabel(view, connectionFailed)}
      status={presentation.label}
      tone={presentation.tone}
      backgroundTask="the proxy"
      quit={quit}
      actions={
        <div className="service-actions" role="group" aria-label="Service controls" data-panel-item="service-controls">
          {actions.filter(({ key }) => key !== (showStart ? "stop" : "start")).map(({ key, label, Icon }) => (
            <Button
              key={key}
              size="sm"
              variant={key === "stop" ? "outline" : "default"}
              aria-disabled={Boolean(pending) || !view?.allowed_actions.includes(key)}
              onClick={() => void requestAction(key)}
            >
              <Icon aria-hidden="true" />
              {label}
            </Button>
          ))}
        </div>
      }
      feedback={
        pendingLabel ? (
          <p>
            <LoaderCircle className="animate-spin" aria-hidden="true" />
            {pendingLabel}
          </p>
        ) : (
          feedback && (
            <p className={`feedback-${feedback.kind}`}>
              {feedback.kind === "success" ? <CircleCheck aria-hidden="true" /> : <CircleAlert aria-hidden="true" />}
              {feedback.message}
            </p>
          )
        )
      }
    >
      <span className="sr-only" role="status">{pending ? "" : serviceAnnouncement}</span>
      <ServiceStatus view={view} connectionFailed={connectionFailed} />
      {view && <QuotaStatus view={view} />}
      {view && <ProfileRoutes view={view} />}
      <RouteList view={view} connectionFailed={connectionFailed} />
    </PanelShell>
  )
}

createRoot(document.getElementById("root")!).render(<Panel />)
