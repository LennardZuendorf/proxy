import { spawn } from "node:child_process"
import { mkdir, readFile, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"

export interface SpawnedProcessHandle {
  pid?: number
  unref(): void
}

export type ProcessSpawner = (
  command: string,
  args: string[],
  options: { env: NodeJS.ProcessEnv; detached: boolean; stdio: "ignore" },
) => SpawnedProcessHandle

export interface HeadroomProcessOptions {
  stateDir: string
  env: NodeJS.ProcessEnv
  spawnFn?: ProcessSpawner
}

function pidFilePath(stateDir: string): string {
  return join(stateDir, "headroom.pid")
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

export async function startHeadroom(options: HeadroomProcessOptions): Promise<{ pid: number }> {
  const { stateDir, env, spawnFn = spawn as unknown as ProcessSpawner } = options
  await mkdir(stateDir, { recursive: true })

  const existing = await readPid(stateDir)
  if (existing !== undefined && isProcessAlive(existing)) {
    throw new Error(`headroom already running (pid ${existing})`)
  }

  const child = spawnFn("headroom", ["proxy"], { env, detached: true, stdio: "ignore" })
  if (child.pid === undefined) {
    throw new Error("failed to spawn headroom: no pid assigned")
  }
  child.unref()
  await writeFile(pidFilePath(stateDir), String(child.pid), "utf8")
  return { pid: child.pid }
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
