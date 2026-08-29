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

export async function checkMeridianProfileActive(
  meridianBaseUrl: string,
  expectedProfileId: string,
  fetchFn: Fetcher = defaultFetch,
): Promise<DoctorCheckResult> {
  const url = `${meridianBaseUrl}/profiles/list`
  try {
    const res = await fetchFn(url)
    if (!res.ok) {
      return { name: "meridian-profile", ok: false, message: `meridian /profiles/list responded ${res.status} at ${url}` }
    }
    const body = await res.text()
    if (body.includes(expectedProfileId)) {
      return { name: "meridian-profile", ok: true, message: `profile "${expectedProfileId}" present at ${meridianBaseUrl}` }
    }
    return {
      name: "meridian-profile",
      ok: false,
      message:
        `profile "${expectedProfileId}" not found at ${meridianBaseUrl} — a second Meridian instance may be running ` +
        `(see docs/superpowers/specs/2026-08-29-opencode-token-saving-stack-design.md §4.1)`,
    }
  } catch (error) {
    return {
      name: "meridian-profile",
      ok: false,
      message: `meridian unreachable at ${meridianBaseUrl}: ${(error as Error).message} — is opencode-with-claude running?`,
    }
  }
}
