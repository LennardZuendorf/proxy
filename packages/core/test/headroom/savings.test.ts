import { describe, expect, it } from "vitest"
import { readSavingsReport, type Exec } from "../../src/headroom/savings.js"

const FIXTURE_REPORT = {
  schema_version: 1,
  path: "/home/user/.headroom/savings_events.jsonl",
  top_model: "claude-sonnet-4-5",
  lifetime: { tokens_saved: 1200, tokens_before: 4000, cost_usd: 0.0132, calls: 8, savings_percent: 30.0 },
  windows: {
    today: { tokens_saved: 100, tokens_before: 400, cost_usd: 0.001, calls: 1, savings_percent: 25.0 },
    last_7_days: { tokens_saved: 600, tokens_before: 2000, cost_usd: 0.006, calls: 4, savings_percent: 30.0 },
    last_30_days: { tokens_saved: 1200, tokens_before: 4000, cost_usd: 0.0132, calls: 8, savings_percent: 30.0 },
  },
  by_model: [{ model: "claude-sonnet-4-5", tokens_saved: 1200, tokens_before: 4000, cost_usd: 0.0132, calls: 8, savings_percent: 30.0 }],
  by_client: [{ client: "opencode", tokens_saved: 1200, tokens_before: 4000, cost_usd: 0.0132, calls: 8, savings_percent: 30.0 }],
}

describe("readSavingsReport", () => {
  it("runs `headroom savings --json` and parses the result", async () => {
    const calls: Array<{ command: string; args: string[] }> = []
    const exec: Exec = async (command, args) => {
      calls.push({ command, args })
      return { stdout: JSON.stringify(FIXTURE_REPORT) }
    }

    const report = await readSavingsReport(exec)

    expect(calls).toEqual([{ command: "headroom", args: ["savings", "--json"] }])
    expect(report.lifetime.tokens_saved).toBe(1200)
    expect(report.windows.last_7_days.savings_percent).toBe(30.0)
    expect(report.by_client[0].client).toBe("opencode")
  })

  it("throws rather than returning an unverified schema_version's data", async () => {
    const exec: Exec = async () => ({ stdout: JSON.stringify({ ...FIXTURE_REPORT, schema_version: 2 }) })
    await expect(readSavingsReport(exec)).rejects.toThrow(/schema_version 2, expected 1/)
  })
})
