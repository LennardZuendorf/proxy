import { stopHeadroom } from "@token-stack/core"
import { access } from "node:fs/promises"
import { constants } from "node:fs"
import { join } from "node:path"

export interface RunDownOptions {
  stateDir: string
  /** Where to look for the opencode.json that still routes through headroom. */
  cwd?: string
  log?: (line: string) => void
}

export async function runDown(options: RunDownOptions): Promise<void> {
  const { stateDir, cwd = process.cwd(), log = console.log } = options
  const { stopped, pid } = await stopHeadroom(stateDir)
  log(stopped ? `headroom proxy stopped (pid ${pid})` : "headroom proxy was not running")

  // Advisory only: `down` deliberately does not revert opencode.json, so say so
  // rather than leaving the user's providers silently pointed at a dead proxy.
  const configPath = join(cwd, "opencode.json")
  try {
    await access(configPath, constants.F_OK)
  } catch {
    return
  }
  log(
    `note: ${configPath} still routes its provider(s) through the now-stopped headroom proxy — ` +
      `run "token-stack up" to restart it, or edit the file to point elsewhere`,
  )
}
