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
