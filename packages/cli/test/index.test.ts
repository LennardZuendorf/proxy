import { describe, expect, it, vi } from "vitest"
import { dispatch } from "../src/index.js"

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
