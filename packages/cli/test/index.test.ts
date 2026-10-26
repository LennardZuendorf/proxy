import { afterEach, describe, expect, it, vi } from "vitest"
import { mkdtemp, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { dispatch, failureLines, main } from "../src/index.js"

const scratchDir = async (): Promise<string> => mkdtemp(join(tmpdir(), "proxy-main-"))

afterEach(() => {
  process.exitCode = undefined
})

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

/**
 * Issue #11. The seam that matters is `main()`: every command failure used to
 * escape it as an unhandled rejection (file:line banner, message, stack,
 * "Node.js v24.x"). `main()` now takes overrides so this can be driven exactly
 * as `bin/cli.js` drives it, with a real failing `up` (an object-shaped
 * profiles.json makes `runUp` throw before it spawns or writes anything).
 */
describe("main — expected failures print one line (issue #11)", () => {
  it("prints the actionable message once, no stack trace, and exits 1", async () => {
    const dir = await scratchDir()
    const profilesPath = join(dir, "profiles.json")
    // Meridian expects a JSON array; an object is exactly what issue #11 repros.
    await writeFile(profilesPath, '{\n  "profiles": [{"id": "personal"}]\n}\n')

    const lines: string[] = []
    await expect(
      main({
        argv: ["up"],
        cwd: dir,
        stateDir: join(dir, "state"),
        meridianProfilesPath: profilesPath,
        errorLog: (line) => lines.push(line),
      }),
    ).resolves.toBeUndefined() // never rejects — no unhandled rejection banner

    expect(process.exitCode).toBe(1)
    expect(lines).toHaveLength(1)
    expect(lines[0]).toContain("contains an object where Meridian expects a JSON array")
    // The whole point: one line, not message + "    at ..." frames.
    expect(lines[0]).not.toContain("\n")
    expect(lines.join("\n")).not.toMatch(/^\s+at /m)
  })

  it("still reports a failing doctor check as exit code 1, without an error line", async () => {
    const dir = await scratchDir()
    const lines: string[] = []
    const logSpy = vi.spyOn(console, "log").mockImplementation(() => {})
    await main({
      argv: ["doctor"],
      cwd: dir,
      stateDir: join(dir, "state"),
      meridianProfilesPath: join(dir, "profiles.json"),
      errorLog: (line) => lines.push(line),
      checksOverride: [async () => ({ name: "fake", ok: false, message: "headroom not found on PATH" })],
    })
    logSpy.mockRestore()
    // A failing check is a normal outcome (its own "[fail] ..." line, exit 1),
    // not an exception: nothing may reach the failure reporter.
    expect(process.exitCode).toBe(1)
    expect(lines).toHaveLength(0)
  })
})

describe("failureLines", () => {
  it("keeps the stack for an unexpected error (a bug, not a user mistake)", () => {
    const lines = failureLines(new TypeError("cannot read properties of undefined"))
    expect(lines[0]).toBe("proxy: unexpected TypeError: cannot read properties of undefined")
    expect(lines.length).toBeGreaterThan(1)
    expect(lines.join("\n")).toMatch(/^\s+at /m)
  })

  it("keeps the stack for an expected error behind PROXY_DEBUG", () => {
    const lines = failureLines(new Error("run \"proxy down\" first"), true)
    expect(lines[0]).toBe('proxy: run "proxy down" first')
    expect(lines.length).toBeGreaterThan(1)
    expect(lines.join("\n")).toMatch(/^\s+at /m)
  })

  it("prints one line for an expected error", () => {
    expect(failureLines(new Error("headroom is not installed"))).toEqual(["proxy: headroom is not installed"])
  })

  it("does not throw on a non-Error rejection value", () => {
    expect(failureLines("boom")).toEqual(["proxy: unexpected failure: boom"])
  })
})
