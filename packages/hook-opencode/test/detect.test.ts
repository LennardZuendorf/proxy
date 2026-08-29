import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  checkMeridianVersion,
  checkOpencodeConfigFound,
  compareVersions,
  findOpencodeConfigPath,
  MIN_SAFE_MERIDIAN_VERSION,
  resolveMeridianVersion,
} from "../src/detect.js"

describe("findOpencodeConfigPath / checkOpencodeConfigFound", () => {
  let dir: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "token-stack-detect-"))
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

  it("checkOpencodeConfigFound is ok when opencode.json exists", async () => {
    await writeFile(join(dir, "opencode.json"), "{}", "utf8")
    const result = await checkOpencodeConfigFound(dir)
    expect(result.ok).toBe(true)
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
})

describe("resolveMeridianVersion / checkMeridianVersion", () => {
  let dir: string
  let packageJsonPath: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "token-stack-meridian-pkg-"))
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
})
