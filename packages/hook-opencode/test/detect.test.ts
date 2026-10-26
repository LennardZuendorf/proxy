import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { createRequire } from "node:module"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { realpath } from "node:fs/promises"
import {
  checkMeridianVersion,
  checkOpencodeConfigFound,
  compareVersions,
  findOpencodeConfigPath,
  findPackageJsonUpwards,
  MERIDIAN_PACKAGE_NAME,
  MIN_SAFE_MERIDIAN_VERSION,
  resolveMeridianPackageJsonPath,
  resolveMeridianVersion,
} from "../src/detect.js"

describe("findOpencodeConfigPath / checkOpencodeConfigFound", () => {
  let dir: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "proxy-detect-"))
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("returns the path when opencode.json exists in cwd", async () => {
    await writeFile(join(dir, "opencode.json"), "{}", "utf8")
    expect(await findOpencodeConfigPath(dir)).toBe(join(dir, "opencode.json"))
  })

  it("returns undefined when it doesn't exist", async () => {
    expect(await findOpencodeConfigPath(dir)).toBeUndefined()
  })

  it("checkOpencodeConfigFound passes for the owned route and plugin", async () => {
    await writeFile(join(dir, "opencode.json"), JSON.stringify({
      plugin: ["opencode-with-claude"],
      provider: { openai: { options: { baseURL: "http://127.0.0.1:8787/v1" } } },
    }), "utf8")
    const result = await checkOpencodeConfigFound(dir)
    expect(result.ok).toBe(true)
  })

  it("reports an incorrect OpenAI baseURL", async () => {
    await writeFile(join(dir, "opencode.json"), JSON.stringify({
      plugin: ["opencode-with-claude"], provider: { openai: { options: { baseURL: "https://example.com/v1" } } },
    }), "utf8")
    const result = await checkOpencodeConfigFound(dir)
    expect(result.ok).toBe(false)
    expect(result.message).toContain("provider.openai.options.baseURL")
  })

  it("checks against the resolved ports, not the defaults (issue #4)", async () => {
    // A config written by `up` for a port override must pass `doctor`; checking
    // it against 8787 would report a correctly-routed stack as broken.
    await writeFile(join(dir, "opencode.json"), JSON.stringify({
      plugin: ["opencode-with-claude"],
      provider: { openai: { options: { baseURL: "http://127.0.0.1:9000/v1" } } },
    }), "utf8")

    const overridden = await checkOpencodeConfigFound(dir, { headroom: 9000, meridian: 4000 })
    expect(overridden.ok).toBe(true)

    const asDefault = await checkOpencodeConfigFound(dir)
    expect(asDefault.ok).toBe(false)
    expect(asDefault.message).toContain("expected http://127.0.0.1:8787/v1")
  })

  it("reports a missing opencode-with-claude plugin", async () => {
    await writeFile(join(dir, "opencode.json"), JSON.stringify({
      plugin: [], provider: { openai: { options: { baseURL: "http://127.0.0.1:8787/v1" } } },
    }), "utf8")
    const result = await checkOpencodeConfigFound(dir)
    expect(result.ok).toBe(false)
    expect(result.message).toContain("opencode-with-claude")
  })

  it("checkOpencodeConfigFound fails with guidance when it doesn't exist", async () => {
    const result = await checkOpencodeConfigFound(dir)
    expect(result.ok).toBe(false)
    expect(result.message).toContain("opencode.json")
  })
})
describe("compareVersions", () => {
  it("orders semver-shaped triples numerically", () => {
    expect(compareVersions("1.62.7", "1.62.6")).toBe(1)
    expect(compareVersions("1.62.6", "1.62.6")).toBe(0)
    expect(compareVersions("1.62.5", "1.62.6")).toBe(-1)
    expect(compareVersions("2.0.0", "1.99.99")).toBe(1)
  })

  it("ignores prerelease/build metadata instead of producing NaN", () => {
    // Previously: Number("0-beta") is NaN, Math.sign(NaN) is NaN, so this
    // silently evaluated as neither newer nor older nor equal.
    expect(compareVersions("1.63.0-beta.1", "1.62.6")).toBe(1)
    expect(compareVersions("1.62.6+build5", "1.62.6")).toBe(0)
    expect(compareVersions("1.62.5-rc.1", "1.62.6")).toBe(-1)
  })
})

describe("resolveMeridianVersion / checkMeridianVersion", () => {
  let dir: string
  let packageJsonPath: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "proxy-meridian-pkg-"))
    packageJsonPath = join(dir, "package.json")
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("reads the version field", async () => {
    await writeFile(packageJsonPath, JSON.stringify({ name: "@rynfar/meridian", version: "1.62.7" }), "utf8")
    expect(await resolveMeridianVersion(packageJsonPath)).toBe("1.62.7")
  })

  it("returns undefined when the file doesn't exist", async () => {
    expect(await resolveMeridianVersion(join(dir, "missing.json"))).toBeUndefined()
  })

  it("passes when the installed version is at or above the minimum safe version", async () => {
    await writeFile(packageJsonPath, JSON.stringify({ version: MIN_SAFE_MERIDIAN_VERSION }), "utf8")
    const result = await checkMeridianVersion(packageJsonPath)
    expect(result.ok).toBe(true)
  })

  it("fails and cites the issue when the installed version predates the fix", async () => {
    await writeFile(packageJsonPath, JSON.stringify({ version: "1.62.5" }), "utf8")
    const result = await checkMeridianVersion(packageJsonPath)
    expect(result.ok).toBe(false)
    expect(result.message).toContain("meridian#848")
  })

  it("fails when meridian's package.json cannot be found at all", async () => {
    const result = await checkMeridianVersion(join(dir, "missing.json"))
    expect(result.ok).toBe(false)
  })

  it("passes for a prerelease version at or above the minimum safe version", async () => {
    await writeFile(packageJsonPath, JSON.stringify({ version: "1.63.0-beta.1" }), "utf8")
    const result = await checkMeridianVersion(packageJsonPath)
    expect(result.ok).toBe(true)
  })
})

describe("findPackageJsonUpwards", () => {
  let dir: string

  beforeEach(async () => {
    dir = await realpath(await mkdtemp(join(tmpdir(), "proxy-walkup-")))
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("finds the nearest ancestor package.json with the requested name", async () => {
    const pkgRoot = join(dir, "node_modules", "@rynfar", "meridian")
    await mkdir(join(pkgRoot, "dist", "nested"), { recursive: true })
    await writeFile(join(pkgRoot, "package.json"), JSON.stringify({ name: MERIDIAN_PACKAGE_NAME, version: "1.62.9" }), "utf8")

    expect(await findPackageJsonUpwards(join(pkgRoot, "dist", "nested"), MERIDIAN_PACKAGE_NAME)).toBe(
      join(pkgRoot, "package.json"),
    )
  })

  it("skips ancestor package.json files whose name does not match", async () => {
    const pkgRoot = join(dir, "node_modules", "@rynfar", "meridian")
    await mkdir(join(pkgRoot, "dist"), { recursive: true })
    await writeFile(join(dir, "package.json"), JSON.stringify({ name: "some-app" }), "utf8")
    await writeFile(join(pkgRoot, "package.json"), JSON.stringify({ name: MERIDIAN_PACKAGE_NAME }), "utf8")

    expect(await findPackageJsonUpwards(join(pkgRoot, "dist"), "some-app")).toBe(join(dir, "package.json"))
  })

  it("returns undefined when no ancestor matches", async () => {
    await mkdir(join(dir, "a", "b"), { recursive: true })
    expect(await findPackageJsonUpwards(join(dir, "a", "b"), MERIDIAN_PACKAGE_NAME)).toBeUndefined()
  })
})

describe("resolveMeridianPackageJsonPath", () => {
  let dir: string
  const neverExec = async () => {
    throw new Error("exec should not be reached")
  }

  beforeEach(async () => {
    dir = await realpath(await mkdtemp(join(tmpdir(), "proxy-resolve-")))
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  // Mirrors the real @rynfar/meridian package shape: an `exports` map with a
  // "." entry and NO "./package.json" subpath.
  async function installFixtureMeridian(root: string, version: string): Promise<string> {
    const pkgRoot = join(root, "node_modules", "@rynfar", "meridian")
    await mkdir(join(pkgRoot, "dist"), { recursive: true })
    await writeFile(
      join(pkgRoot, "package.json"),
      JSON.stringify({
        name: MERIDIAN_PACKAGE_NAME,
        version,
        type: "module",
        exports: { ".": "./dist/index.js" },
      }),
      "utf8",
    )
    await writeFile(join(pkgRoot, "dist", "index.js"), "export default {}\n", "utf8")
    return join(pkgRoot, "package.json")
  }

  it("the fixture really does reproduce ERR_PACKAGE_PATH_NOT_EXPORTED (the old approach's failure)", async () => {
    await installFixtureMeridian(dir, "1.62.9")
    const require = createRequire(join(dir, "noop.js"))
    let thrown: NodeJS.ErrnoException | undefined
    try {
      require.resolve("@rynfar/meridian/package.json")
    } catch (error) {
      thrown = error as NodeJS.ErrnoException
    }
    expect(thrown?.code).toBe("ERR_PACKAGE_PATH_NOT_EXPORTED")
    // ...while the "." export resolves fine, which is what the fix leans on.
    expect(require.resolve("@rynfar/meridian")).toBe(join(dir, "node_modules", "@rynfar", "meridian", "dist", "index.js"))
  })

  it("resolves the package.json of an exports-gated meridian installed locally", async () => {
    const expected = await installFixtureMeridian(dir, "1.62.9")
    expect(await resolveMeridianPackageJsonPath(dir, neverExec)).toBe(expected)
  })

  it("its version feeds the doctor check end to end", async () => {
    await installFixtureMeridian(dir, "1.62.5")
    const path = await resolveMeridianPackageJsonPath(dir, neverExec)
    const result = await checkMeridianVersion(path!)
    expect(result.ok).toBe(false)
    expect(result.message).toContain("meridian#848")
  })

  it("falls back to the npm global root when meridian is not locally resolvable", async () => {
    const globalRoot = join(dir, "global-node-modules")
    const pluginRoot = join(globalRoot, "opencode-with-claude", "node_modules", "@rynfar", "meridian")
    await mkdir(pluginRoot, { recursive: true })
    await writeFile(join(pluginRoot, "package.json"), JSON.stringify({ name: MERIDIAN_PACKAGE_NAME, version: "1.63.0" }), "utf8")

    const calls: Array<{ command: string; args: string[] }> = []
    const exec = async (command: string, args: string[]) => {
      calls.push({ command, args })
      return { stdout: `${globalRoot}\n` }
    }

    // `dir` itself has no node_modules/@rynfar/meridian, so strategy 1 fails.
    expect(await resolveMeridianPackageJsonPath(join(dir, "empty-project"), exec)).toBe(join(pluginRoot, "package.json"))
    expect(calls).toEqual([{ command: "npm", args: ["root", "-g"] }])
  })

  it("falls back to meridian installed directly at the npm global root", async () => {
    const globalRoot = join(dir, "global-node-modules")
    const pkgRoot = join(globalRoot, "@rynfar", "meridian")
    await mkdir(pkgRoot, { recursive: true })
    await writeFile(join(pkgRoot, "package.json"), JSON.stringify({ name: MERIDIAN_PACKAGE_NAME, version: "1.63.0" }), "utf8")

    const exec = async () => ({ stdout: `${globalRoot}\n` })
    expect(await resolveMeridianPackageJsonPath(join(dir, "empty-project"), exec)).toBe(join(pkgRoot, "package.json"))
  })

  it("returns undefined when neither local nor global resolution finds meridian", async () => {
    const exec = async () => ({ stdout: `${join(dir, "nowhere")}\n` })
    expect(await resolveMeridianPackageJsonPath(join(dir, "empty-project"), exec)).toBeUndefined()
  })

  it("returns undefined when `npm root -g` itself fails", async () => {
    const exec = async () => {
      throw new Error("npm: command not found")
    }
    expect(await resolveMeridianPackageJsonPath(join(dir, "empty-project"), exec)).toBeUndefined()
  })
})
