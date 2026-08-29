import { describe, expect, it } from "vitest"
import type { Exec } from "@token-stack/core"
import { runSavings } from "../../src/commands/savings.js"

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
  by_model: [],
  by_client: [],
}

describe("runSavings", () => {
  it("prints the lifetime and 7-day summary from headroom's own ledger", async () => {
    const exec: Exec = async () => ({ stdout: JSON.stringify(FIXTURE_REPORT) })
    const lines: string[] = []

    await runSavings({ exec, log: (line) => lines.push(line) })

    expect(lines[0]).toBe("Lifetime: saved 1200 / 4000 tokens (30%), $0.0132")
    expect(lines[1]).toBe("Last 7 days: 600 tokens saved")
  })
})
