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
    await rm(cwd, { recursive: true, force: true })
    await rm(stateDir, { recursive: true, force: true })
    await rm(binDir, { recursive: true, force: true })
  })

  it("writes the meridian profile, configures opencode.json, and starts headroom", async () => {
    const lines: string[] = []
    await runUp({ cwd, meridianProfilesPath, stateDir, log: (line) => lines.push(line) })

    const profiles = JSON.parse(await readFile(meridianProfilesPath, "utf8"))
    expect(profiles).toEqual([{ id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787" }])

    const opencodeConfig = JSON.parse(await readFile(join(cwd, "opencode.json"), "utf8"))
    expect(opencodeConfig.plugin).toEqual(["opencode-with-claude"])
    expect(opencodeConfig.provider.openai.options.baseURL).toBe("http://127.0.0.1:8787/v1")

    expect(lines.some((line) => line.includes("headroom proxy started"))).toBe(true)

    // Clean up the process this test started.
    const pidRaw = await readFile(join(stateDir, "headroom.pid"), "utf8")
    process.kill(Number.parseInt(pidRaw, 10), "SIGKILL")
  })
})
