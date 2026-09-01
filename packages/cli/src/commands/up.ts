import {
  activateViaHeadroomProfile,
  buildConnectionInfo,
  buildHeadroomEnv,
  checkHeadroomHealth,
  DEFAULT_PORTS,
  isProcessAlive,
  readPid,
  startHeadroom,
  writeViaHeadroomProfile,
  type Fetcher,
  type ProcessSpawner,
  type ProfileActivator,
} from "@token-stack/core"
import { opencodeHook } from "@token-stack/hook-opencode"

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
  /** Injected in tests so startHeadroom doesn't spawn a real process. */
  spawnFn?: ProcessSpawner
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
    spawnFn,
  } = options
  const ports = DEFAULT_PORTS
  const info = buildConnectionInfo(ports)

  await writeViaHeadroomProfile(meridianProfilesPath, info.headroomBaseUrl)
  log(`meridian profile "via-headroom" written first in ${meridianProfilesPath}`)

  await opencodeHook.apply(info, { cwd, log })

  // Activation talks to Meridian's HTTP API and is only meaningful once
  // Headroom is actually confirmed serving — activating first (as this used
  // to) raced Headroom's own startup: any Claude Max call landing in that
  // window would connection-refuse against a profile that already pointed at
  // an unstarted proxy. See PR #1 review.
  const activateProfile = async (): Promise<void> => {
    const activation = await activateViaHeadroomProfile(info.claude.baseUrl, activateFn)
    log(
      activation.activated
        ? "meridian profile activated"
        : "meridian is not running yet — the profile is listed first, so it activates automatically when meridian starts",
    )
  }

  // Re-run safety: if a prior `up` left a healthy headroom running, starting
  // a second one is neither possible (the port is taken) nor useful — treat
  // it as success instead of propagating startHeadroom's "already running"
  // throw for what is, from the user's perspective, an ordinary re-run.
  const existingPid = await readPid(stateDir)
  if (existingPid !== undefined && isProcessAlive(existingPid)) {
    const alreadyHealthy = await checkHeadroomHealth(info.headroomBaseUrl, fetchFn)
    if (alreadyHealthy.ok) {
      log(`headroom proxy already running (pid ${existingPid}) and healthy at ${info.headroomBaseUrl}`)
      await activateProfile()
      return
    }
    throw new Error(
      `a headroom process is already recorded (pid ${existingPid}) but is not answering ${info.headroomBaseUrl}/health — ` +
        `run "token-stack down" first, then "token-stack up" again`,
    )
  }

  const env = buildHeadroomEnv({ ports })
  const { pid, logFile } = await startHeadroom({ stateDir, env, spawnFn })

  // startHeadroom spawns detached, so a pid alone proves nothing about whether
  // headroom is actually serving. Poll /health before claiming success.
  for (let attempt = 1; attempt <= HEADROOM_HEALTH_ATTEMPTS; attempt++) {
    if (!isProcessAlive(pid)) {
      throw new Error(`headroom (pid ${pid}) exited before answering ${info.headroomBaseUrl}/health — check ${logFile}`)
    }
    const health = await checkHeadroomHealth(info.headroomBaseUrl, fetchFn)
    if (health.ok) {
      log(`headroom proxy started (pid ${pid}) and serving on ${info.headroomBaseUrl}`)
      await activateProfile()
      return
    }
    if (attempt < HEADROOM_HEALTH_ATTEMPTS) await delayFn(HEADROOM_HEALTH_INTERVAL_MS)
  }

  throw new Error(
    `headroom was spawned (pid ${pid}) but never answered ${info.headroomBaseUrl}/health within ` +
      `${(HEADROOM_HEALTH_ATTEMPTS * HEADROOM_HEALTH_INTERVAL_MS) / 1000}s — check ${logFile}`,
  )
}
