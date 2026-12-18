export type Action = "start" | "stop" | "restart"
export type Freshness = "fresh" | "stale" | "unknown"
export type Service = "running" | "stopped" | "unknown" | "unavailable"
export type Route = {
  alias: string
  provider: string
  model: string
  reason: string
}
export type PanelView = {
  service: Service
  freshness: Freshness
  age_ms: number | null
  last_known: boolean
  observed_at_ms: number | null
  recent_routes: Route[]
  quota?: {
    freshness: Freshness | "unavailable" | "inapplicable"
    observed_at_ms: number | null
    current: boolean
  }
  allowed_actions: Action[]
  pending: Action | null
  feedback?: { kind: "success" | "error"; message: string }
}

type Channel<T> = { onmessage: (value: T) => void }
type TauriCore = {
  Channel: new <T>(onmessage: (value: T) => void) => Channel<T>
  invoke: <T>(command: string, args?: Record<string, unknown>) => Promise<T>
}

declare global {
  interface Window {
    __TAURI__?: { core: TauriCore }
  }
}

export const core = window.__TAURI__?.core
