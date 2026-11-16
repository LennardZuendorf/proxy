import { spawn } from "node:child_process"
import { closeSync, openSync } from "node:fs"
import { access, mkdir, readFile, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"

export interface SpawnedProcessHandle {
  pid?: number
  unref(): void
  once?(event: "error", listener: (error: NodeJS.ErrnoException) => void): this
  once?(event: "spawn", listener: () => void): this
}

export interface SpawnerOptions {
  env: NodeJS.ProcessEnv
  detached: boolean
  /**
   * `["ignore", <stdout fd>, <stderr fd>]` — headroom's own output is redirected
   * into `<stateDir>/headroom.log` so a failed start leaves something findable.
   */
  stdio: Array<"ignore" | number>
  /** The log file the stdout/stderr descriptors point at, for diagnostics/tests. */
  logFile: string
}

export type ProcessSpawner = (command: string, args: string[], options: SpawnerOptions) => SpawnedProcessHandle

export interface HeadroomProcessOptions {
  stateDir: string
  env: NodeJS.ProcessEnv
  spawnFn?: ProcessSpawner
}

function pidFilePath(stateDir: string): string {
  return join(stateDir, "headroom.pid")
}

export function headroomLogPath(stateDir: string): string {
  return join(stateDir, "headroom.log")
}

/** Where the pid of the headroom this stack started is recorded. */
export function headroomPidPath(stateDir: string): string {
  return pidFilePath(stateDir)
}

export async function readPid(stateDir: string): Promise<number | undefined> {
  try {
    const raw = await readFile(pidFilePath(stateDir), "utf8")
    const pid = Number.parseInt(raw.trim(), 10)
    return Number.isNaN(pid) ? undefined : pid
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined
    throw error
  }
}

/**
 * The three states a pidfile can be in — which `readPid` deliberately flattens
 * to `pid | undefined`. `doctor` needs the difference: a *missing* pidfile and a
 * pidfile naming a pid that is gone are different diagnoses (issue: `doctor`
 * reported `[ok] headroom-health` on a box with no pidfile at all, while
 * `srv-hermes-webui` answered 8787).
 */
export type HeadroomPidRecord =
  | { state: "running"; pid: number }
  | { state: "stale"; pid?: number }
  | { state: "absent" }

export async function readPidRecord(stateDir: string): Promise<HeadroomPidRecord> {
  const pid = await readPid(stateDir)
  if (pid !== undefined) return isProcessAlive(pid) ? { state: "running", pid } : { state: "stale", pid }
  // No usable pid in the file: either there is no file at all, or one exists
  // with contents we cannot read a pid out of. Both are "not running", but the
  // message must say which, so probe for the file rather than guess.
  try {
    await access(pidFilePath(stateDir))
    return { state: "stale" }
  } catch {
    return { state: "absent" }
  }
}

export function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch {
    return false
  }
}

export async function startHeadroom(options: HeadroomProcessOptions): Promise<{ pid: number; logFile: string }> {
  const { stateDir, env, spawnFn = spawn as unknown as ProcessSpawner } = options
  await mkdir(stateDir, { recursive: true })

  const existing = await readPid(stateDir)
  if (existing !== undefined && isProcessAlive(existing)) {
    throw new Error(`headroom already running (pid ${existing})`)
  }

  // Point the detached child's stdout/stderr at a log file instead of
  // discarding them: with `stdio: "ignore"` a headroom that died on startup left
  // no trace anywhere. `openSync` is the standard Node way to hand spawn a real
  // descriptor — it opens a file for the *child*, it is not application I/O.
  const logFile = headroomLogPath(stateDir)
  const logFd = openSync(logFile, "a")
  try {
    const child = spawnFn("headroom", ["proxy"], {
      env,
      detached: true,
      stdio: ["ignore", logFd, logFd],
      logFile,
    })
    if (child.pid === undefined && child.once) await new Promise<void>((resolve, reject) => {
      child.once!("error", (error) => reject(new Error(`failed to spawn headroom: ${error.message} (see ${logFile})`)))
      child.once!("spawn", resolve)
    })
    if (child.pid === undefined) throw new Error(`failed to spawn headroom: no pid assigned (see ${logFile})`)
    child.unref()
    await writeFile(pidFilePath(stateDir), String(child.pid), "utf8")
    return { pid: child.pid, logFile }
  } finally {
    // The child holds its own duplicate of the descriptor once spawned.
    closeSync(logFd)
  }
}

export interface StopHeadroomOptions {
  /** Injected in tests so polling doesn't actually sleep. */
  delayFn?: (ms: number) => Promise<void>
  pollAttempts?: number
  pollIntervalMs?: number
}

export interface StopHeadroomResult {
  /**
   * True only when a *live* process was signalled. A pidfile pointing at a pid
   * that is already gone is cleaned up and reported as "was not running" — the
   * old code said `stopped (pid N)` for a process that never ran (issue #16).
   */
  stopped: boolean
  pid?: number
  forced?: boolean
  /** A pidfile existed, but its pid was already gone. */
  alreadyDead?: boolean
}

const DEFAULT_STOP_POLL_ATTEMPTS = 5
const DEFAULT_STOP_POLL_INTERVAL_MS = 100

/**
 * SIGTERM, then poll for real exit before declaring victory — the previous
 * version sent SIGTERM and immediately deleted the pidfile, so `down` could
 * report "stopped" for a process that hadn't actually exited yet, and a fast
 * `down` → `up` cycle could have `up` start a second instance alongside a
 * still-running one. Escalates to SIGKILL if the process outlives the poll
 * budget, and always removes the pidfile in the end either way — a stuck
 * headroom is a headroom-in-need-of-SIGKILL, not a permanently-inert record.
 */
export async function stopHeadroom(
  stateDir: string,
  options: StopHeadroomOptions = {},
): Promise<StopHeadroomResult> {
  const {
    delayFn = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms)),
    pollAttempts = DEFAULT_STOP_POLL_ATTEMPTS,
    pollIntervalMs = DEFAULT_STOP_POLL_INTERVAL_MS,
  } = options
  const pid = await readPid(stateDir)
  if (pid === undefined) return { stopped: false }

  // A recorded pid that is already gone is a stale record, not a stop we
  // performed: signalling nothing and then claiming "stopped (pid N)" is how
  // `down` used to report a headroom that had died on its own (issue #16).
  if (!isProcessAlive(pid)) {
    await rm(pidFilePath(stateDir), { force: true })
    return { stopped: false, pid, alreadyDead: true }
  }

  let forced = false
  process.kill(pid, "SIGTERM")
  let exited = false
  for (let attempt = 0; attempt < pollAttempts; attempt++) {
    if (!isProcessAlive(pid)) {
      exited = true
      break
    }
    await delayFn(pollIntervalMs)
  }
  if (!exited && isProcessAlive(pid)) {
    process.kill(pid, "SIGKILL")
    forced = true
  }
  await rm(pidFilePath(stateDir), { force: true })
  return { stopped: true, pid, forced }
}
