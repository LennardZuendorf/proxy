import type { StackPorts } from "../types.js"

export interface HeadroomEnvOptions {
  ports: StackPorts
  baseEnv?: NodeJS.ProcessEnv
  anthropicTargetApiUrl?: string
}

export function buildHeadroomEnv(options: HeadroomEnvOptions): NodeJS.ProcessEnv {
  const { ports, baseEnv = process.env, anthropicTargetApiUrl } = options
  // HEADROOM_PORT is set from the *resolved* ports, never blindly inherited:
  // the child must bind exactly the port the rest of the stack points at.
  // `resolvePorts` is what honours an inherited `HEADROOM_PORT`, so resolving
  // first is what makes the inherited value take effect (issue #4).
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
