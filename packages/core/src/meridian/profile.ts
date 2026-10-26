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
  /** Meridian's own active-profile flag; `proxy up` sets it on via-headroom. */
  isActive?: boolean
  /** Older spelling of `isActive`, honoured when reading. */
  active?: boolean
}

export const VIA_HEADROOM_PROFILE_ID = "via-headroom"

/** Remediation tail every profiles.json read error ends with. */
const PROFILES_EXPECTATION =
  'Meridian\'s profiles file must be a JSON array of profile objects, e.g. [{"id": "personal", "type": "claude-max"}]'

function describeJsonValue(value: unknown): string {
  if (value === null) return "null"
  if (Array.isArray(value)) return "an array"
  if (typeof value === "object") return "an object"
  return `a ${typeof value}`
}

export function buildViaHeadroomProfile(headroomBaseUrl: string): MeridianProfile {
  return { id: VIA_HEADROOM_PROFILE_ID, type: "api", baseUrl: headroomBaseUrl }
}

/**
 * Read Meridian's profiles.json.
 *
 * Anything that is not a JSON array of profiles used to come back as `[]`, and
 * the writer then replaced the file with a single `via-headroom` entry —
 * silently discarding every profile the user had. A malformed file threw a raw
 * `JSON.parse` SyntaxError instead. Both cases now throw an explicit,
 * actionable error that carries the path and does NOT mean "empty": callers
 * (the writer, `proxy up`, `proxy down`) must never treat it as an empty list,
 * so the file is left byte-for-byte as it was. Only a missing file is "no
 * profiles yet".
 */
export async function readProfiles(path: string): Promise<MeridianProfile[]> {
  let raw: string
  try {
    raw = await readFile(path, "utf8")
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return []
    throw error
  }

  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  } catch (error) {
    throw new Error(
      `could not parse ${path} as JSON (${(error as Error).message}) — proxy will not modify the file. ` +
        `${PROFILES_EXPECTATION}; fix it (or restore it from a backup) and re-run "proxy up".`,
    )
  }

  if (!Array.isArray(parsed)) {
    throw new Error(
      `${path} contains ${describeJsonValue(parsed)} where Meridian expects a JSON array — proxy will not modify the file. ` +
        `${PROFILES_EXPECTATION}; fix it and re-run "proxy up".`,
    )
  }

  return parsed as MeridianProfile[]
}

/**
 * Merge `profile` into `profiles` and make it the active one, in both signals
 * Meridian might read.
 *
 * Meridian resolves its active profile by an explicit `isActive` flag when one
 * is present and by list order otherwise (see `./activation.ts`). This used to
 * hoist only, which left a file like `[{"id":"personal","isActive":true}]`
 * self-contradictory after the merge: `personal` still carried the flag, so a
 * Meridian that honours it kept the Claude leg pointed straight at
 * api.anthropic.com — zero compression — while every check reported success.
 *
 * `makeActive` therefore both hoists the entry and normalises the flags: ours
 * is `isActive: true`, every other entry loses `isActive` / `active`. Idempotent
 * in content and position, so re-running `up` is safe.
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
