import {
  buildConnectionInfo,
  checkHeadroomBinary,
  checkHeadroomHealth,
  headroomPidPath,
  readPidRecord,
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
 * What this machine believes about its headroom, in the exact shape the health
 * check needs: a live recorded pid, a stale record, or no record at all.
 *
 * `doctor` used to pass nothing when there was no live pid, and the check — with
 * no expectation — read any 2xx on the port as healthy. That is how this box
 * reported `[ok] headroom-health` with headroom not installed and
 * `srv-hermes-webui` answering 8787. "No live pid" is a diagnosis, not the
 * absence of one, so it is passed through as such.
 */
async function headroomExpectation(stateDir: string): Promise<HeadroomHealthExpectation> {
  const record = await readPidRecord(stateDir)
  if (record.state === "running") return { kind: "running", pid: record.pid }
  const pidFile = headroomPidPath(stateDir)
  if (record.state === "stale") return { kind: "stale", pidFile, pid: record.pid }
  return { kind: "none", pidFile }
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
  // The health check is told which headroom to expect, or that there is none
  // (issue #16): an `[ok]` from whatever happens to answer 8787 is how `doctor`
  // reassured a user whose headroom was dead and whose port belonged to another
  // service.
  return [
    () => checkHeadroomBinary(),
    async () => checkHeadroomHealth(info.headroomBaseUrl, undefined, await headroomExpectation(stateDir)),
    ...opencodeHook.checks({ cwd, ports }),
  ]
}
