import type { DoctorCheckResult } from "../types.js"

export type Fetcher = (url: string) => Promise<{ ok: boolean; status: number; text(): Promise<string> }>

const defaultFetch: Fetcher = (url) => fetch(url)

export async function checkHeadroomHealth(
  headroomBaseUrl: string,
  fetchFn: Fetcher = defaultFetch,
): Promise<DoctorCheckResult> {
  const url = `${headroomBaseUrl}/health`
  try {
    const res = await fetchFn(url)
    return { name: "headroom-health", ok: res.ok, message: `headroom responded ${res.status} at ${url}` }
  } catch (error) {
    return { name: "headroom-health", ok: false, message: `headroom unreachable at ${url}: ${(error as Error).message}` }
  }
}

const CHECK_NAME = "meridian-profile"

const SPLIT_BRAIN_HINT =
  "a second Meridian instance may be running " +
  "(see docs/superpowers/specs/2026-08-29-opencode-token-saving-stack-design.md §4.1)"

interface ProfileEntry {
  id?: string
  isActive?: boolean
  active?: boolean
}

interface ActiveResolution {
  present: boolean
  active: boolean
  activeId?: string
}

/**
 * Work out, from Meridian's /profiles/list payload, whether `expectedProfileId`
 * is not merely *listed* but actually *active*. Two real signals exist:
 *
 *  - a top-level `activeProfile` field on an object-shaped response, or
 *  - a per-profile `isActive` / `active` boolean on an array-shaped one.
 *
 * When an array carries no explicit active marker at all, Meridian's own
 * fallback applies: the first profile in the list wins. So index 0 matching the
 * expected id is treated as active — that is the realistic default shape.
 */
export function resolveActiveProfile(payload: unknown, expectedProfileId: string): ActiveResolution {
  const entriesOf = (value: unknown): ProfileEntry[] =>
    Array.isArray(value) ? (value.filter((e) => e !== null && typeof e === "object") as ProfileEntry[]) : []

  let entries: ProfileEntry[] = []
  let declaredActiveId: string | undefined

  if (Array.isArray(payload)) {
    entries = entriesOf(payload)
  } else if (payload !== null && typeof payload === "object") {
    const obj = payload as { activeProfile?: unknown; profiles?: unknown }
    entries = entriesOf(obj.profiles)
    const declared = obj.activeProfile
    if (typeof declared === "string") declaredActiveId = declared
    else if (declared !== null && typeof declared === "object" && typeof (declared as ProfileEntry).id === "string") {
      declaredActiveId = (declared as ProfileEntry).id
    }
  }

  const present = declaredActiveId === expectedProfileId || entries.some((e) => e.id === expectedProfileId)

  if (declaredActiveId !== undefined) {
    return { present, active: declaredActiveId === expectedProfileId, activeId: declaredActiveId }
  }

  const explicitlyActive = entries.find((e) => e.isActive === true || e.active === true)
  if (explicitlyActive) {
    return { present, active: explicitlyActive.id === expectedProfileId, activeId: explicitlyActive.id }
  }

  // No explicit marker anywhere: Meridian falls back to list order.
  const first = entries[0]
  return { present, active: first?.id === expectedProfileId, activeId: first?.id }
}

export async function checkMeridianProfileActive(
  meridianBaseUrl: string,
  expectedProfileId: string,
  fetchFn: Fetcher = defaultFetch,
): Promise<DoctorCheckResult> {
  const url = `${meridianBaseUrl}/profiles/list`
  try {
    const res = await fetchFn(url)
    if (!res.ok) {
      return { name: CHECK_NAME, ok: false, message: `meridian /profiles/list responded ${res.status} at ${url}` }
    }
    const body = await res.text()

    let payload: unknown
    try {
      payload = JSON.parse(body)
    } catch {
      // Defensive fallback: if Meridian's response is not JSON at all (a shape
      // we have no live access to verify), degrade to the old substring check
      // rather than reporting a false failure. This path cannot distinguish
      // "listed" from "active", so it deliberately says only "present".
      if (body.includes(expectedProfileId)) {
        return {
          name: CHECK_NAME,
          ok: true,
          message: `profile "${expectedProfileId}" present at ${meridianBaseUrl} (unparseable /profiles/list body — could not confirm it is active)`,
        }
      }
      return {
        name: CHECK_NAME,
        ok: false,
        message: `profile "${expectedProfileId}" not found at ${meridianBaseUrl} — ${SPLIT_BRAIN_HINT}`,
      }
    }

    const { present, active, activeId } = resolveActiveProfile(payload, expectedProfileId)

    if (active) {
      return { name: CHECK_NAME, ok: true, message: `profile "${expectedProfileId}" is active at ${meridianBaseUrl}` }
    }
    if (present) {
      return {
        name: CHECK_NAME,
        ok: false,
        message:
          `profile "${expectedProfileId}" exists but is not the active profile ` +
          `(active: ${activeId === undefined ? "unknown" : `"${activeId}"`}) at ${meridianBaseUrl} — ` +
          `the Claude leg is bypassing Headroom. Re-run "token-stack up", or select it in Meridian.`,
      }
    }
    return {
      name: CHECK_NAME,
      ok: false,
      message: `profile "${expectedProfileId}" not found at ${meridianBaseUrl} — ${SPLIT_BRAIN_HINT}`,
    }
  } catch (error) {
    return {
      name: CHECK_NAME,
      ok: false,
      message: `meridian unreachable at ${meridianBaseUrl}: ${(error as Error).message} — is opencode-with-claude running?`,
    }
  }
}
