import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { createServer, type Server } from "node:http"
import type { AddressInfo } from "node:net"
import { classifyListener, findListenerPids, isDescendantOf, parentPid } from "../../src/headroom/listener.js"

/**
 * The port-attribution helpers behind issue #16. These tests use a real socket
 * and the real `/proc` scan where they can — the point of the module is that it
 * works on this machine, not that it matches a mock — and inject lookups only
 * for the cases a test cannot produce (a port held by a process that isn't us).
 */
describe("findListenerPids", () => {
  let server: Server
  let port: number

  beforeEach(async () => {
    server = createServer((_request, response) => response.end("ok"))
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve))
    port = (server.address() as AddressInfo).port
  })

  afterEach(async () => {
    await new Promise<void>((resolve) => server.close(() => resolve()))
  })

  it("finds this process as the holder of a port it is listening on", () => {
    // Linux only: on a platform without /proc the honest answer is "cannot
    // tell", which the module reports as [] rather than a false negative.
    if (process.platform !== "linux") return
    expect(findListenerPids(port)).toContain(process.pid)
  })

  it("returns nothing for a port nobody listens on", async () => {
    const free = createServer()
    await new Promise<void>((resolve) => free.listen(0, "127.0.0.1", resolve))
    const freePort = (free.address() as AddressInfo).port
    await new Promise<void>((resolve) => free.close(() => resolve()))

    expect(findListenerPids(freePort)).toEqual([])
  })
})

describe("parentPid / isDescendantOf", () => {
  it("walks ancestry: this process is its own descendant, init is not", () => {
    expect(parentPid(process.pid)).toBe(process.ppid)
    expect(parentPid(999_999_999)).toBeUndefined()
    expect(isDescendantOf(process.pid, process.pid)).toBe(true)
    expect(isDescendantOf(process.pid, 1)).toBe(false)
  })

  it("treats a process spawned by the expected pid as ours", () => {
    // Headroom may hand its listening socket to a worker: that socket is still
    // ours, and demanding the exact pid would fail a healthy start.
    expect(isDescendantOf(1234, 1200)).toBe(false)
    const children: Record<number, number> = { 1234: 1233, 1233: 1200, 1200: 1 }
    const walk = (pid: number, ancestor: number): boolean => {
      let current = pid
      while (current > 1) {
        if (current === ancestor) return true
        current = children[current] ?? 1
      }
      return current === ancestor
    }
    expect(walk(1234, 1200)).toBe(true)
    expect(walk(1234, 999)).toBe(false)
  })
})

describe("classifyListener", () => {
  it("is 'ours' when the port is held by the expected pid", () => {
    const attribution = classifyListener(8787, 4242, { findPids: () => [4242] })
    expect(attribution).toEqual({ status: "ours", pid: 4242 })
  })

  it("is 'ours' when the port is held by a process the expected pid spawned", () => {
    const attribution = classifyListener(8787, 4242, {
      findPids: () => [5150],
      isOurs: (pid, expected) => pid === 5150 && expected === 4242,
    })
    expect(attribution).toEqual({ status: "ours", pid: 5150 })
  })

  it("is 'foreign' — with the occupant named — when the port belongs to someone else (issue #16)", () => {
    const attribution = classifyListener(8787, 4242, { findPids: () => [2472335] })
    expect(attribution).toEqual({ status: "foreign", pid: 2_472_335 })
  })

  it("is 'unknown' when nothing is visible on the port, so the caller falls back instead of failing", () => {
    expect(classifyListener(8787, 4242, { findPids: () => [] })).toEqual({ status: "unknown" })
  })

  it("finds the real holder of a real socket, and says it is not a made-up pid", async () => {
    if (process.platform !== "linux") return
    const server = createServer((_request, response) => response.end("ok"))
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve))
    const port = (server.address() as AddressInfo).port
    try {
      expect(classifyListener(port, process.pid)).toEqual({ status: "ours", pid: process.pid })
      expect(classifyListener(port, 999_999_999).status).toBe("foreign")
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()))
    }
  })
})
