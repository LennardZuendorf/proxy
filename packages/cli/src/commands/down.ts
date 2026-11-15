import { isActive, readProfiles, stopHeadroom, VIA_HEADROOM_PROFILE_ID, type MeridianProfile } from "@proxy/core"
import { opencodeHook } from "@proxy/hook-opencode"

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

  // Read the profiles file BEFORE stopping anything (issue #3). The
  // active-profile check is advisory, but it used to run *after* the stop, so a
  // malformed profiles.json made `down` crash once headroom was already
  // stopped — skipping both advisory notes and the harness's `onDown` (leaving
  // opencode.json pointing at a proxy the user was never told about).
  //
  // The read error is reported, never fatal: stopping the proxy is the job,
  // and a bad advisory file must not stop `down` from doing it.
  let profiles: MeridianProfile[] | undefined
  let profileReadError: Error | undefined
  try {
    profiles = await readProfiles(meridianProfilesPath)
  } catch (error) {
    profileReadError = error as Error
  }

  const { stopped, pid, alreadyDead } = await stopHeadroom(stateDir)
  log(
    stopped
      ? `headroom proxy stopped (pid ${pid})`
      : alreadyDead
        ? `headroom proxy was not running (pid ${pid} was already gone) — removed its stale pidfile`
        : "headroom proxy was not running",
  )

  if (profileReadError) {
    log(
      `warning: could not read ${meridianProfilesPath}, so meridian's active profile was not checked — ` +
        `${profileReadError.message}`,
    )
  } else if (profiles && isActive(profiles, VIA_HEADROOM_PROFILE_ID)) {
    // Advisory only: `down` deliberately does not revert profiles.json. `up`
    // makes "via-headroom" active both by list order and by the isActive flag
    // (one rule: flag when present, order otherwise — see
    // core/src/meridian/activation.ts), so it stays active globally even after
    // `down` — every subsequent Claude Max call would connection-refuse
    // against the now-stopped proxy with nothing in the output to explain why.
    log(
      `note: meridian's active profile ("${VIA_HEADROOM_PROFILE_ID}" in ${meridianProfilesPath}) still points at the ` +
        `now-stopped headroom proxy — run "proxy up" to restart it, or switch meridian's profile`,
    )
  }

  await opencodeHook.onDown?.({ cwd, log })
}
