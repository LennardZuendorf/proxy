import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { readTextOrEmpty, updateJsonc } from "../src/jsonc.js"

describe("readTextOrEmpty", () => {
  let dir: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "token-stack-jsonc-"))
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("returns the file's contents when it exists", async () => {
    const path = join(dir, "f.json")
    await writeFile(path, '{"a":1}', "utf8")
    expect(await readTextOrEmpty(path)).toBe('{"a":1}')
  })

  it("returns an empty string when the file doesn't exist", async () => {
    expect(await readTextOrEmpty(join(dir, "missing.json"))).toBe("")
  })
})

describe("updateJsonc", () => {
  it("creates a document from the empty fallback when existingText is empty", () => {
    const result = updateJsonc("", [{ path: ["a"], value: 1 }])
    expect(JSON.parse(result)).toEqual({ a: 1 })
  })

  it("sets a nested path, creating intermediate objects as needed", () => {
    const result = updateJsonc("{}", [{ path: ["provider", "openai", "options", "baseURL"], value: "http://x" }])
    expect(JSON.parse(result)).toEqual({ provider: { openai: { options: { baseURL: "http://x" } } } })
  })

  it("preserves comments and unrelated keys outside the touched path", () => {
    // Strip the comment for JSON.parse, but assert on the raw text too — the
    // point of this test is that the comment survives in the actual output.
    const original = ["{", '  // keep me', '  "model": "keep-me",', '  "plugin": []', "}"].join("\n")
    const result = updateJsonc(original, [{ path: ["plugin"], value: ["opencode-with-claude"] }])
    expect(result).toContain("// keep me")
    const withoutComment = JSON.parse(result.replace("// keep me\n", ""))
    expect(withoutComment.model).toBe("keep-me")
    expect(withoutComment.plugin).toEqual(["opencode-with-claude"])
  })

  it("replaces the whole document for a root (empty-path) edit", () => {
    const result = updateJsonc('{"old":true}', [{ path: [], value: [{ id: "a" }] }], "[]")
    expect(JSON.parse(result)).toEqual([{ id: "a" }])
  })

  it("uses the given emptyFallback (e.g. an array) when existingText is empty", () => {
    const result = updateJsonc(undefined, [{ path: [], value: [{ id: "a" }] }], "[]")
    expect(JSON.parse(result)).toEqual([{ id: "a" }])
  })

  it("applies multiple edits in sequence", () => {
    const result = updateJsonc("{}", [
      { path: ["plugin"], value: ["p"] },
      { path: ["provider", "openai", "options", "baseURL"], value: "http://x" },
    ])
    expect(JSON.parse(result)).toEqual({ plugin: ["p"], provider: { openai: { options: { baseURL: "http://x" } } } })
  })
})
