import type { DoctorCheckResult } from "../types.js"
import { parseActiveFromListPayload } from "../meridian/activation.js"
import { access } from "node:fs/promises"
import { constants } from "node:fs"
import { delimiter, join } from "node:path"

export type Fetcher = (url: string) => Promise<{ ok: boolean; status: number; text(): Promise<string> }>

const defaultFetch: Fetcher = (url) => fetch(url)

export async function checkHeadroomBinary(env: NodeJS.ProcessEnv = process.env): Promise<DoctorCheckResult> {
  for (const directory of (env.PATH ?? "").split(delimiter)) {
    if (!directory) continue
    const candidate = join(directory, "headroom")
    try {
      await access(candidate, constants.X_OK)
      return { name: "headroom-binary", ok: true, message: `headroom found at ${candidate}` }
    } catch {
      // Continue through PATH until an executable is found.
    }
  }
  return { name: "headroom-binary", ok: false, message: "headroom not found on PATH — install headroom-ai" }
}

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
  "(see docs/architecture.md § Meridian process ownership)"

/**
 * Harness-specific remediation text to append to this check's failure
 * messages. `core` knows nothing about any particular harness (OpenCode,
 * a future bare-Claude-Code hook, ...) — the caller supplies its own hints so
 * that knowledge lives with the harness hook that actually knows the fix,
 * not hardcoded here (see PR #1 review).
 */
export interface MeridianProfileRemediation {
  /** Appended when the profile is listed but not active. */
  inactive?: string
  /** Appended when Meridian couldn't be reached at all. */
  unreachable?: string
}

export async function checkMeridianProfileActive(
  meridianBaseUrl: string,
  expectedProfileId: string,
  fetchFn: Fetcher = defaultFetch,
  remediation?: MeridianProfileRemediation,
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
      // An unparseable response can't be distinguished from "listed and
      // active" — reporting ok:true here previously (a substring match on the
      // raw body) could hide exactly the silent-bypass case this check
      // exists to catch. Fail closed instead.
      return {
        name: CHECK_NAME,
        ok: false,
        message: `meridian's /profiles/list response at ${meridianBaseUrl} was not valid JSON — cannot confirm "${expectedProfileId}" is active`,
      }
    }

    const { present, active, activeId } = parseActiveFromListPayload(payload, expectedProfileId)

    if (active) {
      return { name: CHECK_NAME, ok: true, message: `profile "${expectedProfileId}" is active at ${meridianBaseUrl}` }
    }
    if (present) {
      const hint = remediation?.inactive ? ` ${remediation.inactive}` : ""
      return {
        name: CHECK_NAME,
        ok: false,
        message:
          `profile "${expectedProfileId}" exists but is not the active profile ` +
          `(active: ${activeId === undefined ? "unknown" : `"${activeId}"`}) at ${meridianBaseUrl} — ` +
          `the Claude leg is bypassing Headroom.${hint}`,
      }
    }
    return {
      name: CHECK_NAME,
      ok: false,
      message: `profile "${expectedProfileId}" not found at ${meridianBaseUrl} — ${SPLIT_BRAIN_HINT}`,
    }
  } catch (error) {
    const hint = remediation?.unreachable ? ` ${remediation.unreachable}` : ""
    return {
      name: CHECK_NAME,
      ok: false,
      message: `meridian unreachable at ${meridianBaseUrl}: ${(error as Error).message}${hint}`,
    }
  }
}
