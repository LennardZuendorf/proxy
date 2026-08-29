import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  buildViaHeadroomProfile,
  mergeProfile,
  VIA_HEADROOM_PROFILE_ID,
  writeViaHeadroomProfile,
} from "../../src/meridian/profile.js"

describe("buildViaHeadroomProfile", () => {
  it("is an api-type profile with a baseUrl and no apiKey", () => {
    const profile = buildViaHeadroomProfile("http://127.0.0.1:8787")
    expect(profile).toEqual({ id: VIA_HEADROOM_PROFILE_ID, type: "api", baseUrl: "http://127.0.0.1:8787" })
  })
})

describe("mergeProfile", () => {
  it("appends a new profile", () => {
    const result = mergeProfile([{ id: "personal", type: "claude-max" }], { id: "via-headroom", type: "api" })
    expect(result).toEqual([{ id: "personal", type: "claude-max" }, { id: "via-headroom", type: "api" }])
  })

  it("replaces an existing profile with the same id in place", () => {
    const result = mergeProfile(
      [{ id: "via-headroom", type: "api", baseUrl: "http://old" }],
      { id: "via-headroom", type: "api", baseUrl: "http://new" },
    )
    expect(result).toEqual([{ id: "via-headroom", type: "api", baseUrl: "http://new" }])
  })
})

describe("writeViaHeadroomProfile", () => {
  let dir: string
  let path: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "token-stack-meridian-"))
    path = join(dir, "profiles.json")
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("creates profiles.json when it doesn't exist", async () => {
    await writeViaHeadroomProfile(path, "http://127.0.0.1:8787")
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written).toEqual([{ id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787" }])
  })

  it("preserves unrelated existing profiles", async () => {
    await writeFile(path, JSON.stringify([{ id: "personal", type: "claude-max" }]), "utf8")
    await writeViaHeadroomProfile(path, "http://127.0.0.1:8787")
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written).toEqual([
      { id: "personal", type: "claude-max" },
      { id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787" },
    ])
  })
})
