import { execFile } from "node:child_process"
import { promisify } from "node:util"

const execFileAsync = promisify(execFile)

export interface SavingsWindow {
  tokens_saved: number
  tokens_before: number
  cost_usd: number
  calls: number
  savings_percent: number
}

export interface SavingsReport {
  schema_version: number
  path: string
  top_model: string
  lifetime: SavingsWindow
  windows: {
    today: SavingsWindow
    last_7_days: SavingsWindow
    last_30_days: SavingsWindow
  }
  by_model: Array<SavingsWindow & { model: string }>
  by_client: Array<SavingsWindow & { client: string }>
}

export type Exec = (command: string, args: string[]) => Promise<{ stdout: string }>

const defaultExec: Exec = (command, args) => execFileAsync(command, args)

/** The only `schema_version` this reader has ever been verified against. */
export const SUPPORTED_SAVINGS_SCHEMA_VERSION = 1

export async function readSavingsReport(exec: Exec = defaultExec): Promise<SavingsReport> {
  const { stdout } = await exec("headroom", ["savings", "--json"])
  const parsed = JSON.parse(stdout) as SavingsReport
  if (parsed.schema_version !== SUPPORTED_SAVINGS_SCHEMA_VERSION) {
    // The type above declares every other field assuming this exact shape.
    // Parsing on and returning it anyway for a version we've never verified
    // is exactly the fail-open posture the architecture review flagged
    // elsewhere in this codebase — fail loudly instead.
    throw new Error(
      `headroom savings --json returned schema_version ${parsed.schema_version}, expected ${SUPPORTED_SAVINGS_SCHEMA_VERSION} — ` +
        "headroom's ledger format may have changed; this reader needs updating before its output can be trusted",
    )
  }
  return parsed
}
