import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runUp } from "../../src/commands/up.js"

describe("runUp", () => {
  let cwd: string
  let stateDir: string
  let meridianProfilesPath: string
  let binDir: string
  let originalPath: string | undefined

  // Injected collaborators so no test touches the network or really sleeps.
  const healthyFetch = async () => ({ ok: true, status: 200, text: async () => "" })
  const unhealthyFetch = async () => {
    throw new Error("ECONNREFUSED")
  }
  const noDelay = async () => {}
  const meridianDown = async () => {
    throw new Error("ECONNREFUSED")
  }

  beforeEach(async () => {
    cwd = await mkdtemp(join(tmpdir(), "token-stack-up-cwd-"))
    stateDir = await mkdtemp(join(tmpdir(), "token-stack-up-state-"))
    meridianProfilesPath = join(await mkdtemp(join(tmpdir(), "token-stack-up-meridian-")), "profiles.json")
    binDir = await mkdtemp(join(tmpdir(), "token-stack-up-bin-"))

    // A fake `headroom` executable standing in for the real Python CLI: it
    // just sleeps, so startHeadroom's spawn call succeeds and the pid is real.
    const fakeHeadroomPath = join(binDir, "headroom")
    await writeFile(fakeHeadroomPath, "#!/bin/sh\nsleep 60\n", "utf8")
    await chmod(fakeHeadroomPath, 0o755)

    originalPath = process.env.PATH
    process.env.PATH = `${binDir}:${originalPath}`
  })

  afterEach(async () => {
    process.env.PATH = originalPath
    // Kill whatever the test spawned, if anything. startHeadroom spawns
    // detached, so the child leads its own process group — kill the whole group
    // (negative pid) or the fake shell's own `sleep` child is orphaned.
    try {
      const pidRaw = await readFile(join(stateDir, "headroom.pid"), "utf8")
      const pid = Number.parseInt(pidRaw, 10)
      try {
        process.kill(-pid, "SIGKILL")
      } catch {
        process.kill(pid, "SIGKILL")
      }
    } catch {
      // no pidfile, or the process is already gone
    }
    await rm(cwd, { recursive: true, force: true })
    await rm(stateDir, { recursive: true, force: true })
    await rm(binDir, { recursive: true, force: true })
  })

  it("writes the meridian profile, configures opencode.json, and starts headroom", async () => {
    const lines: string[] = []
    await runUp({
      cwd,
      meridianProfilesPath,
      stateDir,
      log: (line) => lines.push(line),
      fetchFn: healthyFetch,
      activateFn: meridianDown,
      delayFn: noDelay,
    })

    const profiles = JSON.parse(await readFile(meridianProfilesPath, "utf8"))
    expect(profiles).toEqual([{ id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787" }])

    const opencodeConfig = JSON.parse(await readFile(join(cwd, "opencode.json"), "utf8"))
    expect(opencodeConfig.plugin).toEqual(["opencode-with-claude"])
    expect(opencodeConfig.provider.openai.options.baseURL).toBe("http://127.0.0.1:8787/v1")

    expect(lines.some((line) => line.includes("headroom proxy started"))).toBe(true)
  })

  it("writes the via-headroom profile FIRST when the user already has one", async () => {
    await writeFile(meridianProfilesPath, JSON.stringify([{ id: "personal", type: "claude-max" }]), "utf8")

    await runUp({
      cwd,
      meridianProfilesPath,
      stateDir,
      log: () => {},
      fetchFn: healthyFetch,
      activateFn: meridianDown,
      delayFn: noDelay,
    })

    const profiles = JSON.parse(await readFile(meridianProfilesPath, "utf8"))
    expect(profiles.map((p: { id: string }) => p.id)).toEqual(["via-headroom", "personal"])
  })

  describe("meridian profile activation", () => {
    it("POSTs the activation request and reports success when meridian is running", async () => {
      const calls: Array<{ url: string; init: { method: string; body: string } }> = []
      const lines: string[] = []

      await runUp({
        cwd,
        meridianProfilesPath,
        stateDir,
        log: (line) => lines.push(line),
        fetchFn: healthyFetch,
        delayFn: noDelay,
        activateFn: async (url, init) => {
          calls.push({ url, init })
          return { ok: true, status: 200 }
        },
      })

      expect(calls).toHaveLength(1)
      expect(calls[0].url).toBe("http://127.0.0.1:3456/profiles/active")
      expect(calls[0].init.method).toBe("POST")
      expect(JSON.parse(calls[0].init.body)).toEqual({ id: "via-headroom" })
      expect(lines).toContain("meridian profile activated")
    })

    it("completes successfully with a neutral note when meridian is not running", async () => {
      const lines: string[] = []

      await expect(
        runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: (line) => lines.push(line),
          fetchFn: healthyFetch,
          delayFn: noDelay,
          activateFn: meridianDown,
        }),
      ).resolves.toBeUndefined()

      const note = lines.find((line) => line.includes("meridian is not running yet"))
      expect(note).toBeDefined()
      expect(note).toContain("activates automatically")
      // Not phrased as a failure.
      expect(lines.some((line) => /fail|error/i.test(line))).toBe(false)
      // The rest of `up` still ran.
      expect(lines.some((line) => line.includes("headroom proxy started"))).toBe(true)
    })
  })

  describe("headroom health verification", () => {
    it("only claims success once /health answers", async () => {
      let calls = 0
      const eventuallyHealthy = async () => {
        calls++
        if (calls < 3) throw new Error("ECONNREFUSED")
        return { ok: true, status: 200, text: async () => "" }
      }
      const delays: number[] = []
      const lines: string[] = []

      await runUp({
        cwd,
        meridianProfilesPath,
        stateDir,
        log: (line) => lines.push(line),
        fetchFn: eventuallyHealthy,
        activateFn: meridianDown,
        delayFn: async (ms) => {
          delays.push(ms)
        },
      })

      expect(calls).toBe(3)
      expect(delays).toEqual([250, 250])
      expect(lines.some((line) => line.includes("serving on http://127.0.0.1:8787"))).toBe(true)
    })

    it("throws immediately if the spawned headroom process exits before ever answering health", async () => {
      const spawnFn = () => ({ pid: 999_999_999, unref: () => {} }) // guaranteed not to be a real, alive pid
      const lines: string[] = []

      let thrown: Error | undefined
      try {
        await runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: (line) => lines.push(line),
          fetchFn: unhealthyFetch,
          activateFn: meridianDown,
          delayFn: noDelay,
          spawnFn,
        })
      } catch (error) {
        thrown = error as Error
      }

      expect(thrown).toBeDefined()
      expect(thrown!.message).toContain("exited before answering")
      expect(thrown!.message).toContain("999999999")
      expect(lines.some((line) => line.includes("headroom proxy started"))).toBe(false)
    })

    it("throws instead of reporting success when headroom never serves", async () => {
      const lines: string[] = []

      let thrown: Error | undefined
      try {
        await runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: (line) => lines.push(line),
          fetchFn: unhealthyFetch,
          activateFn: meridianDown,
          delayFn: noDelay,
        })
      } catch (error) {
        thrown = error as Error
      }

      expect(thrown).toBeDefined()
      expect(thrown!.message).toMatch(/never answered http:\/\/127\.0\.0\.1:8787\/health/)
      // ...and it points at the log file rather than leaving no trace.
      expect(thrown!.message).toContain(join(stateDir, "headroom.log"))
      expect(lines.some((line) => line.includes("headroom proxy started"))).toBe(false)
    })
  })

  describe("re-running while a previous headroom is still up", () => {
    it("does not throw, skips spawning a second process, and still activates the profile", async () => {
      await runUp({
        cwd,
        meridianProfilesPath,
        stateDir,
        log: () => {},
        fetchFn: healthyFetch,
        activateFn: meridianDown,
        delayFn: noDelay,
      })
      const firstPid = Number.parseInt(await readFile(join(stateDir, "headroom.pid"), "utf8"), 10)

      const lines: string[] = []
      await expect(
        runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: (line) => lines.push(line),
          fetchFn: healthyFetch,
          activateFn: meridianDown,
          delayFn: noDelay,
        }),
      ).resolves.toBeUndefined()

      const pidAfter = Number.parseInt(await readFile(join(stateDir, "headroom.pid"), "utf8"), 10)
      expect(pidAfter).toBe(firstPid) // unchanged — no second process was spawned
      expect(lines.some((line) => line.includes("already running") && line.includes("healthy"))).toBe(true)
      expect(lines.some((line) => line.includes("meridian is not running yet"))).toBe(true)
    })

    it("throws a message pointing at \"token-stack down\" when the recorded process is alive but unhealthy", async () => {
      await runUp({
        cwd,
        meridianProfilesPath,
        stateDir,
        log: () => {},
        fetchFn: healthyFetch,
        activateFn: meridianDown,
        delayFn: noDelay,
      })

      let thrown: Error | undefined
      try {
        await runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: () => {},
          fetchFn: unhealthyFetch,
          activateFn: meridianDown,
          delayFn: noDelay,
        })
      } catch (error) {
        thrown = error as Error
      }

      expect(thrown).toBeDefined()
      expect(thrown!.message).toContain("token-stack down")
    })
  })
})
