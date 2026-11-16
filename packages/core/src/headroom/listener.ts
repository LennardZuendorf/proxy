import { readFileSync, readdirSync, readlinkSync } from "node:fs"
import { basename, join } from "node:path"

/**
 * Who is actually serving a port (issue #16).
 *
 * `up` used to treat *any* HTTP 200 on the headroom port as proof that the
 * headroom it had just spawned was serving. On a host where something else
 * already owns that port the foreign service answered the poll, `up` exited 0,
 * and both config files were rewritten to point at a different product while
 * headroom sat dead in `headroom.log` with `EADDRINUSE`.
 *
 * A 200 proves a responder exists; it says nothing about *which* process it is.
 * These helpers answer that second question from the listening socket itself,
 * so the caller can prove the responder is the child it spawned.
 *
 * Linux-only by design, and best effort by contract: reading `/proc` needs no
 * privileges for our own processes, and anything we cannot inspect is reported
 * as `unknown` (never as `foreign`) so a platform without `/proc` degrades to
 * the caller's process-liveness check instead of failing a healthy start.
 */

const PROC = "/proc"
/** TCP_LISTEN in `/proc/net/tcp{,6}` state column. */
const TCP_LISTEN = "0A"

/** Inodes of every socket in LISTEN state on `port`, on any local address. */
function listenInodes(port: number): string[] {
  const inodes: string[] = []
  for (const table of ["tcp", "tcp6"]) {
    let raw: string
    try {
      raw = readFileSync(join(PROC, "net", table), "utf8")
    } catch {
      continue
    }
    // Columns: sl local_address rem_address st tx:rx tr:when retrnsmt uid timeout inode.
    for (const line of raw.split("\n").slice(1)) {
      const columns = line.trim().split(/\s+/)
      if (columns.length < 10) continue
      if (columns[3] !== TCP_LISTEN) continue
      const local = columns[1]
      const separator = local.lastIndexOf(":")
      if (separator < 0) continue
      // local_address is "<hex ip>:<hex port>".
      if (Number.parseInt(local.slice(separator + 1), 16) !== port) continue
      inodes.push(columns[9])
    }
  }
  return inodes
}

/** Pids whose fd table holds one of `inodes`. */
function socketHolders(inodes: ReadonlySet<string>): number[] {
  const holders: number[] = []
  let entries: string[]
  try {
    entries = readdirSync(PROC)
  } catch {
    return holders
  }
  for (const entry of entries) {
    if (!/^[0-9]+$/.test(entry)) continue
    const fdDir = join(PROC, entry, "fd")
    let fds: string[]
    try {
      fds = readdirSync(fdDir)
    } catch {
      continue // another user's process, or already gone — not ours to inspect
    }
    for (const fd of fds) {
      let target: string
      try {
        target = readlinkSync(join(fdDir, fd))
      } catch {
        continue
      }
      const socket = /^socket:\[(\d+)\]$/.exec(target)
      if (socket !== null && inodes.has(socket[1])) {
        holders.push(Number.parseInt(entry, 10))
        break
      }
    }
  }
  return holders
}

/**
 * Every pid holding a listening socket on `port`, best effort. `[]` means
 * "we could not see any" — which on a platform without `/proc` is not the same
 * as "nothing is listening", hence `classifyListener`'s `unknown` status.
 */
export function findListenerPids(port: number): number[] {
  const inodes = new Set(listenInodes(port))
  if (inodes.size === 0) return []
  return socketHolders(inodes)
}

/** Parent pid of `pid`, or undefined when it is gone or unreadable. */
export function parentPid(pid: number): number | undefined {
  try {
    const stat = readFileSync(join(PROC, String(pid), "stat"), "utf8")
    // "pid (comm) state ppid ..." — comm may contain spaces and parentheses, so
    // count fields from the last ")" instead of splitting the whole line.
    const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ")
    const ppid = Number.parseInt(fields[1], 10)
    return Number.isNaN(ppid) ? undefined : ppid
  } catch {
    return undefined
  }
}

/**
 * Is `pid` our child, or a process it spawned? Headroom is a Python CLI and may
 * hand its listening socket to a worker, so a socket held by a *descendant* is
 * still ours — demanding the exact pid would turn a healthy start into a false
 * failure, which is the mirror image of the bug this guards against.
 */
export function isDescendantOf(pid: number, ancestorPid: number): boolean {
  let current: number | undefined = pid
  for (let depth = 0; depth < 64 && current !== undefined && current > 1; depth++) {
    if (current === ancestorPid) return true
    current = parentPid(current)
  }
  return pid === ancestorPid
}

export type ListenerAttribution =
  | { status: "ours"; pid: number }
  | { status: "foreign"; pid?: number }
  | { status: "unknown" }

export interface ListenerClassificationOptions {
  /** Injected in tests so they need not depend on the real /proc. */
  findPids?: (port: number) => number[]
  /** Injected in tests to stand in for the ancestry walk. */
  isOurs?: (pid: number, expectedPid: number) => boolean
}

/**
 * Does the listening socket on `port` belong to `expectedPid` (or to a process
 * it spawned)?
 *
 * `foreign` is returned only when a LISTEN socket is visible on the port and
 * none of its holders is `expectedPid`'s process tree — the issue #16 case,
 * where something else answers `/health` and our headroom never bound.
 * `unknown` means we could not inspect the OS at all, and the caller must fall
 * back to the weaker check it already does.
 */
export function classifyListener(
  port: number,
  expectedPid: number,
  options: ListenerClassificationOptions = {},
): ListenerAttribution {
  const findPids = options.findPids ?? findListenerPids
  const isOurs = options.isOurs ?? isDescendantOf
  const holders = findPids(port)
  if (holders.length === 0) return { status: "unknown" }
  const ours = holders.find((pid) => isOurs(pid, expectedPid))
  if (ours !== undefined) return { status: "ours", pid: ours }
  return holders[0] === undefined ? { status: "foreign" } : { status: "foreign", pid: holders[0] }
}

/**
 * Why would anyone need the *name* of a process? Because a failure message that
 * says "pid 2472335" makes the user reach for `ps`, while "pid 2472335
 * (srv-hermes-webui)" is the answer: it is another systemd unit, so the fix is
 * to move the stack, not to hunt a stray process. The label is a courtesy, never
 * an input to a decision — attribution is decided from the socket, never a name.
 */
export interface ProcessDescriptionOptions {
  /** Injected in tests so the cgroup/comm lookups need not hit the real /proc. */
  readFile?: (path: string) => string
}

/** The systemd unit name from cgroup v2 (`.../srv-hermes-webui.service`), if any. */
function systemdUnit(pid: number, read: (path: string) => string): string | undefined {
  let cgroup: string
  try {
    cgroup = read(join(PROC, String(pid), "cgroup"))
  } catch {
    return undefined
  }
  for (const line of cgroup.split("\n")) {
    // `<hierarchy>:<controllers>:<path>`, so the path is everything after the
    // second colon; cgroup v2 leaves the controllers field empty (`0::/path`).
    const fields = line.split(":")
    const path = fields.length >= 3 ? fields.slice(2).join(":").trim() : ""
    const leaf = path.slice(path.lastIndexOf("/") + 1)
    // Only a unit is a useful label. A login session scope
    // (`session-12.scope`) says less than the executable's own name.
    if (leaf.endsWith(".service")) return leaf.slice(0, -".service".length)
  }
  return undefined
}

/** A human label for `pid` — its systemd unit, else its executable name. */
export function describeProcess(pid: number, options: ProcessDescriptionOptions = {}): string | undefined {
  const read = options.readFile ?? ((path: string) => readFileSync(path, "utf8"))
  const unit = systemdUnit(pid, read)
  if (unit !== undefined) return unit
  try {
    const comm = read(join(PROC, String(pid), "comm")).trim()
    return comm === "" ? undefined : comm
  } catch {
    return undefined
  }
}

/**
 * Is `pid` a headroom process? Asked only when no pidfile records one, to tell
 * "headroom is serving but this stack does not know about it" from "the port
 * belongs to somebody else".
 *
 * The match is exact on purpose: this answer *does* gate an `[ok]` in the
 * no-record branch, so a process that merely mentions the word — a config file
 * such as `/etc/headroom.yml`, a client binary like `headroom-client` — must not
 * be mistaken for the server. Erring the other way is cheap: a false negative
 * leaves the failure standing, which is the safe direction here.
 *
 * `comm` is the executable, but a pip console script is `python3
 * /usr/local/bin/headroom`, so every argv basename has to be considered too.
 */
export function isHeadroomProcess(pid: number, options: ProcessDescriptionOptions = {}): boolean {
  const read = options.readFile ?? ((path: string) => readFileSync(path, "utf8"))
  try {
    if (isHeadroomExecutable(read(join(PROC, String(pid), "comm")).trim())) return true
  } catch {
    // Fall through to the command line.
  }
  try {
    const argv: string[] = read(join(PROC, String(pid), "cmdline")).split("\0").filter((arg: string) => arg !== "")
    return argv.some((arg: string) => isHeadroomExecutable(basename(arg)))
  } catch {
    return false
  }
}

/**
 * The executable name of a headroom, never a path that only starts like one.
 * `comm` is the executable basename (truncated to 15 bytes by the kernel), and
 * pip installs its console script as plain `headroom`, so whole-name equality is
 * the whole test.
 */
function isHeadroomExecutable(name: string): boolean {
  return name === "headroom"
}

export type PortOccupant =
  | { status: "headroom"; pid: number }
  | { status: "foreign"; pid?: number }
  | { status: "unknown" }

export interface OccupantIdentificationOptions {
  /** Injected in tests so they need not depend on the real /proc. */
  findPids?: (port: number) => number[]
  /** Injected in tests to stand in for the name check. */
  isHeadroom?: (pid: number) => boolean
}

/**
 * Who holds `port`, when there is no recorded pid to compare against? This is
 * the same socket inspection as `classifyListener`, with the identity question
 * inverted: instead of "is it *this* pid?", it is "is it *a* headroom?".
 *
 * `unknown` keeps its meaning — we could not inspect the OS — so the caller can
 * distinguish "somebody else holds it" from "we cannot tell".
 */
export function identifyPortOccupant(
  port: number,
  options: OccupantIdentificationOptions = {},
): PortOccupant {
  const findPids = options.findPids ?? findListenerPids
  const isHeadroom = options.isHeadroom ?? isHeadroomProcess
  const holders = findPids(port)
  if (holders.length === 0) return { status: "unknown" }
  const headroom = holders.find((pid) => isHeadroom(pid))
  if (headroom !== undefined) return { status: "headroom", pid: headroom }
  return holders[0] === undefined ? { status: "foreign" } : { status: "foreign", pid: holders[0] }
}
