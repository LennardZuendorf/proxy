export type Action = "start" | "stop" | "restart"
export type Freshness = "fresh" | "stale" | "unknown"
export type Service = "running" | "stopped" | "starting" | "recovering" | "failed" | "unknown" | "unavailable"
type FailureCode = "startup_failed" | "unexpected_exit" | "restart_limit" | "other"
export type Usage = {
  freshness: Freshness | "unavailable" | "inapplicable"
  observed_at_ms: number | null
}
export type NativeProvider = "claude" | "chatgpt"
export type UsageWindow = Usage & {
  serves?: NativeProvider
  kind: "five_hour" | "weekly" | "weekly_family" | "monthly" | "budget" | "key_limit" | "session" | "rolling" | "balance" | "unknown"
  remaining_percent: number | null
  resets_at_ms: number | null
}
export type QuotaReading = Usage & {
  waiting_for_usage?: boolean
  blocked?: boolean
  resets_at_ms?: number | null
  serves?: NativeProvider[]
  meridian_required?: boolean
  plans?: Partial<Record<NativeProvider, string>>
  windows: UsageWindow[]
}
type Target = QuotaReading & {
  alias: string
  provider: string
  list: "main" | "saving" | "unknown"
  position: number
  private_ordinal?: number
}
export type ProviderQuota = { provider: string; connections: QuotaReading[] }
export type ModelTarget = { provider: string; model: string; effort?: string }
type PolicySource = "default" | "provider" | "connection" | "profile" | "route" | "target" | "unknown"
type ForecastReason = "healthy" | "reserve_protected" | "tight" | "quota_unknown" | "ordered"
  | "pinned" | "weighted" | "exhausted" | "unavailable" | "unknown"
type ReserveSummary = {
  provider: string
  window: UsageWindow["kind"]
  floor_percent: number
  projected_percent: number
  source: PolicySource
}
type ProfileRoute = {
  tier: string
  mode: string
  ordinal?: number
  preset?: "balanced" | "pace_allowance" | "exhaust_in_order"
  preset_source?: PolicySource
  forecast_reason?: ForecastReason
  reserve?: ReserveSummary
  next: ModelTarget | null
  next_position?: number
  forecast_stale?: boolean
  targets: ModelTarget[]
}
export type RoutingProfile = { name: string; routes: ProfileRoute[]; ordinal?: number }
export type Route = {
  alias: string
  provider: string
  model: string
  reason: string
  at_ms: number | null
}
export type PanelView = {
  service: Service
  freshness: Freshness
  age_ms: number | null
  last_known: boolean
  last_service?: Service
  observed_at_ms: number | null
  last_failure: { code: FailureCode; at_ms: number | null } | null
  history_available: boolean
  recent_routes: Route[]
  quota?: Usage & {
    current: boolean
    expires_at_ms: number | null
    truncated: boolean
    targets: Target[]
  }
  dashboard?: { providers: ProviderQuota[]; profiles: RoutingProfile[]; truncated?: boolean } | null
  allowed_actions: Action[]
  pending: Action | null
  feedback?: { kind: "success" | "error"; message: string }
}

export type PanelUpdate = { type: "opened" | "status"; revision: string; model: PanelView }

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
