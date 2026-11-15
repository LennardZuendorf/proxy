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

/**
 * Environment variables `resolvePorts` reads, most specific first. The
 * inherited `HEADROOM_PORT` is honoured rather than ignored: Headroom already
 * reads that name itself, and `up` used to overwrite it, so setting it could
 * not move the stack off a port that was already taken (issue #4).
 */
export const PORT_ENV_VARS = {
  headroom: ["PROXY_HEADROOM_PORT", "HEADROOM_PORT"],
  meridian: ["PROXY_MERIDIAN_PORT"],
} as const

function parsePort(raw: string, source: string): number {
  const value = raw.trim()
  // `Number("")` is 0 and `Number("  ")` too, so require digits explicitly —
  // a typo must fail loudly instead of binding the proxy to a nonsense port.
  if (!/^[0-9]+$/.test(value)) {
    throw new Error(`${source}="${raw}" is not a TCP port — set it to an integer between 1 and 65535`)
  }
  const port = Number(value)
  if (port < 1 || port > 65535) {
    throw new Error(`${source}="${raw}" is out of range — set it to an integer between 1 and 65535`)
  }
  return port
}

function pickPort(env: NodeJS.ProcessEnv, names: readonly string[]): number | undefined {
  for (const name of names) {
    const raw = env[name]
    // An empty value (`PROXY_HEADROOM_PORT=`) means "not set" — common in .env
    // files and CI matrices — not "port 0".
    if (raw === undefined || raw.trim() === "") continue
    return parsePort(raw, name)
  }
  return undefined
}

/**
 * The single source of the stack's ports, for every caller (`up`, `doctor`,
 * the harness hook). Defaults are `DEFAULT_PORTS`; `PROXY_HEADROOM_PORT` /
 * `HEADROOM_PORT` and `PROXY_MERIDIAN_PORT` override them. Resolved once per
 * process from the same environment, so what `up` writes into the user's
 * config is what `doctor` later checks.
 */
export function resolvePorts(env: NodeJS.ProcessEnv = process.env): StackPorts {
  return {
    headroom: pickPort(env, PORT_ENV_VARS.headroom) ?? DEFAULT_PORTS.headroom,
    meridian: pickPort(env, PORT_ENV_VARS.meridian) ?? DEFAULT_PORTS.meridian,
  }
}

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
