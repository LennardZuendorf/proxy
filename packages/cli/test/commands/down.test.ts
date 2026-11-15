import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runDown } from "../../src/commands/down.js"

/**
 * `down` must read profiles.json BEFORE stopping headroom (issue #3). The only
 * externally observable trace of that ordering is the pidfile, which
 * `stopHeadroom` deletes — so the read records whether it was still there when
 * it ran. Delegates to the real implementation, so every other test in this
 * file behaves exactly as before.
 */
const readObservation = vi.hoisted(() => ({ stateDir: "", pidfilePresentAtRead: undefined as boolean | undefined }))

vi.mock("@proxy/core", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@proxy/core")>()
  return {
    ...actual,
    readProfiles: async (path: string) => {
      // Dynamic imports: this factory runs during module loading, before the
      // file's own static imports are guaranteed to be initialized.
      const { readFile: read } = await import("node:fs/promises")
      const { join: joinPath } = await import("node:path")
      readObservation.pidfilePresentAtRead = await read(
        joinPath(readObservation.stateDir, "headroom.pid"),
        "utf8",
      ).then(
        () => true,
        () => false,
      )
      return actual.readProfiles(path)
    },
  }
})

describe("runDown", () => {
  let stateDir: string
  let cwd: string
  let meridianProfilesPath: string

  beforeEach(async () => {
    stateDir = await mkdtemp(join(tmpdir(), "proxy-down-"))
    cwd = await mkdtemp(join(tmpdir(), "proxy-down-cwd-"))
    // Deliberately not created: readProfiles treats a missing file as "no
    // profiles", which is the common case in tests that don't care about it.
    meridianProfilesPath = join(await mkdtemp(join(tmpdir(), "proxy-down-meridian-")), "profiles.json")
    readObservation.stateDir = stateDir
    readObservation.pidfilePresentAtRead = undefined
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

  it("does not claim it stopped a pid that was already gone (issue #16)", async () => {
    // A prior run that died on startup leaves a pidfile behind; `down` used to
    // print "headroom proxy stopped (pid 999999999)" for a dead pid.
    await writeFile(join(stateDir, "headroom.pid"), "999999999", "utf8")

    const lines: string[] = []
    await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })

    expect(lines[0]).toContain("was not running")
    expect(lines[0]).toContain("999999999")
    expect(lines[0]).toContain("stale pidfile")
    expect(lines.some((line) => line.includes("stopped (pid"))).toBe(false)
    // The stale record is still cleaned up, so the next `up` is not blocked.
    await expect(readFile(join(stateDir, "headroom.pid"), "utf8")).rejects.toThrow()
  })

  it("warns that opencode.json still routes through the stopped proxy when it exists", async () => {
    await writeFile(join(cwd, "opencode.json"), "{}", "utf8")

    const lines: string[] = []
    await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })

    const note = lines.find((line) => line.startsWith("note:") && line.includes("opencode.json"))
    expect(note).toBeDefined()
    expect(note).toContain(join(cwd, "opencode.json"))
    expect(note).toContain("now-stopped headroom proxy")
    expect(note).toContain("proxy up")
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

  it("stays silent when a foreign isActive flag makes another profile active, even if listed second", async () => {
    // One rule for `up`, `down` and `doctor`: the flag wins over list order.
    // Before that, `down` warned about a profile that was not actually active.
    await writeFile(
      meridianProfilesPath,
      JSON.stringify([{ id: "via-headroom", type: "api" }, { id: "personal", type: "claude-max", isActive: true }]),
      "utf8",
    )

    const lines: string[] = []
    await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })

    expect(lines.some((line) => line.toLowerCase().includes("meridian"))).toBe(false)
  })

  it("warns when via-headroom carries the isActive flag even if it is not listed first", async () => {
    await writeFile(
      meridianProfilesPath,
      JSON.stringify([{ id: "personal", type: "claude-max" }, { id: "via-headroom", type: "api", isActive: true }]),
      "utf8",
    )

    const lines: string[] = []
    await runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })

    const note = lines.find((line) => line.includes("meridian"))
    expect(note).toBeDefined()
    expect(note).toContain("via-headroom")
  })

  describe("read-before-stop ordering and read failures", () => {
    it("reads profiles before stopping headroom", async () => {
      await writeFile(join(stateDir, "headroom.pid"), String(process.pid), "utf8")
      const originalKill = process.kill.bind(process)
      process.kill = ((pid: number, signal?: string | number) => {
        if (pid === process.pid && (signal === "SIGTERM" || signal === "SIGKILL")) return true
        return originalKill(pid, signal)
      }) as typeof process.kill

      try {
        await runDown({ stateDir, cwd, meridianProfilesPath, log: () => {} })
      } finally {
        process.kill = originalKill
      }

      // The pidfile was still in place while profiles.json was being read,
      // i.e. headroom had not been stopped yet.
      expect(readObservation.pidfilePresentAtRead).toBe(true)
    })

    it("still stops headroom, and reports why, when profiles.json cannot be parsed", async () => {
      const malformed = `[{"id": "personal"},\n]\n`
      await writeFile(meridianProfilesPath, malformed, "utf8")
      await writeFile(join(cwd, "opencode.json"), "{}", "utf8")
      await writeFile(join(stateDir, "headroom.pid"), String(process.pid), "utf8")
      const originalKill = process.kill.bind(process)
      process.kill = ((pid: number, signal?: string | number) => {
        if (pid === process.pid && (signal === "SIGTERM" || signal === "SIGKILL")) return true
        return originalKill(pid, signal)
      }) as typeof process.kill

      const lines: string[] = []
      try {
        // A malformed advisory file must not turn `down` into a crash *after*
        // headroom was already stopped.
        await expect(runDown({ stateDir, cwd, meridianProfilesPath, log: (line) => lines.push(line) })).resolves.toBeUndefined()
      } finally {
        process.kill = originalKill
      }

      expect(lines[0]).toContain(`stopped (pid ${process.pid})`)
      await expect(readFile(join(stateDir, "headroom.pid"), "utf8")).rejects.toThrow()

      const warning = lines.find((line) => line.startsWith("warning:") && line.includes("could not read"))
      expect(warning).toBeDefined()
      expect(warning).toContain(meridianProfilesPath)
      expect(warning).toContain("could not parse")
      expect(warning).toMatch(/must be a JSON array/)

      // The harness advisory note (hook onDown) still ran.
      expect(lines.some((line) => line.startsWith("note:") && line.includes("opencode.json"))).toBe(true)

      // And the file was not touched.
      expect(await readFile(meridianProfilesPath, "utf8")).toBe(malformed)
    })
  })
})
