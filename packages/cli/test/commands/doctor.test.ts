import { describe, expect, it } from "vitest"
import { runDoctor, type DoctorCheck } from "../../src/commands/doctor.js"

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
