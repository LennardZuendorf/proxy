import { describe, expect, it, vi } from "vitest"
import { dispatch, runCli } from "../src/index.js"

describe("dispatch", () => {
  it("returns exit code 1 and prints usage for an unknown command", async () => {
    const logSpy = vi.spyOn(console, "error").mockImplementation(() => {})
    const code = await dispatch(["nonsense"], { cwd: "/tmp", stateDir: "/tmp/state", meridianProfilesPath: "/tmp/profiles.json" })
    expect(code).toBe(1)
    expect(logSpy).toHaveBeenCalledWith(expect.stringContaining("Usage: proxy <up|down|doctor|savings>"))
    logSpy.mockRestore()
  })

  it("returns exit code 1 when no command is given", async () => {
    const logSpy = vi.spyOn(console, "error").mockImplementation(() => {})
    const code = await dispatch([], { cwd: "/tmp", stateDir: "/tmp/state", meridianProfilesPath: "/tmp/profiles.json" })
    expect(code).toBe(1)
    logSpy.mockRestore()
  })

  it("returns exit code 0 for doctor when every check passes", async () => {
    const code = await dispatch(["doctor"], {
      cwd: "/tmp",
      stateDir: "/tmp/state",
      meridianProfilesPath: "/tmp/profiles.json",
      // test-only override of the doctor check set; real signature lives in src/index.ts
      checksOverride: [async () => ({ name: "fake", ok: true, message: "fine" })],
    })
    expect(code).toBe(0)
  })
})

describe("runCli", () => {
  const options = { cwd: "/tmp", stateDir: "/tmp/state", meridianProfilesPath: "/tmp/profiles.json" }

  it("turns a thrown command error into one actionable line and exit code 1", async () => {
    // A typo'd override is the real case (issue #4): `resolvePorts` throws
    // before `up` touches anything, and the user must see the message, not a stack.
    const logSpy = vi.spyOn(console, "error").mockImplementation(() => {})
    const envBefore = process.env.PROXY_HEADROOM_PORT
    process.env.PROXY_HEADROOM_PORT = "not-a-port"
    try {
      expect(await runCli(["up"], options)).toBe(1)
      expect(logSpy).toHaveBeenCalledWith(expect.stringContaining('proxy: PROXY_HEADROOM_PORT="not-a-port" is not a TCP port'))
    } finally {
      if (envBefore === undefined) delete process.env.PROXY_HEADROOM_PORT
      else process.env.PROXY_HEADROOM_PORT = envBefore
      logSpy.mockRestore()
    }
  })

  it("passes a successful command's exit code through", async () => {
    const code = await runCli(["doctor"], {
      ...options,
      checksOverride: [async () => ({ name: "fake", ok: true, message: "fine" })],
    })
    expect(code).toBe(0)
  })
})
