import type { StackPorts } from "../types.js"

export interface HeadroomEnvOptions {
  ports: StackPorts
  baseEnv?: NodeJS.ProcessEnv
  anthropicTargetApiUrl?: string
}

export function buildHeadroomEnv(options: HeadroomEnvOptions): NodeJS.ProcessEnv {
  const { ports, baseEnv = process.env, anthropicTargetApiUrl } = options
  const env: NodeJS.ProcessEnv = {
    ...baseEnv,
    HEADROOM_PORT: String(ports.headroom),
    HEADROOM_HOST: "127.0.0.1",
    HEADROOM_BEACON: "off",
  }
  if (anthropicTargetApiUrl) {
    env.ANTHROPIC_TARGET_API_URL = anthropicTargetApiUrl
  }
  return env
}
