import { describe, expect, it } from "vitest"
import { isActive, makeActive, parseActiveFromListPayload } from "../../src/meridian/activation.js"

describe("isActive", () => {
  it("is true only for the first entry's id", () => {
    expect(isActive([{ id: "a" }, { id: "b" }], "a")).toBe(true)
    expect(isActive([{ id: "a" }, { id: "b" }], "b")).toBe(false)
  })

  it("is false for an empty list", () => {
    expect(isActive([], "a")).toBe(false)
  })
})

describe("makeActive", () => {
  it("moves the matching entry to the front", () => {
    expect(makeActive([{ id: "a" }, { id: "b" }, { id: "c" }], "b")).toEqual([{ id: "b" }, { id: "a" }, { id: "c" }])
  })

  it("is a no-op when the entry is already first", () => {
    const profiles = [{ id: "a" }, { id: "b" }]
    expect(makeActive(profiles, "a")).toBe(profiles)
  })

  it("is a no-op when the id is absent", () => {
    const profiles = [{ id: "a" }, { id: "b" }]
    expect(makeActive(profiles, "z")).toBe(profiles)
  })
})

describe("parseActiveFromListPayload", () => {
  it("falls back to list order when there is no explicit marker", () => {
    expect(parseActiveFromListPayload([{ id: "a" }, { id: "b" }], "a")).toEqual({
      present: true,
      active: true,
      activeId: "a",
    })
  })

  it("honors a top-level activeProfile field over list order", () => {
    const result = parseActiveFromListPayload({ activeProfile: "b", profiles: [{ id: "a" }, { id: "b" }] }, "b")
    expect(result).toEqual({ present: true, active: true, activeId: "b" })
  })

  it("honors a per-entry isActive/active flag over list order", () => {
    const result = parseActiveFromListPayload([{ id: "a", isActive: false }, { id: "b", isActive: true }], "b")
    expect(result).toEqual({ present: true, active: true, activeId: "b" })
  })

  it("reports present-but-not-active when the id is listed but not first/marked", () => {
    const result = parseActiveFromListPayload([{ id: "a" }, { id: "b" }], "b")
    expect(result).toEqual({ present: true, active: false, activeId: "a" })
  })

  it("reports absent when the id isn't in the payload at all", () => {
    const result = parseActiveFromListPayload([{ id: "a" }], "z")
    expect(result).toEqual({ present: false, active: false, activeId: "a" })
  })
})
