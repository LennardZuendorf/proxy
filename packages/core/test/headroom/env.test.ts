import { describe, expect, it } from "vitest"
import { buildHeadroomEnv } from "../../src/headroom/env.js"

describe("buildHeadroomEnv", () => {
  it("sets port, host, and disables the opt-out telemetry beacon", () => {
    const env = buildHeadroomEnv({ ports: { headroom: 8787, meridian: 3456 }, baseEnv: {} })
    expect(env.HEADROOM_PORT).toBe("8787")
    expect(env.HEADROOM_HOST).toBe("127.0.0.1")
    expect(env.HEADROOM_BEACON).toBe("off")
  })

  it("preserves the base environment", () => {
    const env = buildHeadroomEnv({ ports: { headroom: 8787, meridian: 3456 }, baseEnv: { PATH: "/usr/bin" } })
    expect(env.PATH).toBe("/usr/bin")
  })

  it("only sets ANTHROPIC_TARGET_API_URL when explicitly given", () => {
    const withoutOverride = buildHeadroomEnv({ ports: { headroom: 8787, meridian: 3456 }, baseEnv: {} })
    expect(withoutOverride.ANTHROPIC_TARGET_API_URL).toBeUndefined()

    const withOverride = buildHeadroomEnv({
      ports: { headroom: 8787, meridian: 3456 },
      baseEnv: {},
      anthropicTargetApiUrl: "https://api.anthropic.com",
    })
    expect(withOverride.ANTHROPIC_TARGET_API_URL).toBe("https://api.anthropic.com")
  })
})
