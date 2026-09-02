import { describe, expect, it } from "vitest"
import * as core from "../src/index.js"

describe("core package barrel", () => {
  it("exports the full public surface", () => {
    expect(typeof core.buildConnectionInfo).toBe("function")
    expect(typeof core.resolveStateDir).toBe("function")
    expect(typeof core.buildHeadroomEnv).toBe("function")
    expect(typeof core.startHeadroom).toBe("function")
    expect(typeof core.stopHeadroom).toBe("function")
    expect(typeof core.readSavingsReport).toBe("function")
    expect(typeof core.writeViaHeadroomProfile).toBe("function")
    expect(typeof core.activateViaHeadroomProfile).toBe("function")
    expect(core.VIA_HEADROOM_PROFILE_ID).toBe("via-headroom")
    expect(typeof core.checkHeadroomHealth).toBe("function")
    expect(typeof core.checkMeridianProfileActive).toBe("function")
  })
})
