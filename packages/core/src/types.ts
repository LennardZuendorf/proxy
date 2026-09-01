export interface ProviderRoute {
  baseUrl: string
  headers?: Record<string, string>
}

export interface ConnectionInfo {
  claude: { baseUrl: string }
  openai: ProviderRoute
  headroomBaseUrl: string
}

export interface StackPorts {
  headroom: number
  meridian: number
}

export const DEFAULT_PORTS: StackPorts = { headroom: 8787, meridian: 3456 }

export interface DoctorCheckResult {
  name: string
  ok: boolean
  message: string
}

export type DoctorCheck = () => Promise<DoctorCheckResult>

/**
 * Reachable (unit-tested via `buildConnectionInfo`/`configureOpencode`'s
 * `extra` param) but not wired to any CLI flag yet: `up`/`dispatch` never
 * pass `extra` routes, and there's no argument parser that could. This is the
 * contract's home for `x-headroom-base-url`-routed compat providers
 * (OpenRouter etc.) — left in place rather than removed, but not a sign the
 * feature is otherwise done (see PR #1 review).
 */
export function compatRoute(headroomBaseUrl: string, upstreamBaseUrl: string): ProviderRoute {
  return {
    baseUrl: `${headroomBaseUrl}/v1`,
    headers: { "x-headroom-base-url": upstreamBaseUrl },
  }
}

export function buildConnectionInfo(ports: StackPorts): ConnectionInfo {
  const headroomBaseUrl = `http://127.0.0.1:${ports.headroom}`
  return {
    claude: { baseUrl: `http://127.0.0.1:${ports.meridian}` },
    openai: { baseUrl: `${headroomBaseUrl}/v1` },
    headroomBaseUrl,
  }
}
