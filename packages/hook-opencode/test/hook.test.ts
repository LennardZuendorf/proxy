import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { opencodeHook } from "../src/hook.js"

describe("opencodeHook", () => {
  let cwd: string

  beforeEach(async () => {
    cwd = await mkdtemp(join(tmpdir(), "token-stack-hook-"))
  })

  afterEach(async () => {
    await rm(cwd, { recursive: true, force: true })
  })

  it("identifies itself and declines to manage meridian's process", () => {
    expect(opencodeHook.name).toBe("opencode")
    expect(opencodeHook.managesMeridianProcess).toBe(false)
  })

  it("apply writes opencode.json routed at the given openai connection info", async () => {
    const lines: string[] = []
    await opencodeHook.apply(
      { claude: { baseUrl: "http://127.0.0.1:3456" }, openai: { baseUrl: "http://127.0.0.1:8787/v1" }, headroomBaseUrl: "http://127.0.0.1:8787" },
      { cwd, log: (line) => lines.push(line) },
    )
    const written = JSON.parse(await readFile(join(cwd, "opencode.json"), "utf8"))
    expect(written.provider.openai.options.baseURL).toBe("http://127.0.0.1:8787/v1")
    expect(lines.some((line) => line.includes("opencode.json updated"))).toBe(true)
  })

  it("onDown warns when opencode.json exists, and stays silent when it doesn't", async () => {
    const silentLines: string[] = []
    await opencodeHook.onDown!({ cwd, log: (line) => silentLines.push(line) })
    expect(silentLines).toEqual([])

    await writeFile(join(cwd, "opencode.json"), "{}", "utf8")
    const lines: string[] = []
    await opencodeHook.onDown!({ cwd, log: (line) => lines.push(line) })
    expect(lines.some((line) => line.includes("now-stopped headroom proxy"))).toBe(true)
  })

  it("checks returns a non-empty list of doctor checks scoped to cwd", async () => {
    const checks = opencodeHook.checks({ cwd })
    expect(checks.length).toBeGreaterThan(0)
    const results = await Promise.all(checks.map((check) => check()))
    // No opencode.json in a fresh dir and no real meridian/headroom running —
    // every check should report failure cleanly, not throw.
    expect(results.every((r) => typeof r.ok === "boolean")).toBe(true)
  })
})
