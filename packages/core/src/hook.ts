import type { ConnectionInfo, DoctorCheck, StackPorts } from "./types.js"

export interface HarnessApplyContext {
  cwd: string
  log: (line: string) => void
}

/**
 * Context for a harness's own doctor checks. `ports` is optional so a hook can
 * be used directly; when absent the hook falls back to `resolvePorts()`, the
 * same single source `up` writes from.
 */
export interface HarnessCheckContext {
  cwd: string
  ports?: StackPorts
}

/**
 * A pure translator from `ConnectionInfo` to one harness's own config format
 * (spec §4). `core` only ever imports this interface, never a concrete
 * implementation — `hook-opencode` (or a future `hook-claude-code`) provides
 * the object, and `cli` picks one. This is what makes "the same core
 * capability is used by one hook and deliberately declined by another" (spec
 * §4.1, on Meridian process ownership) an actual property of the code rather
 * than a decision that had nowhere to live except scattered `if`s in the CLI.
 */
export interface HarnessHook {
  name: string
  /** True if this harness's own tooling already owns Meridian's process lifecycle (spec §4.1). */
  managesMeridianProcess: boolean
  /** Write this harness's config so its traffic routes through `info`. */
  apply(info: ConnectionInfo, ctx: HarnessApplyContext): Promise<void>
  /** Warn (via `ctx.log`) about anything this harness's own config still points at, after `down`. */
  onDown?(ctx: HarnessApplyContext): Promise<void>
  /** This harness's own doctor checks (config presence, version pins, ...). */
  checks(ctx: HarnessCheckContext): DoctorCheck[]
}
