import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runDown } from "../../src/commands/down.js"

describe("runDown", () => {
  let stateDir: string
  let cwd: string
  let meridianProfilesPath: string

  beforeEach(async () => {
    stateDir = await mkdtemp(join(tmpdir(), "token-stack-down-"))
    cwd = await mkdtemp(join(tmpdir(), "token-stack-down-cwd-"))
    // Deliberately not created: readProfiles treats a missing file as "no
    // profiles", which is the common case in tests that don't care about it.
    meridianProfilesPath = join(await mkdtemp(join(tmpdir(), "token-stack-down-meridian-")), "profiles.json")
  })

  afterEach(async () => {
    await rm(stateDir, { recursive: true, force: true })
    await rm(cwd, { recursive: true, force: true })
  })

  it("stops the recorded process and reports it", async () => {
    await writeFile(join(stateDir, "headroom.pid"), String(process.pid), "utf8")
    const originalKill = process.kill.bind(process)
    process.kill = ((pid: number, signal?: string | number) => {
      if (pid === process.pid && (signal === "SIGTERM" || signal === "SIGKILL")) return true
      return originalKill(pid, signal)
    }) as typeof process.kill

    const lines: string[] = []
    try {
      await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })
    } finally {
      process.kill = originalKill
    }

    expect(lines.some((line) => line.includes(`stopped (pid ${process.pid})`))).toBe(true)
    await expect(readFile(join(stateDir, "headroom.pid"), "utf8")).rejects.toThrow()
  })

  it("reports nothing to stop when headroom wasn't running", async () => {
    const lines: string[] = []
    await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })
    expect(lines).toEqual(["headroom proxy was not running"])
  })

  it("warns that opencode.json still routes through the stopped proxy when it exists", async () => {
    await writeFile(join(cwd, "opencode.json"), "{}", "utf8")

    const lines: string[] = []
    await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })

    const note = lines.find((line) => line.startsWith("note:") && line.includes("opencode.json"))
    expect(note).toBeDefined()
    expect(note).toContain(join(cwd, "opencode.json"))
    expect(note).toContain("now-stopped headroom proxy")
    expect(note).toContain("token-stack up")
  })

  it("warns after a successful stop too, not only when nothing was running", async () => {
    await writeFile(join(cwd, "opencode.json"), "{}", "utf8")
    await writeFile(join(stateDir, "headroom.pid"), String(process.pid), "utf8")
    const originalKill = process.kill.bind(process)
    process.kill = ((pid: number, signal?: string | number) => {
      if (pid === process.pid && (signal === "SIGTERM" || signal === "SIGKILL")) return true
      return originalKill(pid, signal)
    }) as typeof process.kill

    const lines: string[] = []
    try {
      await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })
    } finally {
      process.kill = originalKill
    }

    expect(lines[0]).toContain("stopped")
    expect(lines[1]).toContain("opencode.json")
  })

  it("stays silent about opencode.json when there is none in cwd", async () => {
    const lines: string[] = []
    await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })
    expect(lines.some((line) => line.includes("opencode.json"))).toBe(false)
  })

  it("warns when meridian's active profile still points at the stopped headroom proxy", async () => {
    await writeFile(
      meridianProfilesPath,
      JSON.stringify([{ id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787" }]),
      "utf8",
    )

    const lines: string[] = []
    await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })

    const note = lines.find((line) => line.includes("meridian"))
    expect(note).toBeDefined()
    expect(note).toContain("via-headroom")
    expect(note).toContain(meridianProfilesPath)
  })

  it("stays silent about meridian when via-headroom is not the active profile", async () => {
    await writeFile(meridianProfilesPath, JSON.stringify([{ id: "personal", type: "claude-max" }]), "utf8")

    const lines: string[] = []
    await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })

    expect(lines.some((line) => line.toLowerCase().includes("meridian"))).toBe(false)
  })
})
