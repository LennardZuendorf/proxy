import { spawn } from "node:child_process"
import { closeSync, openSync } from "node:fs"
import { mkdir, readFile, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"

export interface SpawnedProcessHandle {
  pid?: number
  unref(): void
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
    if (child.pid === undefined) {
      throw new Error(`failed to spawn headroom: no pid assigned (see ${logFile})`)
    }
    child.unref()
    await writeFile(pidFilePath(stateDir), String(child.pid), "utf8")
    return { pid: child.pid, logFile }
  } finally {
    // The child holds its own duplicate of the descriptor once spawned.
    closeSync(logFd)
  }
}

export async function stopHeadroom(stateDir: string): Promise<{ stopped: boolean; pid?: number }> {
  const pid = await readPid(stateDir)
  if (pid === undefined) return { stopped: false }
  if (isProcessAlive(pid)) {
    process.kill(pid, "SIGTERM")
  }
  await rm(pidFilePath(stateDir), { force: true })
  return { stopped: true, pid }
}
