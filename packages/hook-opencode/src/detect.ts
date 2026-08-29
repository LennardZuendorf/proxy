import type { DoctorCheckResult } from "@token-stack/core"
import { access, readFile } from "node:fs/promises"
import { constants } from "node:fs"
import { createRequire } from "node:module"
import { join } from "node:path"

export async function findOpencodeConfigPath(cwd: string): Promise<string | undefined> {
  const candidate = join(cwd, "opencode.json")
  try {
    await access(candidate, constants.F_OK)
    return candidate
  } catch {
    return undefined
  }
}

export async function checkOpencodeConfigFound(cwd: string): Promise<DoctorCheckResult> {
  const path = await findOpencodeConfigPath(cwd)
  return path
    ? { name: "opencode-config", ok: true, message: `found ${path}` }
    : {
        name: "opencode-config",
        ok: false,
        message: `no opencode.json found in ${cwd} — run "token-stack up" from your OpenCode project directory`,
      }
}

// Fixed in @rynfar/meridian 1.62.6 (rynfar/meridian#848): OpenCode's internal
// title/summary/compaction agents share the user's session id, and before this
// fix they shared one turn lease too, causing HTTP 400 session_turn_conflict
// or multi-second stalls on the user's real turn. See spec §5.
export const MIN_SAFE_MERIDIAN_VERSION = "1.62.6"

export function compareVersions(a: string, b: string): number {
  const pa = a.split(".").map(Number)
  const pb = b.split(".").map(Number)
  const length = Math.max(pa.length, pb.length)
  for (let i = 0; i < length; i++) {
    const diff = (pa[i] ?? 0) - (pb[i] ?? 0)
    if (diff !== 0) return Math.sign(diff)
  }
  return 0
}

export function resolveMeridianPackageJsonPath(fromDir: string): string | undefined {
  try {
    const require = createRequire(join(fromDir, "noop.js"))
    return require.resolve("@rynfar/meridian/package.json")
  } catch {
    return undefined
  }
}

export async function resolveMeridianVersion(packageJsonPath: string): Promise<string | undefined> {
  try {
    const raw = await readFile(packageJsonPath, "utf8")
    const parsed = JSON.parse(raw) as { version?: string }
    return parsed.version
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined
    throw error
  }
}

export async function checkMeridianVersion(packageJsonPath: string): Promise<DoctorCheckResult> {
  const version = await resolveMeridianVersion(packageJsonPath)
  if (version === undefined) {
    return {
      name: "meridian-version",
      ok: false,
      message: `could not find @rynfar/meridian at ${packageJsonPath} — is opencode-with-claude installed?`,
    }
  }
  if (compareVersions(version, MIN_SAFE_MERIDIAN_VERSION) >= 0) {
    return {
      name: "meridian-version",
      ok: true,
      message: `@rynfar/meridian ${version} >= ${MIN_SAFE_MERIDIAN_VERSION} (has the meridian#848 fix)`,
    }
  }
  return {
    name: "meridian-version",
    ok: false,
    message:
      `@rynfar/meridian ${version} < ${MIN_SAFE_MERIDIAN_VERSION} — missing the fix for rynfar/meridian#848 ` +
      `(OpenCode's title/summary agents can collide with your session, causing "session_turn_conflict" errors or ` +
      `multi-second stalls). Run: npm install -g opencode-with-claude@latest`,
  }
}
