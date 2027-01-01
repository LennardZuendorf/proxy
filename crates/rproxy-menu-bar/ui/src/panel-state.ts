import type { PanelUpdate, PanelView } from "./status"

export const serviceLabels = {
  running: "Running",
  stopped: "Stopped",
  starting: "Starting",
  recovering: "Recovering",
  failed: "Failed",
  unknown: "Unknown",
  unavailable: "Unavailable",
}

type Observation = Pick<PanelView, "service" | "freshness" | "last_known">
type Presentation = { label: string; tone: "success" | "warning" | "neutral" }

export function servicePresentation(view: Observation | null, connectionFailed = false): Presentation {
  if (!view && !connectionFailed) return { label: "Checking", tone: "neutral" }
  if (!view || view.last_known || view.service === "unavailable") {
    return { label: "Unavailable", tone: "warning" }
  }
  if (view.freshness === "stale") return { label: "Stale", tone: "warning" }
  if (view.freshness === "unknown") return { label: "Unknown", tone: "neutral" }

  const label = serviceLabels[view.service]
  if (view.service === "running") return { label, tone: "success" }
  if (view.service === "failed" || view.service === "recovering") return { label, tone: "warning" }
  return { label, tone: "neutral" }
}

export function acceptPanelUpdate(update: PanelUpdate, previous: string | null) {
  return update && (update.type === "opened" || update.type === "status")
    && typeof update.revision === "string" && /^(0|[1-9]\d{0,19})$/.test(update.revision)
    && (previous === null || BigInt(update.revision) > BigInt(previous))
}

const items = "[data-panel-item]"
const triggers = "[data-slot=accordion-trigger], input[type=radio], button"

type ScrollAnchor = {
  id: string
  top: number
}

type PanelPosition = {
  focused: HTMLElement | null
  focusedItems: string[]
  anchors: ScrollAnchor[]
}

export function capturePanelPosition(main: HTMLElement): PanelPosition {
  const focused = document.activeElement instanceof HTMLElement ? document.activeElement : null
  const rows = [...main.querySelectorAll<HTMLElement>(items)]
  const focusRow = focused?.closest<HTMLElement>(items)
  const focusIndex = rows.findIndex((row) => row === focusRow)
  const focusedItems = focusRow ? [focusRow.dataset.panelItem!] : []
  if (focusIndex >= 0) {
    for (let offset = 1; offset < rows.length; offset++) {
      for (const neighbor of [rows[focusIndex + offset], rows[focusIndex - offset]]) {
        if (neighbor) focusedItems.push(neighbor.dataset.panelItem!)
      }
    }
  }
  const bounds = main.getBoundingClientRect()
  const visible = rows.filter((row) => {
    const rect = row.getBoundingClientRect()
    return rect.bottom > bounds.top && rect.top < bounds.bottom
  })
  if (focusRow && visible.includes(focusRow)) {
    visible.splice(visible.indexOf(focusRow), 1)
    visible.unshift(focusRow)
  }
  const anchors = visible.map((row) => ({
    id: row.dataset.panelItem!,
    top: row.getBoundingClientRect().top - bounds.top,
  }))
  return { focused, focusedItems, anchors }
}

export function restorePanelPosition(main: HTMLElement, saved: PanelPosition) {
  const rows = new Map(
    [...main.parentElement!.querySelectorAll<HTMLElement>(items)].map((row) => [row.dataset.panelItem, row]),
  )
  if (saved.focusedItems.length && !saved.focused?.isConnected && document.activeElement === document.body) {
    const fallback = saved.focusedItems
      .map((id) => rows.get(id)?.querySelector<HTMLElement>(triggers))
      .find(Boolean)
    const target = fallback ?? main
    target.focus({ preventScroll: true })
  }
  for (const { id, top } of saved.anchors) {
    const row = rows.get(id)
    if (!row) continue
    main.scrollTop += row.getBoundingClientRect().top - main.getBoundingClientRect().top - top
    break
  }
}
