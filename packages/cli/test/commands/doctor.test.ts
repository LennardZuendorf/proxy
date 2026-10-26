import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { defaultDoctorChecks, runDoctor, type DoctorCheck } from "../../src/commands/doctor.js"

describe("runDoctor", () => {
  it("is ok when every check passes", async () => {
    const checks: DoctorCheck[] = [
      async () => ({ name: "a", ok: true, message: "fine" }),
      async () => ({ name: "b", ok: true, message: "fine" }),
    ]
    const report = await runDoctor(checks)
    expect(report.ok).toBe(true)
    expect(report.results).toHaveLength(2)
  })

  it("is not ok when any check fails, and still reports every result", async () => {
    const checks: DoctorCheck[] = [
      async () => ({ name: "a", ok: true, message: "fine" }),
      async () => ({ name: "b", ok: false, message: "broken" }),
    ]
    const report = await runDoctor(checks)
    expect(report.ok).toBe(false)
    expect(report.results.map((r) => r.name)).toEqual(["a", "b"])
  })
})

describe("defaultDoctorChecks", () => {
  let cwd: string

  beforeEach(async () => {
    cwd = await mkdtemp(join(tmpdir(), "proxy-doctor-"))
    // The config `up` writes when PROXY_HEADROOM_PORT=9000.
    await writeFile(join(cwd, "opencode.json"), JSON.stringify({
      plugin: ["opencode-with-claude"],
      provider: { openai: { options: { baseURL: "http://127.0.0.1:9000/v1" } } },
    }), "utf8")
  })

  afterEach(async () => {
    await rm(cwd, { recursive: true, force: true })
  })

  /**
   * Full report, then just the check under test: `doctor` must resolve one set
   * of ports for every check, and only `opencode-config` can be judged without
   * a headroom binary, a meridian and a global npm tree.
   */
  const opencodeConfigResult = async (ports: { headroom: number; meridian: number } | undefined) => {
    const report = await runDoctor(defaultDoctorChecks(cwd, ports))
    const result = report.results.find((r) => r.name === "opencode-config")
    expect(result).toBeDefined()
    return result
  }

  it("judges opencode.json against the overridden ports `up` wrote it with (issue #4)", async () => {
    const result = await opencodeConfigResult({ headroom: 9000, meridian: 4000 })
    expect(result?.ok).toBe(true)
  })

  it("reports the same config as mis-routed under the default ports", async () => {
    const result = await opencodeConfigResult(undefined)
    expect(result?.ok).toBe(false)
    expect(result?.message).toContain("expected http://127.0.0.1:8787/v1")
  })
})
