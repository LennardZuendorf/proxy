import { isActive, readProfiles, stopHeadroom, VIA_HEADROOM_PROFILE_ID } from "@token-stack/core"
import { opencodeHook } from "@token-stack/hook-opencode"

export interface RunDownOptions {
  stateDir: string
  /** Where the active harness's own config lives (passed to its hook's onDown). */
  cwd?: string
  /** Meridian's profiles.json — checked so a stale active profile can be flagged. */
  meridianProfilesPath: string
  log?: (line: string) => void
}

export async function runDown(options: RunDownOptions): Promise<void> {
  const { stateDir, cwd = process.cwd(), meridianProfilesPath, log = console.log } = options
  const { stopped, pid } = await stopHeadroom(stateDir)
  log(stopped ? `headroom proxy stopped (pid ${pid})` : "headroom proxy was not running")

  // Advisory only: `down` deliberately does not revert profiles.json. `up`
  // hoists "via-headroom" to the front of the list (spec: list order decides
  // Meridian's active profile), so it stays active globally even after
  // `down` — every subsequent Claude Max call would connection-refuse
  // against the now-stopped proxy with nothing in the output to explain why.
  const profiles = await readProfiles(meridianProfilesPath)
  if (isActive(profiles, VIA_HEADROOM_PROFILE_ID)) {
    log(
      `note: meridian's active profile ("${VIA_HEADROOM_PROFILE_ID}" in ${meridianProfilesPath}) still points at the ` +
        `now-stopped headroom proxy — run "token-stack up" to restart it, or switch meridian's profile`,
    )
  }

  await opencodeHook.onDown?.({ cwd, log })
}
