import { readSavingsReport, type Exec } from "@token-stack/core"

export interface RunSavingsOptions {
  exec?: Exec
  log?: (line: string) => void
}

export async function runSavings(options: RunSavingsOptions = {}): Promise<void> {
  const { exec, log = console.log } = options
  const report = await readSavingsReport(exec)
  log(
    `Lifetime: saved ${report.lifetime.tokens_saved} / ${report.lifetime.tokens_before} tokens ` +
      `(${report.lifetime.savings_percent}%), $${report.lifetime.cost_usd}`,
  )
  log(`Last 7 days: ${report.windows.last_7_days.tokens_saved} tokens saved`)
}
