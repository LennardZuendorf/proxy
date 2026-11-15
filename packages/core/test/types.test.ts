import { describe, expect, it } from "vitest"
import { buildConnectionInfo, compatRoute, DEFAULT_PORTS, resolvePorts } from "../src/types.js"

describe("compatRoute", () => {
  it("routes through headroom with the upstream tagged in a header", () => {
    const route = compatRoute("http://127.0.0.1:8787", "https://openrouter.ai/api")
    expect(route).toEqual({
      baseUrl: "http://127.0.0.1:8787/v1",
      headers: { "x-headroom-base-url": "https://openrouter.ai/api" },
    })
  })
})

describe("buildConnectionInfo", () => {
  it("derives claude/openai/headroom URLs from the configured ports", () => {
    const info = buildConnectionInfo(DEFAULT_PORTS)
    expect(info.claude.baseUrl).toBe("http://127.0.0.1:3456")
    expect(info.openai.baseUrl).toBe("http://127.0.0.1:8787/v1")
    expect(info.headroomBaseUrl).toBe("http://127.0.0.1:8787")
  })

  it("follows overridden ports, so a moved stack is not advertised at 8787", () => {
    const info = buildConnectionInfo({ headroom: 9000, meridian: 4000 })
    expect(info.claude.baseUrl).toBe("http://127.0.0.1:4000")
    expect(info.openai.baseUrl).toBe("http://127.0.0.1:9000/v1")
    expect(info.headroomBaseUrl).toBe("http://127.0.0.1:9000")
  })
})

describe("resolvePorts", () => {
  it("falls back to DEFAULT_PORTS when nothing is set", () => {
    expect(resolvePorts({})).toEqual(DEFAULT_PORTS)
  })

  it("honours an inherited HEADROOM_PORT — the variable headroom reads itself", () => {
    expect(resolvePorts({ HEADROOM_PORT: "9000" }).headroom).toBe(9000)
  })

  it("prefers PROXY_HEADROOM_PORT over an inherited HEADROOM_PORT", () => {
    const ports = resolvePorts({ PROXY_HEADROOM_PORT: "9001", HEADROOM_PORT: "9000" })
    expect(ports.headroom).toBe(9001)
  })

  it("reads PROXY_MERIDIAN_PORT independently of the headroom port", () => {
    expect(resolvePorts({ PROXY_MERIDIAN_PORT: "4000" })).toEqual({ headroom: 8787, meridian: 4000 })
  })

  it("treats an empty value as unset — `PROXY_HEADROOM_PORT=` is not port 0", () => {
    expect(resolvePorts({ PROXY_HEADROOM_PORT: "", HEADROOM_PORT: "   " })).toEqual(DEFAULT_PORTS)
  })

  it("accepts surrounding whitespace", () => {
    expect(resolvePorts({ PROXY_HEADROOM_PORT: " 9000 " }).headroom).toBe(9000)
  })

  it.each([
    ["abc", /not a TCP port/],
    ["87-87", /not a TCP port/],
    ["0", /out of range/],
    ["65536", /out of range/],
    ["-1", /not a TCP port/],
  ])("throws a message naming the variable for %s", (value, pattern) => {
    expect(() => resolvePorts({ PROXY_HEADROOM_PORT: value })).toThrow(/PROXY_HEADROOM_PORT=".*"/)
    expect(() => resolvePorts({ PROXY_HEADROOM_PORT: value })).toThrow(pattern as RegExp)
  })

  it("throws rather than silently defaulting when the override is malformed", () => {
    // Falling back to 8787 would re-create exactly the collision the override
    // exists to avoid (issue #4), so a typo has to be an error, not a warning.
    expect(() => resolvePorts({ PROXY_MERIDIAN_PORT: "nope" })).toThrow(/PROXY_MERIDIAN_PORT/)
  })
})
