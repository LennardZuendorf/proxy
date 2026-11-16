import type { DoctorCheckResult } from "../types.js"
import { parseActiveFromListPayload } from "../meridian/activation.js"
import { classifyListener, describeProcess, identifyPortOccupant } from "../headroom/listener.js"
import { access } from "node:fs/promises"
import { constants } from "node:fs"
import { delimiter, join } from "node:path"

export type Fetcher = (url: string) => Promise<{ ok: boolean; status: number; text(): Promise<string> }>

const defaultFetch: Fetcher = (url) => fetch(url)

/**
 * What `doctor` expects to find serving the headroom port.
 *
 * A 200 on the port only proves that *something* answers; without an
 * expectation it says nothing about whether this stack is healthy at all. That
 * is exactly how `doctor` reported `[ok] headroom-health` on a machine where
 * headroom was not installed and `srv-hermes-webui` (pid 2472335) had owned 8787
 * all along — the `[fail] headroom-binary` line right above it was the truth.
 *
 * The three states are the three shapes a pidfile can take, and each needs a
 * different answer. Making them a union rather than an optional pid is the
 * point: "no pidfile" is *not* the same claim as "no expectation", and the
 * compiler refuses to let a caller express the second by accident.
 */
export type HeadroomHealthExpectation =
  /** A pidfile records a pid that is still alive: the responder must be it (or its child). */
  | { kind: "running"; pid: number; port?: number }
  /** A pidfile exists but its pid is gone: headroom is not running, whatever answers. */
  | { kind: "stale"; pidFile: string; pid?: number; port?: number }
  /** No pidfile at all: this stack never started headroom (or lost its record). */
  | { kind: "none"; pidFile: string; port?: number }

/** The escape hatch `up` teaches, reused verbatim so the remedy is the same command. */
const MOVE_STACK = "PROXY_HEADROOM_PORT=<free port> proxy up"

function portFromBaseUrl(baseUrl: string): number | undefined {
  try {
    const port = new URL(baseUrl).port
    return port === "" ? undefined : Number(port)
  } catch {
    return undefined
  }
}

/**
 * Who is on the port, in the words the user needs. "pid 2472335
 * (srv-hermes-webui)" tells them it is another systemd unit — move the stack —
 * where a bare pid only sends them to `ps`.
 */
function occupantClause(port: number, pid: number | undefined): string {
  if (pid === undefined) {
    return `port ${port} is served by a process doctor cannot identify on this platform, not headroom`
  }
  const label = describeProcess(pid)
  return `port ${port} is served by pid ${pid}${label === undefined ? "" : ` (${label})`}, not headroom`
}

function unrecordedHeadroomNote(expected: Extract<HeadroomHealthExpectation, { kind: "stale" | "none" }>, pid: number): string {
  // "Serving but not recorded" is not the same diagnosis in the two cases, and
  // the advice differs: a stale record is cleared by `down`, while a headroom
  // this stack never started has to be stopped before `up` can take the port.
  if (expected.kind === "stale") {
    const gone = expected.pid === undefined ? "it records no usable pid" : `pid ${expected.pid} is gone`
    return `pid ${pid} is serving, but ${expected.pidFile} is stale (${gone}) — run "proxy down" then "proxy up" to record it`
  }
  return (
    `pid ${pid} is serving, but no pidfile exists at ${expected.pidFile}, so this stack did not start it — ` +
    `stop it and run "proxy up", or point the stack elsewhere: ${MOVE_STACK}`
  )
}

function notRunningMessage(
  expected: Extract<HeadroomHealthExpectation, { kind: "stale" | "none" }>,
  port: number,
  occupantPid: number | undefined,
): string {
  // The stale case must say what is wrong with the *record*, because that is
  // the part the user has to clear before `up` will start cleanly.
  const diagnosis =
    expected.kind === "stale"
      ? `headroom not running (stale pidfile ${expected.pidFile}` +
        `${expected.pid === undefined ? " records no usable pid" : ` names pid ${expected.pid}, which is gone`})`
      : `headroom not running (no pidfile at ${expected.pidFile})`
  const remedy =
    expected.kind === "stale"
      ? `run "proxy down" to clear the stale record, then "proxy up"`
      : `if headroom is installed, run "proxy up"`
  return `${diagnosis} — ${occupantClause(port, occupantPid)}; ${remedy}, or move the stack: ${MOVE_STACK}`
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
      return { name: "headroom-health", ok: false, message: `headroom responded ${res.status} at ${url}` }
    }
    // No expectation: `up`'s readiness poll, which has its own identity check
    // around this call. Only the poll gets to read a bare 200 at face value.
    if (expected === undefined) {
      return { name: "headroom-health", ok: true, message: `headroom responded ${res.status} at ${url}` }
    }
    const port = expected.port ?? portFromBaseUrl(headroomBaseUrl)
    if (port === undefined) {
      return {
        name: "headroom-health",
        ok: false,
        message: `something answered ${res.status} at ${url}, but ${headroomBaseUrl} names no port, so this responder cannot be attributed to headroom`,
      }
    }

    if (expected.kind === "running") {
      const attribution = classifyListener(port, expected.pid)
      if (attribution.status === "ours") {
        return { name: "headroom-health", ok: true, message: `headroom responded ${res.status} at ${url} (pid ${attribution.pid})` }
      }
      if (attribution.status === "foreign") {
        return {
          name: "headroom-health",
          ok: false,
          message:
            `headroom responded ${res.status} at ${url} — ${occupantClause(port, attribution.pid)}; ` +
            `the recorded headroom (pid ${expected.pid}) is not the responder. Stop the occupant, or move the stack: ${MOVE_STACK}`,
        }
      }
      // Could not inspect the OS. Degrade to the weaker process-liveness answer
      // `up` also falls back on, rather than failing a healthy stack.
      return {
        name: "headroom-health",
        ok: true,
        message: `headroom responded ${res.status} at ${url} (could not confirm the responder is pid ${expected.pid} on this platform)`,
      }
    }

    // Stale or absent pidfile: nothing records a live headroom, so the port has
    // to be attributed on its own. A 200 from anybody else is the failure this
    // check exists to report, never an `[ok]`.
    const occupant = identifyPortOccupant(port)
    if (occupant.status === "headroom") {
      return {
        name: "headroom-health",
        ok: true,
        message: `headroom responded ${res.status} at ${url} (${unrecordedHeadroomNote(expected, occupant.pid)})`,
      }
    }
    return {
      name: "headroom-health",
      ok: false,
      message: notRunningMessage(expected, port, occupant.status === "foreign" ? occupant.pid : undefined),
    }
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
