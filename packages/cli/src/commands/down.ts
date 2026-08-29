import { stopHeadroom } from "@token-stack/core"

export interface RunDownOptions {
  stateDir: string
  log?: (line: string) => void
}

export async function runDown(options: RunDownOptions): Promise<void> {
  const { stateDir, log = console.log } = options
  const { stopped, pid } = await stopHeadroom(stateDir)
  log(stopped ? `headroom proxy stopped (pid ${pid})` : "headroom proxy was not running")
}
