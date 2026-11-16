import type { DoctorCheckResult } from "../types.js"
import { parseActiveFromListPayload } from "../meridian/activation.js"
import { classifyListener } from "../headroom/listener.js"
import { access } from "node:fs/promises"
import { constants } from "node:fs"
import { delimiter, join } from "node:path"

export type Fetcher = (url: string) => Promise<{ ok: boolean; status: number; text(): Promise<string> }>

const defaultFetch: Fetcher = (url) => fetch(url)

/**
 * What `doctor` believes is serving the headroom port. When a pidfile records a
 * live headroom, a 200 from anything else on that port is a failure, not an
 * "[ok]" (issue #16: `doctor` reported `[ok] headroom-health` while the port
 * belonged to `srv-hermes-webui` and headroom was not running at all).
 */
export interface HeadroomHealthExpectation {
  /** The pid that should own the port — the responder must be it, or a process it spawned. */
  pid: number
  /** Port to inspect; derived from the base URL when omitted. */
  port?: number
}

function portFromBaseUrl(baseUrl: string): number | undefined {
  try {
    const port = new URL(baseUrl).port
    return port === "" ? undefined : Number(port)
  } catch {
    return undefined
  }
}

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
  return { name: "headroom-binary", ok: false, message: "headroom not found on PATH — install 'headroom-ai[proxy]'" }
}

export async function checkHeadroomHealth(
  headroomBaseUrl: string,
  fetchFn: Fetcher = defaultFetch,
  expected?: HeadroomHealthExpectation,
): Promise<DoctorCheckResult> {
  const url = `${headroomBaseUrl}/health`
  try {
    const res = await fetchFn(url)
    if (!res.ok) {
      return { name: "headroom-health", ok: res.ok, message: `headroom responded ${res.status} at ${url}` }
    }
    const port = expected === undefined ? undefined : (expected.port ?? portFromBaseUrl(headroomBaseUrl))
    if (expected === undefined || port === undefined) {
      return { name: "headroom-health", ok: res.ok, message: `headroom responded ${res.status} at ${url}` }
    }
    // A 200 only proves a responder exists. Attribute it before calling this
    // healthy: the port must belong to the headroom we expect, or to a process
    // it spawned (a worker holding the socket is still ours).
    const attribution = classifyListener(port, expected.pid)
    if (attribution.status === "foreign") {
      return {
        name: "headroom-health",
        ok: false,
        message:
          `something other than headroom answered ${res.status} at ${url} — port ${port} is held by pid ` +
          `${attribution.pid ?? "an unidentified process"}, not by the recorded headroom (pid ${expected.pid}) — ` +
          `run "proxy down" then "proxy up", or move the stack with PROXY_HEADROOM_PORT`,
      }
    }
    const who =
      attribution.status === "ours"
        ? ` (pid ${attribution.pid})`
        : ` (could not confirm the responder is pid ${expected.pid} on this platform)`
    return { name: "headroom-health", ok: true, message: `headroom responded ${res.status} at ${url}${who}` }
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
