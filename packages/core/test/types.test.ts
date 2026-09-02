import { describe, expect, it } from "vitest"
import { buildConnectionInfo, compatRoute, DEFAULT_PORTS } from "../src/types.js"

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
})
