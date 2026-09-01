import { buildConnectionInfo, checkHeadroomHealth, DEFAULT_PORTS, type DoctorCheck, type DoctorCheckResult } from "@token-stack/core"
import { opencodeHook } from "@token-stack/hook-opencode"

export type { DoctorCheck }

export async function runDoctor(checks: DoctorCheck[]): Promise<{ ok: boolean; results: DoctorCheckResult[] }> {
  const results = await Promise.all(checks.map((check) => check()))
  return { ok: results.every((r) => r.ok), results }
}

export function defaultDoctorChecks(cwd: string): DoctorCheck[] {
  const info = buildConnectionInfo(DEFAULT_PORTS)
  // Headroom's own health is harness-agnostic (core manages that process for
  // every hook); everything else is delegated to whichever harness hook is
  // active — today only `opencodeHook` — so a second hook adds an
  // implementation of `HarnessHook`, not a branch here (spec §4).
  return [() => checkHeadroomHealth(info.headroomBaseUrl), ...opencodeHook.checks({ cwd })]
}
