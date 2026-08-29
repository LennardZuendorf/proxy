import {
  activateViaHeadroomProfile,
  buildConnectionInfo,
  buildHeadroomEnv,
  checkHeadroomHealth,
  DEFAULT_PORTS,
  startHeadroom,
  writeViaHeadroomProfile,
  type Fetcher,
  type ProfileActivator,
} from "@token-stack/core"
import { configureOpencode } from "@token-stack/hook-opencode"
import { join } from "node:path"

/** Total time we give a freshly spawned headroom to start serving /health. */
export const HEADROOM_HEALTH_ATTEMPTS = 8
export const HEADROOM_HEALTH_INTERVAL_MS = 250

export interface RunUpOptions {
  cwd: string
  meridianProfilesPath: string
  stateDir: string
  log?: (line: string) => void
  /** Injected in tests so the health poll doesn't hit the network. */
  fetchFn?: Fetcher
  /** Injected in tests so profile activation doesn't hit the network. */
  activateFn?: ProfileActivator
  /** Injected in tests so the retry backoff doesn't actually sleep. */
  delayFn?: (ms: number) => Promise<void>
}

const defaultDelay = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms))

export async function runUp(options: RunUpOptions): Promise<void> {
  const {
    cwd,
    meridianProfilesPath,
    stateDir,
    log = console.log,
    fetchFn,
    activateFn,
    delayFn = defaultDelay,
  } = options
  const ports = DEFAULT_PORTS
  const info = buildConnectionInfo(ports)

  await writeViaHeadroomProfile(meridianProfilesPath, info.headroomBaseUrl)
  log(`meridian profile "via-headroom" written first in ${meridianProfilesPath}`)

  // Best effort: only a *running* Meridian can be told to switch profiles, and
  // on a fresh install there usually isn't one yet (opencode-with-claude starts
  // it later). Failure here is normal, not an error — the profile being first in
  // profiles.json is what makes it active when Meridian does start.
  const activation = await activateViaHeadroomProfile(info.claude.baseUrl, activateFn)
  log(
    activation.activated
      ? "meridian profile activated"
      : "meridian is not running yet — the profile is listed first, so it activates automatically when meridian starts",
  )

  await configureOpencode(join(cwd, "opencode.json"), { openai: info.openai })
  log(`opencode.json updated: openai -> ${info.openai.baseUrl}`)

  const env = buildHeadroomEnv({ ports })
  const { pid, logFile } = await startHeadroom({ stateDir, env })

  // startHeadroom spawns detached, so a pid alone proves nothing about whether
  // headroom is actually serving. Poll /health before claiming success.
  for (let attempt = 1; attempt <= HEADROOM_HEALTH_ATTEMPTS; attempt++) {
    const health = await checkHeadroomHealth(info.headroomBaseUrl, fetchFn)
    if (health.ok) {
      log(`headroom proxy started (pid ${pid}) and serving on ${info.headroomBaseUrl}`)
      return
    }
    if (attempt < HEADROOM_HEALTH_ATTEMPTS) await delayFn(HEADROOM_HEALTH_INTERVAL_MS)
  }

  throw new Error(
    `headroom was spawned (pid ${pid}) but never answered ${info.headroomBaseUrl}/health within ` +
      `${(HEADROOM_HEALTH_ATTEMPTS * HEADROOM_HEALTH_INTERVAL_MS) / 1000}s — check ${logFile}`,
  )
}
