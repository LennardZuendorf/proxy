import { buildConnectionInfo, checkHeadroomBinary, checkHeadroomHealth, resolvePorts, type DoctorCheck, type DoctorCheckResult, type StackPorts } from "@proxy/core"
import { opencodeHook } from "@proxy/hook-opencode"

export type { DoctorCheck }

export async function runDoctor(checks: DoctorCheck[]): Promise<{ ok: boolean; results: DoctorCheckResult[] }> {
  const results = await Promise.all(checks.map((check) => check()))
  return { ok: results.every((r) => r.ok), results }
}

export function defaultDoctorChecks(cwd: string, ports: StackPorts = resolvePorts()): DoctorCheck[] {
  const info = buildConnectionInfo(ports)
  // Headroom's binary and health checks are harness-agnostic (core manages
  // that process for every hook); everything else is delegated to whichever harness hook is
  // active — today only `opencodeHook` — so a second hook adds an
  // implementation of `HarnessHook`, not a branch here (spec §4).
  return [() => checkHeadroomBinary(), () => checkHeadroomHealth(info.headroomBaseUrl), ...opencodeHook.checks({ cwd, ports })]
}
