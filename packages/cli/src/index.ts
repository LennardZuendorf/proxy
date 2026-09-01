import { resolveStateDir, type DoctorCheckResult } from "@token-stack/core"
import { defaultDoctorChecks, runDoctor, type DoctorCheck } from "./commands/doctor.js"
import { runDown } from "./commands/down.js"
import { runSavings } from "./commands/savings.js"
import { runUp } from "./commands/up.js"
import { homedir } from "node:os"
import { join } from "node:path"

const USAGE = "Usage: token-stack <up|down|doctor|savings>"

export interface DispatchOptions {
  cwd: string
  stateDir: string
  meridianProfilesPath: string
  checksOverride?: DoctorCheck[]
}

export async function dispatch(argv: string[], options: DispatchOptions): Promise<number> {
  const [command] = argv
  if (command === "up") {
    await runUp({ cwd: options.cwd, meridianProfilesPath: options.meridianProfilesPath, stateDir: options.stateDir })
    return 0
  }
  if (command === "down") {
    await runDown({ stateDir: options.stateDir, cwd: options.cwd, meridianProfilesPath: options.meridianProfilesPath })
    return 0
  }
  if (command === "doctor") {
    const checks = options.checksOverride ?? defaultDoctorChecks(options.cwd)
    const report = await runDoctor(checks)
    for (const result of report.results as DoctorCheckResult[]) {
      console.log(`[${result.ok ? "ok" : "fail"}] ${result.name}: ${result.message}`)
    }
    return report.ok ? 0 : 1
  }
  if (command === "savings") {
    await runSavings()
    return 0
  }
  console.error(USAGE)
  return 1
}

/**
 * Deliberately NOT invoked at module scope: importing this module (as every
 * test in this package does) must not run the real CLI against real
 * `process.argv`/`process.exitCode`. `bin/cli.js` is the only caller.
 */
export async function main(): Promise<void> {
  const code = await dispatch(process.argv.slice(2), {
    cwd: process.cwd(),
    stateDir: resolveStateDir(),
    meridianProfilesPath: join(homedir(), ".config", "meridian", "profiles.json"),
  })
  process.exitCode = code
}
