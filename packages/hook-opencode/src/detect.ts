import type { DoctorCheckResult, Exec } from "@proxy/core"
import { access, readFile } from "node:fs/promises"
import { constants } from "node:fs"
import { execFile } from "node:child_process"
import { createRequire } from "node:module"
import { dirname, join, parse as parsePath } from "node:path"
import { promisify } from "node:util"
import { REQUIRED_PLUGIN, readOpencodeConfig } from "./configure.js"
import { buildConnectionInfo, resolvePorts, type StackPorts } from "@proxy/core"

const execFileAsync = promisify(execFile)
const defaultExec: Exec = (command, args) => execFileAsync(command, args)

export async function findOpencodeConfigPath(cwd: string): Promise<string | undefined> {
  const candidate = join(cwd, "opencode.json")
  try {
    await access(candidate, constants.F_OK)
    return candidate
  } catch {
    return undefined
  }
}

export async function checkOpencodeConfigFound(cwd: string, ports?: StackPorts): Promise<DoctorCheckResult> {
  const path = await findOpencodeConfigPath(cwd)
  if (!path) {
    return {
      name: "opencode-config",
      ok: false,
      message: `no opencode.json found in ${cwd} — run "proxy up" from your OpenCode project directory`,
    }
  }
  let config
  try {
    config = await readOpencodeConfig(path)
  } catch (error) {
    return { name: "opencode-config", ok: false, message: `could not read ${path}: ${(error as Error).message}` }
  }
  const expectedBaseUrl = buildConnectionInfo(ports ?? resolvePorts()).openai.baseUrl
  const actualBaseUrl = config.provider?.openai?.options?.baseURL
  if (actualBaseUrl !== expectedBaseUrl) {
    return {
      name: "opencode-config",
      ok: false,
      message: `provider.openai.options.baseURL is ${String(actualBaseUrl)}; expected ${expectedBaseUrl}`,
    }
  }
  if (!config.plugin?.includes(REQUIRED_PLUGIN)) {
    return { name: "opencode-config", ok: false, message: `plugin[] is missing ${REQUIRED_PLUGIN}` }
  }
  return { name: "opencode-config", ok: true, message: `found correctly routed ${path}` }
}
// Fixed in @rynfar/meridian 1.62.6 (rynfar/meridian#848): OpenCode's internal
// title/summary/compaction agents share the user's session id, and before this
// fix they shared one turn lease too, causing HTTP 400 session_turn_conflict
// or multi-second stalls on the user's real turn. See spec §5.
export const MIN_SAFE_MERIDIAN_VERSION = "1.62.6"

/**
 * Numeric x.y.z triple, ignoring any prerelease/build metadata suffix
 * (`-beta.1`, `+build5`) and treating any remaining non-numeric segment as 0
 * rather than propagating NaN — `Math.sign(NaN)` is `NaN`, which previously
 * made `compareVersions("1.63.0-beta.1", "1.62.6") >= 0` silently evaluate to
 * `false` regardless of which version was actually newer.
 */
function numericTriple(version: string): number[] {
  const core = version.split(/[-+]/, 1)[0]
  return core.split(".").map((segment) => {
    const n = Number(segment)
    return Number.isNaN(n) ? 0 : n
  })
}

export function compareVersions(a: string, b: string): number {
  const pa = numericTriple(a)
  const pb = numericTriple(b)
  const length = Math.max(pa.length, pb.length)
  for (let i = 0; i < length; i++) {
    const diff = (pa[i] ?? 0) - (pb[i] ?? 0)
    if (diff !== 0) return Math.sign(diff)
  }
  return 0
}

export const MERIDIAN_PACKAGE_NAME = "@rynfar/meridian"

async function readPackageName(packageJsonPath: string): Promise<string | undefined> {
  try {
    const raw = await readFile(packageJsonPath, "utf8")
    return (JSON.parse(raw) as { name?: string }).name
  } catch {
    return undefined
  }
}

/**
 * Walk up from `startDir`, directory by directory, returning the first
 * `package.json` whose `name` field equals `packageName`. This is how a package
 * root is found from one of its inner files — `require.resolve` cannot be asked
 * for `<pkg>/package.json` directly when the package's `exports` map has no
 * `"./package.json"` subpath (Node then throws ERR_PACKAGE_PATH_NOT_EXPORTED).
 */
export async function findPackageJsonUpwards(startDir: string, packageName: string): Promise<string | undefined> {
  let dir = startDir
  const { root } = parsePath(startDir)
  // Bounded by the filesystem root; `dirname("/") === "/"` terminates the loop.
  for (;;) {
    const candidate = join(dir, "package.json")
    if ((await readPackageName(candidate)) === packageName) return candidate
    if (dir === root) return undefined
    const parent = dirname(dir)
    if (parent === dir) return undefined
    dir = parent
  }
}

async function exists(path: string): Promise<boolean> {
  try {
    await access(path, constants.F_OK)
    return true
  } catch {
    return false
  }
}

/**
 * Locate the installed `@rynfar/meridian`'s package.json.
 *
 * Strategy 1 — local resolution: resolve the package's *main entry* (covered by
 * its `exports` map's `"."` export) from `fromDir`, then walk up to the package
 * root. Resolving `"@rynfar/meridian/package.json"` directly does not work: the
 * real package's `exports` map declares no `"./package.json"` subpath, so Node
 * throws ERR_PACKAGE_PATH_NOT_EXPORTED every time.
 *
 * Strategy 2 — global resolution: `opencode-with-claude` is usually installed
 * globally (`npm i -g`), so `fromDir`'s require cannot see it at all. Ask npm
 * for its global root and look for meridian nested under the plugin, then at the
 * global root itself.
 */
export async function resolveMeridianPackageJsonPath(
  fromDir: string,
  exec: Exec = defaultExec,
): Promise<string | undefined> {
  try {
    const require = createRequire(join(fromDir, "noop.js"))
    const entry = require.resolve(MERIDIAN_PACKAGE_NAME)
    const found = await findPackageJsonUpwards(dirname(entry), MERIDIAN_PACKAGE_NAME)
    if (found) return found
  } catch {
    // Not resolvable from fromDir — fall through to the global-install strategy.
  }

  let globalRoot: string
  try {
    const { stdout } = await exec("npm", ["root", "-g"])
    globalRoot = stdout.trim()
  } catch {
    return undefined
  }
  if (globalRoot === "") return undefined

  const candidates = [
    join(globalRoot, "opencode-with-claude", "node_modules", "@rynfar", "meridian", "package.json"),
    join(globalRoot, "@rynfar", "meridian", "package.json"),
  ]
  for (const candidate of candidates) {
    if (await exists(candidate)) return candidate
  }
  return undefined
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
