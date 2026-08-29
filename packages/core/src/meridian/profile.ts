import { mkdir, readFile, writeFile } from "node:fs/promises"
import { dirname } from "node:path"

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

export function mergeProfile(profiles: MeridianProfile[], profile: MeridianProfile): MeridianProfile[] {
  const index = profiles.findIndex((p) => p.id === profile.id)
  if (index === -1) return [...profiles, profile]
  const next = [...profiles]
  next[index] = profile
  return next
}

export async function writeViaHeadroomProfile(path: string, headroomBaseUrl: string): Promise<void> {
  const existing = await readProfiles(path)
  const merged = mergeProfile(existing, buildViaHeadroomProfile(headroomBaseUrl))
  await mkdir(dirname(path), { recursive: true })
  await writeFile(path, `${JSON.stringify(merged, null, 2)}\n`, "utf8")
}
