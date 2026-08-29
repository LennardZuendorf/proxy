import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  isProcessAlive,
  readPid,
  startHeadroom,
  stopHeadroom,
  type SpawnedProcessHandle,
} from "../../src/headroom/process.js"

describe("headroom process lifecycle", () => {
  let stateDir: string

  beforeEach(async () => {
    stateDir = await mkdtemp(join(tmpdir(), "token-stack-"))
  })

  afterEach(async () => {
    await rm(stateDir, { recursive: true, force: true })
  })

  it("writes a pidfile from the spawned process's pid", async () => {
    const fakeHandle: SpawnedProcessHandle = { pid: 4242, unref: () => {} }
    const spawnFn = () => fakeHandle

    const result = await startHeadroom({ stateDir, env: {}, spawnFn })

    expect(result.pid).toBe(4242)
    expect(await readPid(stateDir)).toBe(4242)
  })

  it("refuses to start a second time while the recorded pid is alive", async () => {
    const spawnFn = () => ({ pid: process.pid, unref: () => {} })
    await startHeadroom({ stateDir, env: {}, spawnFn })

    await expect(startHeadroom({ stateDir, env: {}, spawnFn })).rejects.toThrow(/already running/)
  })

  it("readPid returns undefined when no pidfile exists", async () => {
    expect(await readPid(stateDir)).toBeUndefined()
  })

  it("isProcessAlive is true for the current process and false for an invalid pid", () => {
    expect(isProcessAlive(process.pid)).toBe(true)
    expect(isProcessAlive(999_999_999)).toBe(false)
  })

  it("stopHeadroom removes the pidfile and reports the pid it stopped", async () => {
    const spawnFn = () => ({ pid: process.pid, unref: () => {} })
    await startHeadroom({ stateDir, env: {}, spawnFn })

    // Replace SIGTERM delivery with a no-op so the test doesn't kill the test runner:
    const originalKill = process.kill.bind(process)
    process.kill = ((pid: number, signal?: string | number) => {
      if (pid === process.pid && signal === "SIGTERM") return true
      return originalKill(pid, signal)
    }) as typeof process.kill

    try {
      const result = await stopHeadroom(stateDir)
      expect(result).toEqual({ stopped: true, pid: process.pid })
      expect(await readPid(stateDir)).toBeUndefined()
    } finally {
      process.kill = originalKill
    }
  })

  it("stopHeadroom reports nothing to stop when no pidfile exists", async () => {
    expect(await stopHeadroom(stateDir)).toEqual({ stopped: false })
  })
})
