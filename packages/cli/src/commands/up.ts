import {
  activateViaHeadroomProfile,
  buildConnectionInfo,
  buildHeadroomEnv,
  checkHeadroomHealth,
  classifyListener,
  isProcessAlive,
  readPid,
  readProfiles,
  resolvePorts,
  startHeadroom,
  stopHeadroom,
  writeViaHeadroomProfile,
  type Fetcher,
  type ListenerAttribution,
  type ProcessSpawner,
  type ProfileActivator,
  type StackPorts,
} from "@proxy/core"
import { opencodeHook } from "@proxy/hook-opencode"
import { readFile, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"

/**
 * Total time we give a freshly spawned headroom to start serving /health.
 *
 * Measured against the real thing, not a stand-in: `headroom-ai==0.42.0` on this
 * host answers /health 8.3s after spawn, and that is with its models already
 * downloaded. The budget used to be 8 x 250ms = 2s, which no real headroom can
 * meet — every `up` on a real install failed with "never answered /health",
 * stopped a healthy-becoming headroom, and exited 1. A cold first start is
 * slower still (it fetches and loads its ONNX/Kompress models), so the wait is
 * a minute: long enough for a cold start, short enough that a genuinely broken
 * install still fails inside one human's patience.
 */
export const HEADROOM_HEALTH_ATTEMPTS = 240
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
  /**
   * Injected in tests so the readiness check doesn't depend on the listening
   * sockets of the machine running the suite. Defaults to `classifyListener`
   * against the resolved headroom port.
   */
  identifyFn?: (childPid: number) => ListenerAttribution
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
    identifyFn,
  } = options
  const ports = portsOption ?? resolvePorts()
  const info = buildConnectionInfo(ports)

  /**
   * Which process is actually serving the headroom port? A 200 proves *a*
   * responder exists — it says nothing about whether it is the headroom we just
   * started (issue #16: `srv-hermes-webui` answered the poll on 8787, so `up`
   * rewrote both config files at a different service while the spawned headroom
   * sat dead in its log with `EADDRINUSE`).
   *
   * `classifyListener` answers that from the listening socket: our child, a
   * process it spawned, someone else, or "cannot tell" on a platform where we
   * may not inspect `/proc`. A classification failure is reported as "unknown",
   * never as "foreign" — a broken probe must not fail a healthy start.
   */
  const identify = (expectedPid: number): ListenerAttribution => {
    if (identifyFn !== undefined) return identifyFn(expectedPid)
    try {
      return classifyListener(ports.headroom, expectedPid)
    } catch {
      return { status: "unknown" }
    }
  }

  /**
   * The message a user gets when the port belongs to something else. It names
   * the occupant and the escape hatch (issue #4's override), because on this
   * kind of host the fix is to move the stack, not to fight the other service.
   */
  const foreignPortMessage = (
    expectedPid: number,
    attribution: Extract<ListenerAttribution, { status: "foreign" }>,
  ): string =>
    `port ${ports.headroom} is owned by pid ${attribution.pid ?? "an unidentified process"}, which is not the headroom we expected (pid ${expectedPid}) — ` +
    `something else is already serving there. Stop it, or move the stack instead: PROXY_HEADROOM_PORT=<free port> proxy up`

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
    const { stopped } = await stopHeadroom(stateDir, { delayFn })
    log(
      stopped
        ? `stopped headroom (pid ${pid}) and removed its pidfile — the next "proxy up" starts clean`
        : `headroom (pid ${pid}) was not running — removed the stale pidfile, so the next "proxy up" starts clean`,
    )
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
      // Same rule as the fresh-start poll: a 200 from a foreign process must not
      // be mistaken for our recorded headroom (issue #16). Nothing has been
      // written yet, so this failure leaves the user's configs alone.
      const attribution = identify(existingPid)
      if (attribution.status === "foreign") throw new Error(foreignPortMessage(existingPid, attribution))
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
      // The 200 could have come from anything listening on the port (issue #16).
      // Prove the responder is our headroom before a single config byte is
      // written: either the listening socket belongs to our child, or — when the
      // OS will not tell us who owns it — the child must still be alive after
      // the responder has had time to answer again. A headroom that lost the
      // port to something else dies immediately with EADDRINUSE, so this second
      // check closes the race on platforms without /proc.
      const attribution = identify(pid)
      if (attribution.status === "foreign") {
        return await failStart(pid, foreignPortMessage(pid, attribution))
      }
      if (attribution.status === "unknown") {
        await delayFn(HEADROOM_HEALTH_INTERVAL_MS)
        if (!isProcessAlive(pid)) {
          return await failStart(
            pid,
            `headroom (pid ${pid}) exited during the readiness poll — something else answered ${info.headroomBaseUrl}/health before it did; check ${logFile}`,
          )
        }
      }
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
    // A minute of silence reads as a hang, so say once that we are still
    // waiting — after the first miss, not before, so a fast start stays quiet.
    if (attempt === 1) {
      log(
        `waiting up to ${(HEADROOM_HEALTH_ATTEMPTS * HEADROOM_HEALTH_INTERVAL_MS) / 1000}s for headroom to answer ` +
          `${info.headroomBaseUrl}/health — a cold start loads its models`,
      )
    }
    if (attempt < HEADROOM_HEALTH_ATTEMPTS) await delayFn(HEADROOM_HEALTH_INTERVAL_MS)
  }

  await failStart(
    pid,
    `headroom was spawned (pid ${pid}) but never answered ${info.headroomBaseUrl}/health within ` +
      `${(HEADROOM_HEALTH_ATTEMPTS * HEADROOM_HEALTH_INTERVAL_MS) / 1000}s — check ${logFile}`,
  )
}
