import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runUp as runUpCheckingPortOwnership, HEADROOM_HEALTH_ATTEMPTS, HEADROOM_HEALTH_INTERVAL_MS, type RunUpOptions } from "../../src/commands/up.js"

/**
 * Every test in this file fakes the network (`fetchFn`), the activation and the
 * spawn, so "headroom is serving" is whatever the injected fetcher says — the
 * port attribution has to be faked for the same reason, or the suite would
 * depend on what happens to listen on 8787 of the machine running it (issue
 * #16's fix genuinely refuses a foreign owner; see
 * `up-port-collision.test.ts` for that path exercised for real).
 */
const runUp = (options: RunUpOptions): Promise<void> =>
  runUpCheckingPortOwnership({ identifyFn: () => ({ status: "ours", pid: process.pid }), ...options })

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
    cwd = await mkdtemp(join(tmpdir(), "proxy-up-cwd-"))
    stateDir = await mkdtemp(join(tmpdir(), "proxy-up-state-"))
    meridianProfilesPath = join(await mkdtemp(join(tmpdir(), "proxy-up-meridian-")), "profiles.json")
    binDir = await mkdtemp(join(tmpdir(), "proxy-up-bin-"))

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
    // `isActive: true` is part of the written shape: up must satisfy both
    // readings of "active" (flag and order) — see core/src/meridian/activation.ts.
    expect(profiles).toEqual([{ id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787", isActive: true }])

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

  describe("port overrides (issue #4)", () => {
    const savedEnv: Record<string, string | undefined> = {}

    /**
     * The fake headroom is spawned detached, so its write can land after `up`
     * returns; poll briefly rather than asserting on a race.
     */
    const waitForFile = async (path: string): Promise<string> => {
      for (let attempt = 0; attempt < 100; attempt++) {
        try {
          return await readFile(path, "utf8")
        } catch {
          await new Promise((resolve) => setTimeout(resolve, 20))
        }
      }
      throw new Error(`${path} was never written`)
    }

    // The override is read from the real environment, so every case here has to
    // put it back — a leaked PROXY_HEADROOM_PORT would silently move every later
    // test's stack off 8787.
    const setEnv = (vars: Record<string, string | undefined>): void => {
      for (const [name, value] of Object.entries(vars)) {
        if (!(name in savedEnv)) savedEnv[name] = process.env[name]
        if (value === undefined) delete process.env[name]
        else process.env[name] = value
      }
    }

    afterEach(() => {
      for (const [name, value] of Object.entries(savedEnv)) {
        if (value === undefined) delete process.env[name]
        else process.env[name] = value
        delete savedEnv[name]
      }
    })

    it("actually uses a non-default PROXY_HEADROOM_PORT end to end", async () => {
      setEnv({ PROXY_HEADROOM_PORT: "9000", PROXY_MERIDIAN_PORT: "4000" })
      // Record what the spawned headroom was actually told to bind: the config
      // files are only half the proof, the child's environment is the other half.
      const recordedPortPath = join(binDir, "spawned-headroom-port")
      const fakeHeadroomPath = join(binDir, "headroom")
      await writeFile(fakeHeadroomPath, `#!/bin/sh\nprintf '%s' "$HEADROOM_PORT" > '${recordedPortPath}'\nsleep 60\n`, "utf8")
      await chmod(fakeHeadroomPath, 0o755)
      const urls: string[] = []
      const activations: string[] = []
      const lines: string[] = []

      await runUp({
        cwd,
        meridianProfilesPath,
        stateDir,
        log: (line) => lines.push(line),
        fetchFn: async (url) => {
          urls.push(url)
          return { ok: true, status: 200, text: async () => "" }
        },
        activateFn: async (url) => {
          activations.push(url)
          return { ok: true, status: 200 }
        },
        delayFn: noDelay,
      })

      // The port is polled, not assumed: a stack on 9000 that `up` health-checks
      // at 8787 would report a false failure (or, worse, a false success).
      expect(urls).toEqual(["http://127.0.0.1:9000/health"])
      expect(await waitForFile(recordedPortPath)).toBe("9000")
      const profiles = JSON.parse(await readFile(meridianProfilesPath, "utf8"))
      // Field-wise, not whole-object: the port is this test's subject, and the
      // profile shape also carries `isActive` on the active-profile branch.
      expect(profiles).toHaveLength(1)
      expect(profiles[0]).toMatchObject({ id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:9000" })
      const opencodeConfig = JSON.parse(await readFile(join(cwd, "opencode.json"), "utf8"))
      expect(opencodeConfig.provider.openai.options.baseURL).toBe("http://127.0.0.1:9000/v1")
      expect(activations).toEqual(["http://127.0.0.1:4000/profiles/active"])
      expect(lines.some((line) => line.includes("serving on http://127.0.0.1:9000"))).toBe(true)
    })

    it("honours an inherited HEADROOM_PORT, which `up` used to overwrite", async () => {
      setEnv({ HEADROOM_PORT: "9000", PROXY_HEADROOM_PORT: undefined })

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
      expect(profiles[0].baseUrl).toBe("http://127.0.0.1:9000")
    })

    it("takes an explicit ports override and leaves process.env alone", async () => {
      const urls: string[] = []

      await runUp({
        cwd,
        meridianProfilesPath,
        stateDir,
        ports: { headroom: 9002, meridian: 4001 },
        log: () => {},
        fetchFn: async (url) => {
          urls.push(url)
          return { ok: true, status: 200, text: async () => "" }
        },
        activateFn: meridianDown,
        delayFn: noDelay,
      })

      expect(urls).toEqual(["http://127.0.0.1:9002/health"])
      const profiles = JSON.parse(await readFile(meridianProfilesPath, "utf8"))
      expect(profiles[0].baseUrl).toBe("http://127.0.0.1:9002")
    })

    it("fails before spawning or writing anything when the override is malformed", async () => {
      setEnv({ PROXY_HEADROOM_PORT: "eighty-seven-eighty-seven" })
      const spawnFn = () => {
        throw new Error("up must not spawn headroom with an unresolvable port")
      }

      await expect(
        runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: () => {},
          fetchFn: healthyFetch,
          activateFn: meridianDown,
          delayFn: noDelay,
          spawnFn,
        }),
      ).rejects.toThrow(/PROXY_HEADROOM_PORT/)

      // Neither the user's config nor a pidfile was touched.
      await expect(readFile(meridianProfilesPath, "utf8")).rejects.toThrow()
      await expect(readFile(join(stateDir, "headroom.pid"), "utf8")).rejects.toThrow()
    })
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
    it("waits long enough for a real headroom cold start before giving up", () => {
      // Measured against the real binary, not a stand-in: headroom-ai 0.42.0
      // answers /health 8.3s after spawn with its models already downloaded,
      // and later still on the very first start. The old 8 x 250ms = 2s
      // budget could not be met by any real headroom, so every `up` against a
      // real install failed and stopped the headroom it had just spawned.
      const budgetMs = HEADROOM_HEALTH_ATTEMPTS * HEADROOM_HEALTH_INTERVAL_MS
      expect(budgetMs).toBeGreaterThanOrEqual(30_000)
    })

    it("says it is waiting after the first miss, so a slow start is not silence", async () => {
      const lines: string[] = []

      await expect(
        runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: (line) => lines.push(line),
          fetchFn: unhealthyFetch,
          activateFn: meridianDown,
          delayFn: noDelay,
        }),
      ).rejects.toThrow(/never answered/)

      expect(lines.some((line) => line.includes("waiting up to") && line.includes("/health"))).toBe(true)
    })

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

    it("throws a message pointing at \"proxy down\" when the recorded process is alive but unhealthy", async () => {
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
      expect(thrown!.message).toContain("proxy down")
    })
  })

  describe("a failed start leaves the user's config alone", () => {
    it("leaves both config files byte-for-byte untouched when headroom never becomes healthy", async () => {
      const profilesBefore = `${JSON.stringify([{ id: "personal", type: "claude-max" }], null, 2)}\n`
      await writeFile(meridianProfilesPath, profilesBefore, "utf8")
      const opencodeBefore = `{\n  // my own comments and formatting, keep them\n  "theme": "dark"\n}\n`
      await writeFile(join(cwd, "opencode.json"), opencodeBefore, "utf8")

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
      expect(thrown!.message).toContain("never answered")
      expect(await readFile(meridianProfilesPath, "utf8")).toBe(profilesBefore)
      expect(await readFile(join(cwd, "opencode.json"), "utf8")).toBe(opencodeBefore)
    })

    it("removes the pidfile it wrote when the start fails, so the next up is not blocked", async () => {
      await expect(
        runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: () => {},
          fetchFn: unhealthyFetch,
          activateFn: meridianDown,
          delayFn: noDelay,
        }),
      ).rejects.toThrow(/never answered/)

      await expect(readFile(join(stateDir, "headroom.pid"), "utf8")).rejects.toThrow()

      // The retry must not be refused with "run proxy down first".
      await expect(
        runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: () => {},
          fetchFn: healthyFetch,
          activateFn: meridianDown,
          delayFn: noDelay,
        }),
      ).resolves.toBeUndefined()
    })

    it("does not leave profiles.json mutated when opencode.json cannot be written", async () => {
      const profilesBefore = `${JSON.stringify([{ id: "personal", type: "claude-max" }], null, 2)}\n`
      await writeFile(meridianProfilesPath, profilesBefore, "utf8")
      const opencodeBefore = "{ this is not jsonc"
      await writeFile(join(cwd, "opencode.json"), opencodeBefore, "utf8")

      await expect(
        runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: () => {},
          fetchFn: healthyFetch,
          activateFn: meridianDown,
          delayFn: noDelay,
        }),
      ).rejects.toThrow(/could not parse/)

      // The pair is rolled back together: the profile is not left rewritten
      // while the harness config still points somewhere else.
      expect(await readFile(meridianProfilesPath, "utf8")).toBe(profilesBefore)
      expect(await readFile(join(cwd, "opencode.json"), "utf8")).toBe(opencodeBefore)
    })

    it("fails with an actionable error before touching anything when profiles.json is not a JSON array", async () => {
      const profilesBefore = `{\n  "profiles": [{ "id": "personal", "type": "claude-max" }]\n}\n`
      await writeFile(meridianProfilesPath, profilesBefore, "utf8")

      let thrown: Error | undefined
      try {
        await runUp({
          cwd,
          meridianProfilesPath,
          stateDir,
          log: () => {},
          fetchFn: healthyFetch,
          activateFn: meridianDown,
          delayFn: noDelay,
        })
      } catch (error) {
        thrown = error as Error
      }

      expect(thrown).toBeDefined()
      expect(thrown!.message).toContain(meridianProfilesPath)
      expect(thrown!.message).toMatch(/must be a JSON array/)
      expect(thrown!.message).toMatch(/proxy will not modify/i)
      expect(await readFile(meridianProfilesPath, "utf8")).toBe(profilesBefore)

      // Nothing else was touched either: no spawn, no opencode.json, no pidfile.
      await expect(readFile(join(cwd, "opencode.json"), "utf8")).rejects.toThrow()
      await expect(readFile(join(stateDir, "headroom.pid"), "utf8")).rejects.toThrow()
    })
  })
})
