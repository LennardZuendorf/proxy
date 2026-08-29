import {
  buildConnectionInfo,
  checkHeadroomHealth,
  checkMeridianProfileActive,
  DEFAULT_PORTS,
  VIA_HEADROOM_PROFILE_ID,
  type DoctorCheckResult,
} from "@token-stack/core"
import { checkMeridianVersion, checkOpencodeConfigFound, resolveMeridianPackageJsonPath } from "@token-stack/hook-opencode"

export type DoctorCheck = () => Promise<DoctorCheckResult>

export async function runDoctor(checks: DoctorCheck[]): Promise<{ ok: boolean; results: DoctorCheckResult[] }> {
  const results = await Promise.all(checks.map((check) => check()))
  return { ok: results.every((r) => r.ok), results }
}

export function defaultDoctorChecks(cwd: string): DoctorCheck[] {
  const info = buildConnectionInfo(DEFAULT_PORTS)
  const meridianPkgPath = resolveMeridianPackageJsonPath(cwd)
  return [
    () => checkOpencodeConfigFound(cwd),
    () => checkHeadroomHealth(info.headroomBaseUrl),
    () => checkMeridianProfileActive(info.claude.baseUrl, VIA_HEADROOM_PROFILE_ID),
    () =>
      meridianPkgPath
        ? checkMeridianVersion(meridianPkgPath)
        : Promise.resolve({
            name: "meridian-version",
            ok: false,
            message: "could not resolve @rynfar/meridian — is opencode-with-claude installed?",
          }),
  ]
}
