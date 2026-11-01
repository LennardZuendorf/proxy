import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { createHash } from "node:crypto"
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { createServer, type Server } from "node:http"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runUp } from "../../src/commands/up.js"

/**
 * Regression tests for issue #16: `up` accepted *any* HTTP 200 on the headroom
 * port, so a foreign service holding that port made `up` exit 0, claim headroom
 * was serving, and rewrite both config files at a service proxy never started.
 *
 * The stand-in below plays that foreign service: a real HTTP server on a real
 * port answering `/health` with 200, exactly like `srv-hermes-webui` did on
 * 8787. Nothing here is mocked — the fetcher is `fetch`, the child is a real
 * process, and the assertion is the file bytes the user would be left with.
 */

const sha256 = (bytes: Buffer): string => createHash("sha256").update(bytes).digest("hex")

describe("runUp against a port owned by something else", () => {
  let cwd: string
  let stateDir: string
  let meridianProfilesPath: string
  let binDir: string
  let originalPath: string | undefined
  let foreign: Server | undefined
  let foreignPort: number
  let profilesBytes: Buffer
  let opencodeBytes: Buffer

  const noDelay = async (): Promise<void> => {}
  // Meridian isn't the subject: keep activation off the network.
  const meridianDown = async () => {
    throw new Error("ECONNREFUSED")
  }

  const readPidfile = async (): Promise<string | undefined> => {
    try {
      return await readFile(join(stateDir, "headroom.pid"), "utf8")
    } catch {
      return undefined
    }
  }

  const headroomLog = (): Promise<string> => readFile(join(stateDir, "headroom.log"), "utf8").catch(() => "")

  /** Poll until `predicate` holds — the child writes its log asynchronously. */
  const waitFor = async (predicate: () => Promise<boolean>, label: string): Promise<void> => {
    for (let attempt = 0; attempt < 200; attempt++) {
      if (await predicate()) return
      await new Promise((resolve) => setTimeout(resolve, 10))
    }
    throw new Error(`timed out waiting for ${label}`)
  }

  /**
   * A foreign service serving `/health` on its own real port. `beforeAnswer`
   * lets a test hold the 200 back until the spawned headroom has had its say,
   * so the scenario is "our child already died of EADDRINUSE while something
   * else answers" rather than a race the test could win by luck.
   */
  const startForeignService = async (beforeAnswer?: () => Promise<void>): Promise<number> => {
    const server = createServer(async (_request, response) => {
      if (beforeAnswer !== undefined) await beforeAnswer()
      response.writeHead(200, { "content-type": "application/json" })
      response.end(JSON.stringify({ status: "ok" }))
    })
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve))
    foreign = server
    return (server.address() as AddressInfo).port
  }

  beforeEach(async () => {
    cwd = await mkdtemp(join(tmpdir(), "proxy-collide-cwd-"))
    stateDir = await mkdtemp(join(tmpdir(), "proxy-collide-state-"))
    meridianProfilesPath = join(await mkdtemp(join(tmpdir(), "proxy-collide-meridian-")), "profiles.json")
    binDir = await mkdtemp(join(tmpdir(), "proxy-collide-bin-"))
    foreign = undefined

    // The user's configs as they were before `up`: a real profile list and a
    // hand-edited opencode.json (comments and formatting included), so "left
    // untouched" means byte-identical, not "equal after a re-serialise".
    profilesBytes = Buffer.from(`${JSON.stringify([{ id: "personal", type: "claude-max" }], null, 2)}\n`, "utf8")
    await writeFile(meridianProfilesPath, profilesBytes)
    opencodeBytes = Buffer.from(`{\n  // my own comments, keep them\n  "theme": "dark"\n}\n`, "utf8")
    await writeFile(join(cwd, "opencode.json"), opencodeBytes)

    originalPath = process.env.PATH
    process.env.PATH = `${binDir}:${originalPath}`
  })

  afterEach(async () => {
    process.env.PATH = originalPath
    if (foreign !== undefined) {
      const server = foreign
      await new Promise<void>((resolve) => server.close(() => resolve()))
    }
    // Kill whatever the test spawned, if anything: startHeadroom spawns
    // detached, so the child leads its own process group.
    const pid = await readPidfile()
    if (pid !== undefined) {
      const childPid = Number.parseInt(pid, 10)
      try {
        process.kill(-childPid, "SIGKILL")
      } catch {
        try {
          process.kill(childPid, "SIGKILL")
        } catch {
          // already gone
        }
      }
    }
    await rm(cwd, { recursive: true, force: true })
    await rm(stateDir, { recursive: true, force: true })
    await rm(binDir, { recursive: true, force: true })
  })

  const installFakeHeadroom = async (body: string): Promise<void> => {
    const path = join(binDir, "headroom")
    await writeFile(path, body, "utf8")
    await chmod(path, 0o755)
  }

  it("fails and leaves both config files byte-identical when a foreign process answers /health on the port", async () => {
    foreignPort = await startForeignService()
    // Our child stays alive but never binds: the port is somebody else's. This
    // is the honest worst case — a live pid, so liveness alone proves nothing.
    await installFakeHeadroom("#!/bin/sh\nsleep 60\n")

    const lines: string[] = []
    let thrown: Error | undefined
    try {
      await runUp({
        cwd,
        meridianProfilesPath,
        stateDir,
        ports: { headroom: foreignPort, meridian: 3456 },
        log: (line) => lines.push(line),
        activateFn: meridianDown,
        delayFn: noDelay,
      })
    } catch (error) {
      thrown = error as Error
    }

    expect(thrown).toBeDefined()
    // Actionable: it names the port, the pid that owns it, and the way out.
    expect(thrown!.message).toContain(`port ${foreignPort}`)
    expect(thrown!.message).toMatch(/owned by pid \d+/)
    expect(thrown!.message).toContain("PROXY_HEADROOM_PORT")

    // Nothing was claimed and nothing was written.
    expect(lines.some((line) => line.includes("headroom proxy started"))).toBe(false)
    expect(lines.some((line) => line.includes("meridian profile"))).toBe(false)
    expect(sha256(await readFile(meridianProfilesPath))).toBe(sha256(profilesBytes))
    expect(sha256(await readFile(join(cwd, "opencode.json")))).toBe(sha256(opencodeBytes))
    // ...and no pidfile is left behind to block the next `up`.
    expect(await readPidfile()).toBeUndefined()
  })

  it("fails, with EADDRINUSE in headroom.log, when the spawned headroom dies on the taken port", async () => {
    // The issue's exact reproduction: headroom tries to bind, loses to the
    // foreign service, and exits. The 200 is held back until the child has
    // actually died, so this is the "dead headroom + someone else's 200" case
    // and not a race the test happens to win.
    foreignPort = await startForeignService(async () => {
      await waitFor(async () => (await headroomLog()).includes("EADDRINUSE"), "headroom.log to show EADDRINUSE")
    })
    await installFakeHeadroom(
      "#!/usr/bin/env node\n" +
        'const http = require("node:http")\n' +
        "const server = http.createServer((request, response) => {\n" +
        '  response.writeHead(200, { "content-type": "application/json" })\n' +
        '  response.end(\'{"status":"ok"}\')\n' +
        "})\n" +
        'server.on("error", (error) => {\n' +
        "  console.error(`Error: listen ${error.code}: address already in use 127.0.0.1:${process.env.HEADROOM_PORT}`)\n" +
        "  process.exit(1)\n" +
        "})\n" +
        'server.listen(Number(process.env.HEADROOM_PORT), "127.0.0.1")\n',
    )

    let thrown: Error | undefined
    try {
      await runUp({
        cwd,
        meridianProfilesPath,
        stateDir,
        ports: { headroom: foreignPort, meridian: 3456 },
        log: () => {},
        activateFn: meridianDown,
        delayFn: noDelay,
      })
    } catch (error) {
      thrown = error as Error
    }

    expect(thrown).toBeDefined()
    // Either honest reason: the port belongs to someone else, or the child died
    // mid-poll. Both are failures; neither claims headroom is serving.
    expect(thrown!.message).toMatch(/owned by pid \d+|exited during the readiness poll|exited before answering/)
    expect(await headroomLog()).toContain("EADDRINUSE")
    expect(sha256(await readFile(meridianProfilesPath))).toBe(sha256(profilesBytes))
    expect(sha256(await readFile(join(cwd, "opencode.json")))).toBe(sha256(opencodeBytes))
  })
})
