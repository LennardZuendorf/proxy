import {
  buildConnectionInfo,
  checkHeadroomBinary,
  checkHeadroomHealth,
  isProcessAlive,
  readPid,
  resolvePorts,
  resolveStateDir,
  type DoctorCheck,
  type DoctorCheckResult,
  type HeadroomHealthExpectation,
  type StackPorts,
} from "@proxy/core"
import { opencodeHook } from "@proxy/hook-opencode"

export type { DoctorCheck }

export async function runDoctor(checks: DoctorCheck[]): Promise<{ ok: boolean; results: DoctorCheckResult[] }> {
  const results = await Promise.all(checks.map((check) => check()))
  return { ok: results.every((r) => r.ok), results }
}

/**
 * The headroom this machine believes it has: the pid its pidfile records, while
 * that process is still alive. Without one there is nothing to attribute the
 * port to, so the health check stays the plain status probe it always was.
 */
async function recordedHeadroom(stateDir: string): Promise<HeadroomHealthExpectation | undefined> {
  const pid = await readPid(stateDir)
  return pid !== undefined && isProcessAlive(pid) ? { pid } : undefined
}

export function defaultDoctorChecks(
  cwd: string,
  ports: StackPorts = resolvePorts(),
  stateDir: string = resolveStateDir(),
): DoctorCheck[] {
  const info = buildConnectionInfo(ports)
  // Headroom's binary and health checks are harness-agnostic (core manages
  // that process for every hook); everything else is delegated to whichever harness hook is
  // active — today only `opencodeHook` — so a second hook adds an
  // implementation of `HarnessHook`, not a branch here (spec §4).
  //
  // The health check is told which pid should own the port (issue #16): an
  // `[ok]` from whatever happens to answer 8787 is how `doctor` reassured a user
  // whose headroom was dead and whose port belonged to another service.
  return [
    () => checkHeadroomBinary(),
    async () => checkHeadroomHealth(info.headroomBaseUrl, undefined, await recordedHeadroom(stateDir)),
    ...opencodeHook.checks({ cwd, ports }),
  ]
}
