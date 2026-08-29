import { homedir } from "node:os"
import { join } from "node:path"

export function resolveStateDir(env: NodeJS.ProcessEnv = process.env): string {
  const xdgState = env.XDG_STATE_HOME
  const base = xdgState && xdgState.trim() !== "" ? xdgState : join(homedir(), ".local", "state")
  return join(base, "opencode-token-stack")
}
