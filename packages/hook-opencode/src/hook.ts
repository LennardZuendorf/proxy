import {
  buildConnectionInfo,
  checkMeridianProfileActive,
  resolvePorts,
  VIA_HEADROOM_PROFILE_ID,
  type ConnectionInfo,
  type DoctorCheck,
  type HarnessApplyContext,
  type HarnessCheckContext,
  type HarnessHook,
} from "@proxy/core"
import { configureOpencode } from "./configure.js"
import { checkMeridianVersion, checkOpencodeConfigFound, findOpencodeConfigPath, resolveMeridianPackageJsonPath } from "./detect.js"
import { join } from "node:path"

/**
 * OpenCode-specific remediation text for the generic, harness-agnostic
 * `checkMeridianProfileActive` (core) — kept here, not in `core`, so `core`
 * never has to know this plugin or CLI command exist (see PR #1 review).
 */
const MERIDIAN_PROFILE_REMEDIATION = {
  inactive: 'Re-run "proxy up", or select it in Meridian.',
  unreachable: "Is opencode-with-claude running?",
}

export const opencodeHook: HarnessHook = {
  name: "opencode",
  // opencode-with-claude already owns Meridian's process lifecycle for this
  // harness (spec §4.1) — this hook only ever writes profiles.json.
  managesMeridianProcess: false,

  async apply(info: ConnectionInfo, ctx: HarnessApplyContext): Promise<void> {
    await configureOpencode(join(ctx.cwd, "opencode.json"), { openai: info.openai })
    ctx.log(`opencode.json updated: openai -> ${info.openai.baseUrl}`)
  },

  async onDown(ctx: HarnessApplyContext): Promise<void> {
    const configPath = await findOpencodeConfigPath(ctx.cwd)
    if (!configPath) return
    ctx.log(
      `note: ${configPath} still routes its provider(s) through the now-stopped headroom proxy — ` +
        `run "proxy up" to restart it, or edit the file to point elsewhere`,
    )
  },

  checks(ctx: HarnessCheckContext): DoctorCheck[] {
    // Same port source as `up`: a non-default PROXY_HEADROOM_PORT must be the
    // port this check probes, or doctor would report a healthy stack as broken.
    const info = buildConnectionInfo(ctx.ports ?? resolvePorts())
    return [
      () => checkOpencodeConfigFound(ctx.cwd, ctx.ports),
      () => checkMeridianProfileActive(info.claude.baseUrl, VIA_HEADROOM_PROFILE_ID, undefined, MERIDIAN_PROFILE_REMEDIATION),
      async () => {
        // Resolved lazily inside the check: locating meridian now touches the
        // filesystem (and possibly `npm root -g`), so it must be awaited.
        const meridianPkgPath = await resolveMeridianPackageJsonPath(ctx.cwd)
        return meridianPkgPath
          ? checkMeridianVersion(meridianPkgPath)
          : {
              name: "meridian-version",
              ok: false,
              message: "could not resolve @rynfar/meridian — is opencode-with-claude installed?",
            }
      },
    ]
  },
}
