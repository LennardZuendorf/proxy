import { describe, expect, it } from "vitest"
import { homedir } from "node:os"
import { join } from "node:path"
import { resolveStateDir } from "../../src/state/paths.js"

describe("resolveStateDir", () => {
  it("uses XDG_STATE_HOME when set", () => {
    const dir = resolveStateDir({ XDG_STATE_HOME: "/tmp/xdg-state" })
    expect(dir).toBe(join("/tmp/xdg-state", "opencode-token-stack"))
  })

  it("falls back to ~/.local/state when unset", () => {
    const dir = resolveStateDir({})
    expect(dir).toBe(join(homedir(), ".local", "state", "opencode-token-stack"))
  })
})
