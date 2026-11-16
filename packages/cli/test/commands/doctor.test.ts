import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { createServer, type Server } from "node:http"
import type { AddressInfo } from "node:net"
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

/**
 * The wiring, not the check: `doctor` has to *tell* the health check what this
 * machine believes, including "nothing at all". It used to pass an expectation
 * only when a pidfile named a live pid, so on a machine that never ran `proxy
 * up` the check fell back to reading the status code — and `[ok]
 * headroom-health` was printed for a 200 from `srv-hermes-webui` while
 * `[fail] headroom-binary` sat directly above it.
 *
 * These drive the real default check set against a real socket, so they fail if
 * the expectation is ever dropped again, not merely if the check is wrong.
 */
describe("defaultDoctorChecks headroom-health wiring", () => {
  let cwd: string
  let stateDir: string
  let server: Server
  let port: number

  beforeEach(async () => {
    cwd = await mkdtemp(join(tmpdir(), "proxy-doctor-cwd-"))
    stateDir = await mkdtemp(join(tmpdir(), "proxy-doctor-state-"))
    await writeFile(join(cwd, "opencode.json"), JSON.stringify({
      plugin: ["opencode-with-claude"],
      provider: { openai: { options: { baseURL: "http://127.0.0.1:8787/v1" } } },
    }), "utf8")
    server = createServer((_request, response) => response.end("{}"))
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve))
    port = (server.address() as AddressInfo).port
  })

  afterEach(async () => {
    await new Promise<void>((resolve) => server.close(() => resolve()))
    await rm(cwd, { recursive: true, force: true })
    await rm(stateDir, { recursive: true, force: true })
  })

  const headroomHealth = async () => {
    const report = await runDoctor(defaultDoctorChecks(cwd, { headroom: port, meridian: 3456 }, stateDir))
    const result = report.results.find((r) => r.name === "headroom-health")
    expect(result).toBeDefined()
    return result!
  }

  it("fails, naming the occupant, when no pidfile exists and something answers on the port", async () => {
    const result = await headroomHealth()
    expect(result.ok).toBe(false)
    expect(result.message).toContain(`headroom not running (no pidfile at ${join(stateDir, "headroom.pid")})`)
    if (process.platform === "linux") {
      expect(result.message).toContain(`port ${port} is served by pid ${process.pid}`)
    }
    expect(result.message).toContain("PROXY_HEADROOM_PORT=<free port> proxy up")
  })

  it("fails as a stale pidfile when the recorded pid is gone", async () => {
    await writeFile(join(stateDir, "headroom.pid"), "999999999", "utf8")
    const result = await headroomHealth()
    expect(result.ok).toBe(false)
    expect(result.message).toContain(
      `headroom not running (stale pidfile ${join(stateDir, "headroom.pid")} names pid 999999999, which is gone)`,
    )
  })

  it("is ok when the pidfile's pid is the one serving the port", async () => {
    if (process.platform !== "linux") return
    await writeFile(join(stateDir, "headroom.pid"), String(process.pid), "utf8")
    const result = await headroomHealth()
    expect(result.ok).toBe(true)
    expect(result.message).toContain(`(pid ${process.pid})`)
  })
})
