import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runDown } from "../../src/commands/down.js"

describe("runDown", () => {
  let stateDir: string

  beforeEach(async () => {
    stateDir = await mkdtemp(join(tmpdir(), "token-stack-down-"))
  })

  afterEach(async () => {
    await rm(stateDir, { recursive: true, force: true })
  })

  it("stops the recorded process and reports it", async () => {
    await writeFile(join(stateDir, "headroom.pid"), String(process.pid), "utf8")
    const originalKill = process.kill.bind(process)
    process.kill = ((pid: number, signal?: string | number) => {
      if (pid === process.pid && signal === "SIGTERM") return true
      return originalKill(pid, signal)
    }) as typeof process.kill

    const lines: string[] = []
    try {
      await runDown({ stateDir, log: (line) => lines.push(line) })
    } finally {
      process.kill = originalKill
    }

    expect(lines.some((line) => line.includes(`stopped (pid ${process.pid})`))).toBe(true)
    await expect(readFile(join(stateDir, "headroom.pid"), "utf8")).rejects.toThrow()
  })

  it("reports nothing to stop when headroom wasn't running", async () => {
    const lines: string[] = []
    await runDown({ stateDir, log: (line) => lines.push(line) })
    expect(lines).toEqual(["headroom proxy was not running"])
  })
})
