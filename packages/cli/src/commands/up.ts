import {
  activateViaHeadroomProfile,
  buildConnectionInfo,
  buildHeadroomEnv,
  checkHeadroomHealth,
  isProcessAlive,
  readPid,
  readProfiles,
  resolvePorts,
  startHeadroom,
  stopHeadroom,
  writeViaHeadroomProfile,
  type Fetcher,
  type ProcessSpawner,
  type ProfileActivator,
  type StackPorts,
} from "@proxy/core"
import { opencodeHook } from "@proxy/hook-opencode"
import { readFile, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"

/** Total time we give a freshly spawned headroom to start serving /health. */
export const HEADROOM_HEALTH_ATTEMPTS = 8
export const HEADROOM_HEALTH_INTERVAL_MS = 250

export interface RunUpOptions {
  cwd: string
  meridianProfilesPath: string
  stateDir: string
  /** Resolved stack ports. Defaults to `resolvePorts()`, i.e. the environment. */
  ports?: StackPorts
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

interface FileSnapshot {
  path: string
  existed: boolean
  bytes: Buffer
}

async function snapshotFile(path: string): Promise<FileSnapshot> {
  try {
    return { path, existed: true, bytes: await readFile(path) }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return { path, existed: false, bytes: Buffer.alloc(0) }
    }
    throw error
  }
}

/**
 * Put a file back exactly as it was, byte for byte. A file that did not exist
 * before is removed again (an empty parent directory is left alone — harmless,
 * and removing it could race another writer).
 */
async function restoreFile(snapshot: FileSnapshot): Promise<void> {
  if (!snapshot.existed) {
    await rm(snapshot.path, { force: true })
    return
  }
  await writeFile(snapshot.path, snapshot.bytes)
}

export async function runUp(options: RunUpOptions): Promise<void> {
  const {
    cwd,
    meridianProfilesPath,
    stateDir,
    ports: portsOption,
    log = console.log,
    fetchFn,
    activateFn,
    delayFn = defaultDelay,
    spawnFn,
  } = options
  const ports = portsOption ?? resolvePorts()
  const info = buildConnectionInfo(ports)

  // Validate the user's profiles file before anything else: a non-array or
  // unparseable file must abort `up` with the actionable error `readProfiles`
  // throws, *before* headroom is spawned and before either config file is
  // touched. Previously the only read happened inside the writer, which
  // replaced an object-shaped file with a single entry (issue #3).
  await readProfiles(meridianProfilesPath)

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

  /**
   * Write both config files, only ever called once headroom is confirmed
   * serving. A failed start used to leave opencode.json pointing at a dead
   * 127.0.0.1:8787 (the default port), breaking the user's editor — worse than
   * not running `up` at all. If either write fails the *pair* is rolled back
   * from the snapshots, so profiles.json is never left rewritten while
   * opencode.json still points somewhere else.
   *
   * `join(cwd, "opencode.json")` is the path the opencode hook writes; keeping
   * the two list entries together is what makes the rollback a pair operation.
   */
  const writeConfigs = async (): Promise<void> => {
    const configPaths = [meridianProfilesPath, join(cwd, "opencode.json")]
    const snapshots = await Promise.all(configPaths.map(snapshotFile))
    try {
      await writeViaHeadroomProfile(meridianProfilesPath, info.headroomBaseUrl)
      log(`meridian profile "via-headroom" written first in ${meridianProfilesPath}`)
      await opencodeHook.apply(info, { cwd, log })
    } catch (error) {
      await Promise.all(snapshots.map(restoreFile))
      log(`could not apply the proxy config — restored ${configPaths.join(" and ")} to their previous contents`)
      throw error
    }
  }

  /**
   * Never leave a live-but-unverified headroom — or the pidfile that records
   * it — behind: the next `up` would refuse with "run proxy down first", which
   * is exactly the trap (issue #3) a failed start must not set.
   */
  const stopSpawnedHeadroom = async (pid: number): Promise<void> => {
    await stopHeadroom(stateDir, { delayFn })
    log(`stopped headroom (pid ${pid}) and removed its pidfile — the next "proxy up" starts clean`)
  }

  const failStart = async (pid: number, message: string): Promise<never> => {
    await stopSpawnedHeadroom(pid)
    throw new Error(`${message} — the spawned headroom was stopped and your config files were left unchanged`)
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
      // Still (re)write the config: a re-run is how a user repairs an
      // opencode.json they edited by hand. Nothing is spawned here, so a
      // write failure must not stop a headroom this run did not start.
      await writeConfigs()
      await activateProfile()
      return
    }
    throw new Error(
      `a headroom process is already recorded (pid ${existingPid}) but is not answering ${info.headroomBaseUrl}/health — ` +
        `run "proxy down" first, then "proxy up" again`,
    )
  }

  const env = buildHeadroomEnv({ ports })
  const { pid, logFile } = await startHeadroom({ stateDir, env, spawnFn })

  // startHeadroom spawns detached, so a pid alone proves nothing about whether
  // headroom is actually serving. Poll /health before claiming success — and
  // before writing anything into the user's config.
  for (let attempt = 1; attempt <= HEADROOM_HEALTH_ATTEMPTS; attempt++) {
    if (!isProcessAlive(pid)) {
      return await failStart(
        pid,
        `headroom (pid ${pid}) exited before answering ${info.headroomBaseUrl}/health — check ${logFile}`,
      )
    }
    const health = await checkHeadroomHealth(info.headroomBaseUrl, fetchFn)
    if (health.ok) {
      try {
        await writeConfigs()
      } catch (error) {
        await stopSpawnedHeadroom(pid)
        throw error
      }
      log(`headroom proxy started (pid ${pid}) and serving on ${info.headroomBaseUrl}`)
      await activateProfile()
      return
    }
    if (attempt < HEADROOM_HEALTH_ATTEMPTS) await delayFn(HEADROOM_HEALTH_INTERVAL_MS)
  }

  await failStart(
    pid,
    `headroom was spawned (pid ${pid}) but never answered ${info.headroomBaseUrl}/health within ` +
      `${(HEADROOM_HEALTH_ATTEMPTS * HEADROOM_HEALTH_INTERVAL_MS) / 1000}s — check ${logFile}`,
  )
}
