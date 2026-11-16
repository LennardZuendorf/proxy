import { afterEach, describe, expect, it } from "vitest"
import { checkHeadroomBinary, checkHeadroomHealth, checkMeridianProfileActive, type Fetcher } from "../../src/doctor/checks.js"
import { chmod } from "node:fs/promises"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

function fakeFetcher(response: { ok: boolean; status: number; body: string }): Fetcher {
  return async () => ({ ok: response.ok, status: response.status, text: async () => response.body })
}

describe("checkHeadroomBinary", () => {
  let directory: string | undefined
  afterEach(async () => {
    if (directory) await rm(directory, { recursive: true, force: true })
    directory = undefined
  })

  it("reports the resolved executable path", async () => {
    directory = await mkdtemp(join(tmpdir(), "proxy-headroom-bin-"))
    const binary = join(directory, "headroom")
    await writeFile(binary, "#!/bin/sh\nexit 0\n", "utf8")
    await chmod(binary, 0o755)
    const result = await checkHeadroomBinary({ PATH: directory })
    expect(result).toEqual({ name: "headroom-binary", ok: true, message: `headroom found at ${binary}` })
  })

  it("reports when the executable is absent", async () => {
    const result = await checkHeadroomBinary({ PATH: "" })
    expect(result).toEqual({ name: "headroom-binary", ok: false, message: "headroom not found on PATH — install 'headroom-ai[proxy]'" })
  })
})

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

  describe("when told which pid should own the port (issue #16)", () => {
    it("is ok when the recorded headroom really holds the port", async () => {
      if (process.platform !== "linux") return
      const server = createServer((_request, response) => response.end('{"status":"ok"}'))
      await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve))
      const port = (server.address() as AddressInfo).port
      try {
        const result = await checkHeadroomHealth(
          `http://127.0.0.1:${port}`,
          fakeFetcher({ ok: true, status: 200, body: "{}" }),
          { kind: "running", pid: process.pid },
        )
        expect(result.ok).toBe(true)
        expect(result.message).toContain(`(pid ${process.pid})`)
      } finally {
        await new Promise<void>((resolve) => server.close(() => resolve()))
      }
    })

    it("is not ok when something else answers 200 on the port", async () => {
      // The issue's misleading `[ok] headroom-health`: the port belonged to
      // srv-hermes-webui while the recorded headroom was dead.
      if (process.platform !== "linux") return
      const server = createServer((_request, response) => response.end("ok"))
      await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve))
      const port = (server.address() as AddressInfo).port
      try {
        const result = await checkHeadroomHealth(
          `http://127.0.0.1:${port}`,
          fakeFetcher({ ok: true, status: 200, body: "{}" }),
          { kind: "running", pid: 999_999_999 },
        )
        expect(result.ok).toBe(false)
        expect(result.message).toContain(`port ${port} is served by pid ${process.pid}`)
        expect(result.message).toContain("not headroom")
        expect(result.message).toContain("PROXY_HEADROOM_PORT=<free port> proxy up")
      } finally {
        await new Promise<void>((resolve) => server.close(() => resolve()))
      }
    })

    it("stays ok — with a caveat — when the socket cannot be attributed at all", async () => {
      // Nothing listening on this port (it was free a moment ago), so the probe
      // cannot attribute the 200 to anyone. That is the non-Linux fallback too:
      // it must degrade, not fail a healthy stack.
      const free = createServer()
      await new Promise<void>((resolve) => free.listen(0, "127.0.0.1", resolve))
      const port = (free.address() as AddressInfo).port
      await new Promise<void>((resolve) => free.close(() => resolve()))

      const result = await checkHeadroomHealth(
        `http://127.0.0.1:${port}`,
        fakeFetcher({ ok: true, status: 200, body: "{}" }),
        { kind: "running", pid: 4242 },
      )

      expect(result.ok).toBe(true)
      expect(result.message).toContain("could not confirm the responder is pid 4242")
    })
  })

  /**
   * The three pidfile states, each answered correctly. Before this, only the
   * first had an answer at all: with no live pid the check fell back to reading
   * the status code, so a foreign 200 was `[ok]` on a box with no headroom
   * installed — the exact report that opened this issue.
   *
   * All three drive the real `checkHeadroomHealth` with a stub fetcher and a
   * real listening socket, so the attribution has to come from the OS.
   */
  describe("when there is no live headroom to attribute the port to", () => {
    /** A socket this process holds, standing in for the foreign 8787 occupant. */
    const withForeignListener = async (
      run: (port: number) => Promise<void>,
    ): Promise<void> => {
      const server = createServer((_request, response) => response.end("ok"))
      await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve))
      const port = (server.address() as AddressInfo).port
      try {
        await run(port)
      } finally {
        await new Promise<void>((resolve) => server.close(() => resolve()))
      }
    }

    it("fails, naming the occupant, when no pidfile exists and something else answers 200", async () => {
      // This box: no `proxy up` ever ran, headroom is not installed, and
      // srv-hermes-webui has owned 8787 all along.
      if (process.platform !== "linux") return
      await withForeignListener(async (port) => {
        const result = await checkHeadroomHealth(
          `http://127.0.0.1:${port}`,
          fakeFetcher({ ok: true, status: 200, body: "{}" }),
          { kind: "none", pidFile: "/nonexistent/headroom.pid" },
        )
        expect(result.ok).toBe(false)
        expect(result.message).toContain("headroom not running (no pidfile at /nonexistent/headroom.pid)")
        expect(result.message).toContain(`port ${port} is served by pid ${process.pid}`)
        expect(result.message).toContain("not headroom")
        expect(result.message).toContain("PROXY_HEADROOM_PORT=<free port> proxy up")
      })
    })

    it("fails, flagging the stale pidfile, when the pidfile names a pid that is gone", async () => {
      if (process.platform !== "linux") return
      await withForeignListener(async (port) => {
        const result = await checkHeadroomHealth(
          `http://127.0.0.1:${port}`,
          fakeFetcher({ ok: true, status: 200, body: "{}" }),
          { kind: "stale", pid: 999_999_999, pidFile: "/nonexistent/headroom.pid" },
        )
        expect(result.ok).toBe(false)
        expect(result.message).toContain(
          "headroom not running (stale pidfile /nonexistent/headroom.pid names pid 999999999, which is gone)",
        )
        expect(result.message).toContain(`port ${port} is served by pid ${process.pid}`)
        expect(result.message).toContain("PROXY_HEADROOM_PORT=<free port> proxy up")
      })
    })

    it("is ok when the pidfile's pid owns the port, and never on a foreign 200", async () => {
      // The guard is the comparison, not the status code: the same 200 and the
      // same socket pass here and fail above purely on who holds the port.
      if (process.platform !== "linux") return
      await withForeignListener(async (port) => {
        const own = await checkHeadroomHealth(
          `http://127.0.0.1:${port}`,
          fakeFetcher({ ok: true, status: 200, body: "{}" }),
          { kind: "running", pid: process.pid },
        )
        expect(own.ok).toBe(true)
        expect(own.message).toContain(`(pid ${process.pid})`)

        const foreign = await checkHeadroomHealth(
          `http://127.0.0.1:${port}`,
          fakeFetcher({ ok: true, status: 200, body: "{}" }),
          { kind: "none", pidFile: "/nonexistent/headroom.pid" },
        )
        expect(foreign.ok).toBe(false)
      })
    })
  })
})

describe("checkMeridianProfileActive", () => {
  const check = (body: string) =>
    checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", fakeFetcher({ ok: true, status: 200, body }))

  it("is ok when the expected profile is first in the list with no explicit active marker", async () => {
    // The realistic default Meridian shape: no active flag, first entry wins.
    const result = await check('[{"id":"via-headroom","type":"api"},{"id":"personal","type":"claude-max"}]')
    expect(result.ok).toBe(true)
    expect(result.message).toContain("is active")
  })

  it("is ok when the expected profile is the only one listed", async () => {
    const result = await check('[{"id":"via-headroom","type":"api"}]')
    expect(result.ok).toBe(true)
  })

  it("is ok when a top-level activeProfile field names the expected profile", async () => {
    const result = await check(
      '{"activeProfile":"via-headroom","profiles":[{"id":"personal"},{"id":"via-headroom"}]}',
    )
    expect(result.ok).toBe(true)
  })

  it("is ok when a per-profile isActive flag marks the expected profile, even if it is not first", async () => {
    const result = await check(
      '[{"id":"personal","isActive":false},{"id":"via-headroom","isActive":true}]',
    )
    expect(result.ok).toBe(true)
  })

  it("is NOT ok when the profile is listed but another one is first (the silent-bypass case)", async () => {
    const result = await check('[{"id":"personal","type":"claude-max"},{"id":"via-headroom","type":"api"}]')
    expect(result.ok).toBe(false)
    expect(result.message).toContain("exists but is not the active profile")
    expect(result.message).toContain('active: "personal"')
  })

  it("appends the caller's remediation hint for the inactive case, absent by default", async () => {
    const withoutHint = await check('[{"id":"personal"},{"id":"via-headroom"}]')
    expect(withoutHint.message).not.toContain("Re-run")

    const withHint = await checkMeridianProfileActive(
      "http://127.0.0.1:3456",
      "via-headroom",
      fakeFetcher({ ok: true, status: 200, body: '[{"id":"personal"},{"id":"via-headroom"}]' }),
      { inactive: 'Re-run "proxy up".' },
    )
    expect(withHint.message).toContain('Re-run "proxy up".')
  })

  it("is NOT ok when a top-level activeProfile names a different profile", async () => {
    const result = await check('{"activeProfile":"personal","profiles":[{"id":"via-headroom"},{"id":"personal"}]}')
    expect(result.ok).toBe(false)
    expect(result.message).toContain("exists but is not the active profile")
    expect(result.message).toContain('active: "personal"')
  })

  it("is NOT ok when another profile carries the explicit active flag", async () => {
    const result = await check('[{"id":"via-headroom","active":false},{"id":"personal","active":true}]')
    expect(result.ok).toBe(false)
    expect(result.message).toContain("exists but is not the active profile")
  })

  it("is not ok when the expected profile id is absent (possible second-instance split-brain)", async () => {
    const result = await check('[{"id":"personal","type":"claude-max"}]')
    expect(result.ok).toBe(false)
    expect(result.message).toContain("second Meridian instance")
  })

  it("fails closed (never ok:true) when the body is not JSON at all", async () => {
    // Previously fell back to a substring match, which could report ok:true
    // for a profile that was merely *listed*, hiding the silent-bypass case
    // this check exists to catch. An unparseable response is never "active".
    const withProfileNameInBody = await check("profiles: via-headroom (api)")
    expect(withProfileNameInBody.ok).toBe(false)
    expect(withProfileNameInBody.message).toContain("not valid JSON")

    const withoutIt = await check("profiles: personal (claude-max)")
    expect(withoutIt.ok).toBe(false)
    expect(withoutIt.message).toContain("not valid JSON")
  })

  it("appends the caller's remediation hint when meridian is unreachable, absent by default", async () => {
    const throwingFetcher: Fetcher = async () => {
      throw new Error("ECONNREFUSED")
    }
    const withoutHint = await checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", throwingFetcher)
    expect(withoutHint.message).not.toContain("running?")

    const withHint = await checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", throwingFetcher, {
      unreachable: "Is opencode-with-claude running?",
    })
    expect(withHint.message).toContain("Is opencode-with-claude running?")
  })

  it("is not ok when /profiles/list responds with an error status", async () => {
    const result = await checkMeridianProfileActive(
      "http://127.0.0.1:3456",
      "via-headroom",
      fakeFetcher({ ok: false, status: 500, body: "" }),
    )
    expect(result.ok).toBe(false)
    expect(result.message).toContain("500")
  })

  it("is not ok when meridian is unreachable", async () => {
    const throwingFetcher: Fetcher = async () => {
      throw new Error("ECONNREFUSED")
    }
    const result = await checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", throwingFetcher)
    expect(result.ok).toBe(false)
  })
})
