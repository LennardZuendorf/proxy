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
  it("is ok when the expected profile id appears in the response body", async () => {
    const fetchFn = fakeFetcher({ ok: true, status: 200, body: '[{"id":"via-headroom","type":"api"}]' })
    const result = await checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", fetchFn)
    expect(result.ok).toBe(true)
  })

  it("is not ok when the expected profile id is absent (possible second-instance split-brain)", async () => {
    const fetchFn = fakeFetcher({ ok: true, status: 200, body: '[{"id":"personal","type":"claude-max"}]' })
    const result = await checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", fetchFn)
    expect(result.ok).toBe(false)
    expect(result.message).toContain("second Meridian instance")
  })

  it("is not ok when meridian is unreachable", async () => {
    const throwingFetcher: Fetcher = async () => {
      throw new Error("ECONNREFUSED")
    }
    const result = await checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", throwingFetcher)
    expect(result.ok).toBe(false)
  })
})
