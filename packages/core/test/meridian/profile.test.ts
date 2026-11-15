import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  activateViaHeadroomProfile,
  buildViaHeadroomProfile,
  mergeProfileFirst,
  readProfiles,
  VIA_HEADROOM_PROFILE_ID,
  writeViaHeadroomProfile,
  type ProfileActivator,
} from "../../src/meridian/profile.js"

describe("buildViaHeadroomProfile", () => {
  it("is an api-type profile with a baseUrl and no apiKey", () => {
    const profile = buildViaHeadroomProfile("http://127.0.0.1:8787")
    expect(profile).toEqual({ id: VIA_HEADROOM_PROFILE_ID, type: "api", baseUrl: "http://127.0.0.1:8787" })
  })
})

describe("mergeProfileFirst", () => {
  it("puts a new profile at index 0 of an empty list, flagged active", () => {
    expect(mergeProfileFirst([], { id: "via-headroom", type: "api" })).toEqual([
      { id: "via-headroom", type: "api", isActive: true },
    ])
  })

  it("puts a new profile FIRST, not last, when unrelated profiles already exist", () => {
    // Meridian's fallback is first-wins, so appending would leave via-headroom inert.
    const result = mergeProfileFirst([{ id: "personal", type: "claude-max" }], { id: "via-headroom", type: "api" })
    expect(result).toEqual([{ id: "via-headroom", type: "api", isActive: true }, { id: "personal", type: "claude-max" }])
    expect(result[0].id).toBe("via-headroom")
  })

  it("clears a foreign isActive flag, so order and flag cannot point at different profiles", () => {
    // The ledger scenario: if Meridian honours `isActive` and the user's
    // `personal` entry carries it, a hoist-only merge keeps every Claude call
    // bypassing Headroom while doctor's order check says everything is fine.
    const result = mergeProfileFirst(
      [
        { id: "personal", type: "claude-max", isActive: true },
        { id: "work", type: "api" },
      ],
      { id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787" },
    )
    expect(result).toEqual([
      { id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787", isActive: true },
      { id: "personal", type: "claude-max" },
      { id: "work", type: "api" },
    ])
  })

  it("replaces an existing profile with the same id rather than duplicating it", () => {
    const result = mergeProfileFirst(
      [{ id: "via-headroom", type: "api", baseUrl: "http://old" }],
      { id: "via-headroom", type: "api", baseUrl: "http://new" },
    )
    expect(result).toEqual([{ id: "via-headroom", type: "api", baseUrl: "http://new", isActive: true }])
  })

  it("moves an existing via-headroom entry to index 0 when it was not already first", () => {
    const result = mergeProfileFirst(
      [
        { id: "personal", type: "claude-max" },
        { id: "via-headroom", type: "api", baseUrl: "http://old" },
        { id: "work", type: "api" },
      ],
      { id: "via-headroom", type: "api", baseUrl: "http://new" },
    )
    expect(result).toEqual([
      { id: "via-headroom", type: "api", baseUrl: "http://new", isActive: true },
      { id: "personal", type: "claude-max" },
      { id: "work", type: "api" },
    ])
  })

  it("preserves the relative order of the other profiles", () => {
    const result = mergeProfileFirst(
      [{ id: "a" }, { id: "b" }, { id: "c" }],
      { id: "via-headroom", type: "api" },
    )
    expect(result.map((p) => p.id)).toEqual(["via-headroom", "a", "b", "c"])
  })
})

describe("activateViaHeadroomProfile", () => {
  it("POSTs the profile id to /profiles/active and reports success", async () => {
    const calls: Array<{ url: string; init: unknown }> = []
    const activate: ProfileActivator = async (url, init) => {
      calls.push({ url, init })
      return { ok: true, status: 200 }
    }

    const result = await activateViaHeadroomProfile("http://127.0.0.1:3456", activate)

    expect(result).toEqual({ activated: true, status: 200 })
    expect(calls).toEqual([
      {
        url: "http://127.0.0.1:3456/profiles/active",
        init: {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ id: VIA_HEADROOM_PROFILE_ID }),
        },
      },
    ])
  })

  it("reports not-activated (without throwing) when meridian answers with an error status", async () => {
    const activate: ProfileActivator = async () => ({ ok: false, status: 404 })
    expect(await activateViaHeadroomProfile("http://127.0.0.1:3456", activate)).toEqual({
      activated: false,
      status: 404,
    })
  })

  it("reports not-activated (without throwing) when meridian is not running", async () => {
    const activate: ProfileActivator = async () => {
      throw new Error("ECONNREFUSED")
    }
    const result = await activateViaHeadroomProfile("http://127.0.0.1:3456", activate)
    expect(result.activated).toBe(false)
    expect(result.error).toContain("ECONNREFUSED")
  })
})

describe("writeViaHeadroomProfile", () => {
  let dir: string
  let path: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "proxy-meridian-"))
    path = join(dir, "profiles.json")
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("creates profiles.json when it doesn't exist", async () => {
    await writeViaHeadroomProfile(path, "http://127.0.0.1:8787")
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written).toEqual([{ id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787", isActive: true }])
  })

  it("preserves unrelated existing profiles but writes via-headroom first", async () => {
    await writeFile(path, JSON.stringify([{ id: "personal", type: "claude-max" }]), "utf8")
    await writeViaHeadroomProfile(path, "http://127.0.0.1:8787")
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written).toEqual([
      { id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787", isActive: true },
      { id: "personal", type: "claude-max" },
    ])
  })

  it("clears a foreign isActive flag in the file it writes", async () => {
    await writeFile(path, JSON.stringify([{ id: "personal", type: "claude-max", isActive: true }]), "utf8")
    await writeViaHeadroomProfile(path, "http://127.0.0.1:8787")
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written).toEqual([
      { id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787", isActive: true },
      { id: "personal", type: "claude-max" },
    ])
  })

  it("is idempotent — running twice keeps one via-headroom entry, still first", async () => {
    await writeFile(path, JSON.stringify([{ id: "personal", type: "claude-max" }]), "utf8")
    await writeViaHeadroomProfile(path, "http://127.0.0.1:8787")
    await writeViaHeadroomProfile(path, "http://127.0.0.1:8787")
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written.map((p: { id: string }) => p.id)).toEqual(["via-headroom", "personal"])
  })

  it("refuses to replace an object-shaped profiles.json, leaving every byte intact", async () => {
    const before = `{\n  "profiles": [{ "id": "personal", "type": "claude-max" }]\n}\n`
    await writeFile(path, before, "utf8")

    await expect(writeViaHeadroomProfile(path, "http://127.0.0.1:8787")).rejects.toThrow(/must be a JSON array/)

    // The whole point: every user profile survives, because nothing was written.
    expect(await readFile(path, "utf8")).toBe(before)
  })

  it("refuses to replace an unparseable profiles.json, leaving every byte intact", async () => {
    const before = `[{"id": "personal"},\n]\n`
    await writeFile(path, before, "utf8")

    await expect(writeViaHeadroomProfile(path, "http://127.0.0.1:8787")).rejects.toThrow(/could not parse/)
    await expect(writeViaHeadroomProfile(path, "http://127.0.0.1:8787")).rejects.toThrow(path)

    expect(await readFile(path, "utf8")).toBe(before)
  })
})

describe("readProfiles", () => {
  let dir: string
  let path: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "proxy-meridian-read-"))
    path = join(dir, "profiles.json")
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("returns an empty list when the file does not exist yet", async () => {
    expect(await readProfiles(path)).toEqual([])
  })

  it("rejects an object-shaped file with an actionable error instead of returning []", async () => {
    await writeFile(path, `{\n  "profiles": [{ "id": "personal" }]\n}\n`, "utf8")

    // Returning [] here is what made the writer replace every profile with a
    // single entry without a word (issue #3).
    await expect(readProfiles(path)).rejects.toThrow(/must be a JSON array/)
    await expect(readProfiles(path)).rejects.toThrow(path)
    await expect(readProfiles(path)).rejects.toThrow(/proxy will not modify/i)
  })

  it("rejects a malformed file with the parse detail and the path, not a raw SyntaxError", async () => {
    await writeFile(path, `[{"id": "personal"},]\n`, "utf8")

    const error = await readProfiles(path).then(
      () => undefined,
      (caught: Error) => caught,
    )
    expect(error).toBeDefined()
    expect(error!.message).toContain("could not parse")
    expect(error!.message).toContain(path)
    expect(error!.message).toMatch(/must be a JSON array/)
  })
})
