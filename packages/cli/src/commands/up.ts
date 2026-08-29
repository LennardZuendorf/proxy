import { buildConnectionInfo, buildHeadroomEnv, DEFAULT_PORTS, startHeadroom, writeViaHeadroomProfile } from "@token-stack/core"
import { configureOpencode } from "@token-stack/hook-opencode"
import { join } from "node:path"

export interface RunUpOptions {
  cwd: string
  meridianProfilesPath: string
  stateDir: string
  log?: (line: string) => void
}

export async function runUp(options: RunUpOptions): Promise<void> {
  const { cwd, meridianProfilesPath, stateDir, log = console.log } = options
  const ports = DEFAULT_PORTS
  const info = buildConnectionInfo(ports)

  await writeViaHeadroomProfile(meridianProfilesPath, info.headroomBaseUrl)
  log(`meridian profile "via-headroom" written to ${meridianProfilesPath}`)

  await configureOpencode(join(cwd, "opencode.json"), { openai: info.openai })
  log(`opencode.json updated: openai -> ${info.openai.baseUrl}`)

  const env = buildHeadroomEnv({ ports })
  const { pid } = await startHeadroom({ stateDir, env })
  log(`headroom proxy started (pid ${pid}) on ${info.headroomBaseUrl}`)
}
