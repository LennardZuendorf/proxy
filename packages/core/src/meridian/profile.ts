import { mkdir, readFile, writeFile } from "node:fs/promises"
import { dirname } from "node:path"
import { makeActive } from "./activation.js"
import { readTextOrEmpty, updateJsonc } from "../jsonc.js"

export interface MeridianProfile {
  id: string
  type?: "claude-max" | "api" | "oauth-token"
  claudeConfigDir?: string
  apiKey?: string
  baseUrl?: string
  oauthToken?: string
}

export const VIA_HEADROOM_PROFILE_ID = "via-headroom"

export function buildViaHeadroomProfile(headroomBaseUrl: string): MeridianProfile {
  return { id: VIA_HEADROOM_PROFILE_ID, type: "api", baseUrl: headroomBaseUrl }
}

export async function readProfiles(path: string): Promise<MeridianProfile[]> {
  try {
    const raw = await readFile(path, "utf8")
    const parsed = JSON.parse(raw)
    return Array.isArray(parsed) ? parsed : []
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return []
    throw error
  }
}

/**
 * Merge `profile` into `profiles` and make sure it ends up FIRST.
 *
 * Meridian resolves its active profile by list order — with no explicit active
 * selection, the first entry in profiles.json wins (see `./activation.ts`).
 * Appending therefore produced an inert profile for anyone who already had a
 * `personal`/`claude-max` entry: their Claude leg kept talking straight to
 * api.anthropic.com and got zero compression, with nothing in the output to
 * say so.
 *
 * An entry with the same id is replaced (not duplicated) and hoisted to the
 * front via `makeActive`, so re-running `up` is idempotent in both content and
 * position.
 */
export function mergeProfileFirst(profiles: MeridianProfile[], profile: MeridianProfile): MeridianProfile[] {
  const upserted = profiles.some((p) => p.id === profile.id)
    ? profiles.map((p) => (p.id === profile.id ? profile : p))
    : [...profiles, profile]
  return makeActive(upserted, profile.id)
}

export async function writeViaHeadroomProfile(path: string, headroomBaseUrl: string): Promise<void> {
  const existing = await readProfiles(path)
  const merged = mergeProfileFirst(existing, buildViaHeadroomProfile(headroomBaseUrl))
  await mkdir(dirname(path), { recursive: true })
  // Routed through the same updateJsonc primitive hook-opencode's configureOpencode
  // uses (see ../jsonc.ts) rather than a second hand-rolled read-modify-write.
  const rawBefore = await readTextOrEmpty(path)
  const newText = updateJsonc(rawBefore, [{ path: [], value: merged }], "[]")
  await writeFile(path, newText, "utf8")
}

export type ProfileActivator = (
  url: string,
  init: { method: string; headers: Record<string, string>; body: string },
) => Promise<{ ok: boolean; status: number }>

const defaultActivator: ProfileActivator = (url, init) => fetch(url, init)

export interface ProfileActivationResult {
  activated: boolean
  status?: number
  error?: string
}

/**
 * Best-effort activation of the via-headroom profile against a *running*
 * Meridian. This is expected to fail on a fresh install — Meridian is normally
 * only started later, when the user launches opencode via the
 * `opencode-with-claude` plugin — which is exactly why the profile is also
 * written first in profiles.json: that ordering is what makes it active when
 * Meridian does start. Callers must treat a failure here as informational, not
 * as an error.
 *
 * Note: this only ever speaks HTTP to an already-running Meridian. `core` still
 * never spawns or manages a Meridian process (spec §4.1).
 */
export async function activateViaHeadroomProfile(
  meridianBaseUrl: string,
  activate: ProfileActivator = defaultActivator,
): Promise<ProfileActivationResult> {
  const url = `${meridianBaseUrl}/profiles/active`
  try {
    const res = await activate(url, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ id: VIA_HEADROOM_PROFILE_ID }),
    })
    if (res.ok) return { activated: true, status: res.status }
    return { activated: false, status: res.status }
  } catch (error) {
    return { activated: false, error: (error as Error).message }
  }
}
