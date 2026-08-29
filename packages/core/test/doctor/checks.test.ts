import { describe, expect, it } from "vitest"
import { checkHeadroomHealth, checkMeridianProfileActive, type Fetcher } from "../../src/doctor/checks.js"

function fakeFetcher(response: { ok: boolean; status: number; body: string }): Fetcher {
  return async () => ({ ok: response.ok, status: response.status, text: async () => response.body })
}

describe("checkHeadroomHealth", () => {
  it("is ok when /health responds successfully", async () => {
    const result = await checkHeadroomHealth("http://127.0.0.1:8787", fakeFetcher({ ok: true, status: 200, body: "" }))
    expect(result).toEqual({ name: "headroom-health", ok: true, message: "headroom responded 200 at http://127.0.0.1:8787/health" })
  })

  it("is not ok when /health responds with an error status", async () => {
    const result = await checkHeadroomHealth("http://127.0.0.1:8787", fakeFetcher({ ok: false, status: 500, body: "" }))
    expect(result.ok).toBe(false)
  })

  it("is not ok when the request throws", async () => {
    const throwingFetcher: Fetcher = async () => {
      throw new Error("ECONNREFUSED")
    }
    const result = await checkHeadroomHealth("http://127.0.0.1:8787", throwingFetcher)
    expect(result.ok).toBe(false)
    expect(result.message).toContain("ECONNREFUSED")
  })
})

describe("checkMeridianProfileActive", () => {
  const check = (body: string) =>
    checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", fakeFetcher({ ok: true, status: 200, body }))

  it("is ok when the expected profile is first in the list with no explicit active marker", async () => {
    // The realistic default Meridian shape: no active flag, first entry wins.
    const result = await check('[{"id":"via-headroom","type":"api"},{"id":"personal","type":"claude-max"}]')
    expect(result.ok).toBe(true)
    expect(result.message).toContain("is active")
  })

  it("is ok when the expected profile is the only one listed", async () => {
    const result = await check('[{"id":"via-headroom","type":"api"}]')
    expect(result.ok).toBe(true)
  })

  it("is ok when a top-level activeProfile field names the expected profile", async () => {
    const result = await check(
      '{"activeProfile":"via-headroom","profiles":[{"id":"personal"},{"id":"via-headroom"}]}',
    )
    expect(result.ok).toBe(true)
  })

  it("is ok when a per-profile isActive flag marks the expected profile, even if it is not first", async () => {
    const result = await check(
      '[{"id":"personal","isActive":false},{"id":"via-headroom","isActive":true}]',
    )
    expect(result.ok).toBe(true)
  })

  it("is NOT ok when the profile is listed but another one is first (the silent-bypass case)", async () => {
    const result = await check('[{"id":"personal","type":"claude-max"},{"id":"via-headroom","type":"api"}]')
    expect(result.ok).toBe(false)
    expect(result.message).toContain("exists but is not the active profile")
    expect(result.message).toContain('active: "personal"')
  })

  it("is NOT ok when a top-level activeProfile names a different profile", async () => {
    const result = await check('{"activeProfile":"personal","profiles":[{"id":"via-headroom"},{"id":"personal"}]}')
    expect(result.ok).toBe(false)
    expect(result.message).toContain("exists but is not the active profile")
    expect(result.message).toContain('active: "personal"')
  })

  it("is NOT ok when another profile carries the explicit active flag", async () => {
    const result = await check('[{"id":"via-headroom","active":false},{"id":"personal","active":true}]')
    expect(result.ok).toBe(false)
    expect(result.message).toContain("exists but is not the active profile")
  })

  it("is not ok when the expected profile id is absent (possible second-instance split-brain)", async () => {
    const result = await check('[{"id":"personal","type":"claude-max"}]')
    expect(result.ok).toBe(false)
    expect(result.message).toContain("second Meridian instance")
  })

  it("falls back to a substring check when the body is not JSON at all", async () => {
    const present = await check("profiles: via-headroom (api)")
    expect(present.ok).toBe(true)
    expect(present.message).toContain("could not confirm it is active")

    const absent = await check("profiles: personal (claude-max)")
    expect(absent.ok).toBe(false)
    expect(absent.message).toContain("second Meridian instance")
  })

  it("is not ok when /profiles/list responds with an error status", async () => {
    const result = await checkMeridianProfileActive(
      "http://127.0.0.1:3456",
      "via-headroom",
      fakeFetcher({ ok: false, status: 500, body: "" }),
    )
    expect(result.ok).toBe(false)
    expect(result.message).toContain("500")
  })

  it("is not ok when meridian is unreachable", async () => {
    const throwingFetcher: Fetcher = async () => {
      throw new Error("ECONNREFUSED")
    }
    const result = await checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", throwingFetcher)
    expect(result.ok).toBe(false)
  })
})
