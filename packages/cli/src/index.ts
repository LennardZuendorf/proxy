import { resolveStateDir, type DoctorCheckResult } from "@proxy/core"
import { defaultDoctorChecks, runDoctor, type DoctorCheck } from "./commands/doctor.js"
import { runDown } from "./commands/down.js"
import { runSavings } from "./commands/savings.js"
import { runUp } from "./commands/up.js"
import { homedir } from "node:os"
import { join } from "node:path"

const USAGE = "Usage: proxy <up|down|doctor|savings>"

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
    const checks = options.checksOverride ?? defaultDoctorChecks(options.cwd, undefined, options.stateDir)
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

export interface MainOptions {
  argv?: string[]
  cwd?: string
  stateDir?: string
  meridianProfilesPath?: string
  /** Where failure lines go. Defaults to stderr; tests inject a collector. */
  errorLog?: (line: string) => void
  /**
   * Keep the stack trace even for an expected failure. Defaults to
   * `PROXY_DEBUG=1`.
   */
  debug?: boolean
  /** Test-only: replace the doctor check set (see `DispatchOptions`). */
  checksOverride?: DoctorCheck[]
}

/**
 * The lines a failure prints (issue #11).
 *
 * The commands already raise actionable messages ("run `proxy down` first",
 * "meridian's profiles file must be a JSON array"), and until this existed they
 * escaped `main()` as an unhandled rejection: file:line banner, message, five
 * stack frames, `Node.js v24.x`. A plain `Error` is how this codebase raises an
 * *expected* failure, so it prints one line and no stack. Anything else — a
 * `TypeError`, a thrown non-`Error` — is a bug in proxy, not a user mistake, so
 * its stack is kept. `PROXY_DEBUG=1` keeps the stack for expected failures too.
 */
export function failureLines(error: unknown, debug = false): string[] {
  if (!(error instanceof Error)) return [`proxy: unexpected failure: ${String(error)}`]
  const expected = error.name === "Error"
  const headline = expected ? `proxy: ${error.message}` : `proxy: unexpected ${error.name}: ${error.message}`
  if (expected && !debug) return [headline]
  return [headline, error.stack ?? `${error.name}: ${error.message}`]
}

/**
 * Deliberately NOT invoked at module scope: importing this module (as every
 * test in this package does) must not run the real CLI against real
 * `process.argv`/`process.exitCode`. `bin/cli.js` is the only caller.
 *
 * Never rejects: `main()` is where a failure becomes a one-line message and
 * exit code 1, instead of an unhandled rejection (issue #11). Overrides exist
 * so tests can drive this seam without touching the real HOME or spawning
 * anything.
 */
export async function main(options: MainOptions = {}): Promise<void> {
  const errorLog = options.errorLog ?? ((line: string) => console.error(line))
  const debug = options.debug ?? process.env.PROXY_DEBUG === "1"
  try {
    const code = await dispatch(options.argv ?? process.argv.slice(2), {
      cwd: options.cwd ?? process.cwd(),
      stateDir: options.stateDir ?? resolveStateDir(),
      meridianProfilesPath: options.meridianProfilesPath ?? join(homedir(), ".config", "meridian", "profiles.json"),
      ...(options.checksOverride ? { checksOverride: options.checksOverride } : {}),
    })
    process.exitCode = code
  } catch (error) {
    for (const line of failureLines(error, debug)) errorLog(line)
    process.exitCode = 1
  }
}
