import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { writeSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  headroomLogPath,
  headroomPidPath,
  isProcessAlive,
  readPid,
  readPidRecord,
  startHeadroom,
  stopHeadroom,
  type SpawnedProcessHandle,
  type SpawnerOptions,
} from "../../src/headroom/process.js"

describe("headroom process lifecycle", () => {
  let stateDir: string

  beforeEach(async () => {
    stateDir = await mkdtemp(join(tmpdir(), "proxy-"))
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

  it("reports an ENOENT spawn error with the binary and log path", async () => {
    const spawnFn = () => {
      const listeners: Record<string, (...args: never[]) => void> = {}
      const handle: SpawnedProcessHandle = {
        pid: undefined,
        unref: () => {},
        once(event, listener) {
          listeners[event] = listener as (...args: never[]) => void
          return this
        },
      }
      queueMicrotask(() => listeners.error?.(Object.assign(new Error("spawn headroom ENOENT"), { code: "ENOENT" }) as never))
      return handle
    }

    await expect(startHeadroom({ stateDir, env: {}, spawnFn })).rejects.toThrow(
      `failed to spawn headroom: spawn headroom ENOENT (see ${join(stateDir, "headroom.log")})`,
    )
  })

  it("redirects the child's stdout/stderr into <stateDir>/headroom.log instead of discarding them", async () => {
    let seen: SpawnerOptions | undefined
    const spawnFn = (_command: string, _args: string[], options: SpawnerOptions) => {
      seen = options
      // Stand in for the child writing to the stdout descriptor it inherited.
      writeSync(options.stdio[1] as number, "headroom: boom\n")
      return { pid: 4242, unref: () => {} }
    }

    const result = await startHeadroom({ stateDir, env: {}, spawnFn })

    const logFile = join(stateDir, "headroom.log")
    expect(headroomLogPath(stateDir)).toBe(logFile)
    expect(result.logFile).toBe(logFile)
    expect(seen!.logFile).toBe(logFile)
    expect(seen!.detached).toBe(true)
    // stdin ignored; stdout and stderr are the *same* real descriptor.
    expect(seen!.stdio[0]).toBe("ignore")
    expect(typeof seen!.stdio[1]).toBe("number")
    expect(seen!.stdio[1]).toBe(seen!.stdio[2])
    // ...and that descriptor really is the log file.
    expect(await readFile(logFile, "utf8")).toContain("headroom: boom")
  })

  it("appends to an existing headroom.log rather than truncating it", async () => {
    const spawnFn = (_command: string, _args: string[], options: SpawnerOptions) => {
      writeSync(options.stdio[1] as number, "run\n")
      return { pid: 4242, unref: () => {} }
    }

    await startHeadroom({ stateDir, env: {}, spawnFn })
    await stopHeadroom(stateDir)
    await startHeadroom({ stateDir, env: {}, spawnFn })

    expect(await readFile(join(stateDir, "headroom.log"), "utf8")).toBe("run\nrun\n")
  })

  it("refuses to start a second time while the recorded pid is alive", async () => {
    const spawnFn = () => ({ pid: process.pid, unref: () => {} })
    await startHeadroom({ stateDir, env: {}, spawnFn })

    await expect(startHeadroom({ stateDir, env: {}, spawnFn })).rejects.toThrow(/already running/)
  })

  it("readPid returns undefined when no pidfile exists", async () => {
    expect(await readPid(stateDir)).toBeUndefined()
  })

  it("readPidRecord tells an absent pidfile from a stale one — the difference doctor has to report", async () => {
    expect(await readPidRecord(stateDir)).toEqual({ state: "absent" })

    await writeFile(headroomPidPath(stateDir), String(process.pid), "utf8")
    expect(await readPidRecord(stateDir)).toEqual({ state: "running", pid: process.pid })

    await writeFile(headroomPidPath(stateDir), "999999999", "utf8")
    expect(await readPidRecord(stateDir)).toEqual({ state: "stale", pid: 999_999_999 })

    // An unreadable pid is still a record that says "there was a headroom".
    await writeFile(headroomPidPath(stateDir), "not a pid", "utf8")
    expect(await readPidRecord(stateDir)).toEqual({ state: "stale" })
  })

  it("isProcessAlive is true for the current process and false for an invalid pid", () => {
    expect(isProcessAlive(process.pid)).toBe(true)
    expect(isProcessAlive(999_999_999)).toBe(false)
  })

  it("stopHeadroom escalates to SIGKILL when the process outlives the poll budget", async () => {
    const spawnFn = () => ({ pid: process.pid, unref: () => {} })
    await startHeadroom({ stateDir, env: {}, spawnFn })

    // process.pid is the real, still-running test process — stopHeadroom can
    // never observe it "exiting", so with a 1-attempt budget it always
    // escalates. Intercept both signals so the test doesn't kill itself.
    const originalKill = process.kill.bind(process)
    const signalsSent: Array<string | number | undefined> = []
    process.kill = ((pid: number, signal?: string | number) => {
      if (pid === process.pid && (signal === "SIGTERM" || signal === "SIGKILL")) {
        signalsSent.push(signal)
        return true
      }
      return originalKill(pid, signal)
    }) as typeof process.kill

    try {
      const result = await stopHeadroom(stateDir, { pollAttempts: 1, pollIntervalMs: 0, delayFn: async () => {} })
      expect(result).toEqual({ stopped: true, pid: process.pid, forced: true })
      expect(signalsSent).toEqual(["SIGTERM", "SIGKILL"])
      expect(await readPid(stateDir)).toBeUndefined()
    } finally {
      process.kill = originalKill
    }
  })

  it("stopHeadroom cleans up the pidfile without signaling and reports that it was not running when the recorded process is already gone", async () => {
    await writeFile(join(stateDir, "headroom.pid"), "999999999", "utf8")
    const result = await stopHeadroom(stateDir)
    // `stopped: true` here used to make `down` print "headroom proxy stopped
    // (pid 999999999)" for a process that was never alive (issue #16).
    expect(result).toEqual({ stopped: false, pid: 999_999_999, alreadyDead: true })
    expect(await readPid(stateDir)).toBeUndefined()
  })

  it("stopHeadroom reports nothing to stop when no pidfile exists", async () => {
    expect(await stopHeadroom(stateDir)).toEqual({ stopped: false })
  })
})
