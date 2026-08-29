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

export async function readSavingsReport(exec: Exec = defaultExec): Promise<SavingsReport> {
  const { stdout } = await exec("headroom", ["savings", "--json"])
  return JSON.parse(stdout) as SavingsReport
}
