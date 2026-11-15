import { describe, expect, it } from "vitest"
import { isActive, makeActive, parseActiveFromListPayload, resolveActiveId } from "../../src/meridian/activation.js"

describe("resolveActiveId", () => {
  it("falls back to list order when no entry carries a flag", () => {
    expect(resolveActiveId([{ id: "a" }, { id: "b" }])).toBe("a")
  })

  it("honours isActive over list order", () => {
    expect(resolveActiveId([{ id: "a" }, { id: "b", isActive: true }])).toBe("b")
  })

  it("honours the older `active` spelling too", () => {
    expect(resolveActiveId([{ id: "a" }, { id: "b", active: true }])).toBe("b")
  })

  it("falls back to list order when every flag is false", () => {
    expect(resolveActiveId([{ id: "a", isActive: false }, { id: "b", isActive: false }])).toBe("a")
  })

  it("is undefined for an empty list", () => {
    expect(resolveActiveId([])).toBeUndefined()
  })
})

describe("isActive", () => {
  it("is true only for the first entry's id when no flag is present", () => {
    expect(isActive([{ id: "a" }, { id: "b" }], "a")).toBe(true)
    expect(isActive([{ id: "a" }, { id: "b" }], "b")).toBe(false)
  })

  it("follows a flag on a non-first entry, not the order", () => {
    const entries = [{ id: "a" }, { id: "b", isActive: true }]
    expect(isActive(entries, "b")).toBe(true)
    expect(isActive(entries, "a")).toBe(false)
  })

  it("is false for an empty list", () => {
    expect(isActive([], "a")).toBe(false)
  })
})

describe("makeActive", () => {
  it("moves the matching entry to the front and marks it active", () => {
    expect(makeActive([{ id: "a" }, { id: "b" }, { id: "c" }], "b")).toEqual([
      { id: "b", isActive: true },
      { id: "a" },
      { id: "c" },
    ])
  })

  it("clears a foreign flag so the hoist and the flag cannot disagree", () => {
    const result = makeActive([{ id: "personal", isActive: true }, { id: "via-headroom" }], "via-headroom")
    expect(result).toEqual([{ id: "via-headroom", isActive: true }, { id: "personal" }])
    expect(resolveActiveId(result)).toBe("via-headroom")
  })

  it("clears the older `active` spelling as well", () => {
    const result = makeActive([{ id: "personal", active: true }, { id: "via-headroom" }], "via-headroom")
    expect(result).toEqual([{ id: "via-headroom", isActive: true }, { id: "personal" }])
  })

  it("still normalises flags when the entry is already first", () => {
    const result = makeActive([{ id: "via-headroom" }, { id: "personal", isActive: true }], "via-headroom")
    expect(result).toEqual([{ id: "via-headroom", isActive: true }, { id: "personal" }])
  })

  it("is idempotent — a second call changes nothing", () => {
    const once = makeActive([{ id: "personal" }, { id: "via-headroom" }], "via-headroom")
    expect(makeActive(once, "via-headroom")).toEqual(once)
  })

  it("does not mutate the input array or its entries", () => {
    const profiles = [{ id: "personal", isActive: true }, { id: "via-headroom" }]
    const snapshot = JSON.parse(JSON.stringify(profiles))
    makeActive(profiles, "via-headroom")
    expect(profiles).toEqual(snapshot)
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

  it("reports the flagged entry as active even though another entry is listed first", () => {
    const result = parseActiveFromListPayload([{ id: "a" }, { id: "b", isActive: true }], "a")
    expect(result).toEqual({ present: true, active: false, activeId: "b" })
  })

  it("reports present-but-not-active when the id is listed but not first/marked", () => {
    const result = parseActiveFromListPayload([{ id: "a" }, { id: "b" }], "b")
    expect(result).toEqual({ present: true, active: false, activeId: "a" })
  })

  it("reports absent when the id isn't in the payload at all", () => {
    const result = parseActiveFromListPayload([{ id: "a" }], "z")
    expect(result).toEqual({ present: false, active: false, activeId: "a" })
  })

  it("agrees with isActive on the same entries — the rule is shared, not re-implemented", () => {
    const cases: Array<Array<{ id: string; isActive?: boolean }>> = [
      [{ id: "a" }, { id: "b" }],
      [{ id: "a" }, { id: "b", isActive: true }],
      [{ id: "a", isActive: true }, { id: "b" }],
    ]
    for (const entries of cases) {
      for (const id of ["a", "b"]) {
        const parsed = parseActiveFromListPayload(entries, id)
        expect(parsed.active).toBe(isActive(entries, id))
        expect(parsed.activeId).toBe(resolveActiveId(entries))
      }
    }
  })
})
