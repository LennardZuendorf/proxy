# OpenCode Token-Saving Stack Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a Node/TypeScript CLI (`up`/`down`/`doctor`/`savings`) that wires OpenCode to Headroom (context compression) and Meridian (Claude Max auth) without forking either, so every OpenCode provider — Claude, OpenAI, and any OpenAI-compatible endpoint — is compressed through one Headroom instance.

**Architecture:** Three npm workspace packages. `core` has zero OpenCode-specific code: it manages the Headroom subprocess, writes Meridian's profile config, runs health/version doctor checks, and reads Headroom's own savings ledger. `hook-opencode` translates `core`'s connection info into `opencode.json` and knows OpenCode-specific facts (the required `opencode-with-claude` plugin, its minimum safe version). `cli` is the thin command dispatcher a user runs. Headroom (Python) is always a subprocess `core` spawns and tracks by pidfile; Meridian's process lifecycle is deliberately **not** managed by this tool for the OpenCode hook (`opencode-with-claude` already owns it) — `core` only ever writes Meridian's config file.

**Tech Stack:** TypeScript (Node >=20, ESM), npm workspaces, vitest for testing. No CLI-argument-parsing library (four commands, a plain `argv` switch is sufficient — YAGNI). No new compression code, no forked dependencies: `headroom` and `meridian`/`opencode-with-claude` are consumed as external CLI/config surfaces exactly as documented in the spec.

**Spec:** `docs/superpowers/specs/2026-08-29-opencode-token-saving-stack-design.md`

## Global Constraints

- Do not fork, patch, or vendor Headroom or Meridian source. All interaction is via `headroom`'s CLI/HTTP surface and Meridian's `profiles.json` file — both external processes.
- `core` package must not import or reference anything OpenCode-specific (no `opencode.json` parsing, no `opencode-with-claude` awareness). That logic lives only in `hook-opencode`.
- `core` must never spawn or manage a Meridian process for the OpenCode hook (spec §4.1) — only write its profile config.
- Headroom is started with `HEADROOM_BEACON=off` (spec §7.5 — opt-out telemetry must be explicitly turned off, not silently inherited).
- Package scope `@token-stack/*` and root package name `opencode-token-stack` are **provisional** (spec §9 — project name still undecided). Renaming later is a find-and-replace across `package.json` "name"/"dependencies" fields and import specifiers, not a redesign.
- All async file/process I/O uses `node:fs/promises` and `node:child_process`; no third-party fs/process libraries.
- Every unit test must run with no network access and no real `headroom`/`meridian`/`opencode-with-claude` installation present (dependency-inject collaborators: `spawnFn`, `fetchFn`, `exec`). Only the final manual-verification task (Task 13) exercises the real binaries.

---

## Task 1: Monorepo scaffold + core foundational types

**Files:**
- Create: `package.json` (root)
- Create: `tsconfig.base.json`
- Create: `vitest.config.ts`
- Create: `.gitignore`
- Create: `packages/core/package.json`
- Create: `packages/core/tsconfig.json`
- Create: `packages/core/src/types.ts`
- Create: `packages/core/src/state/paths.ts`
- Test: `packages/core/test/types.test.ts`
- Test: `packages/core/test/state/paths.test.ts`

**Interfaces:**
- Produces: `ProviderRoute { baseUrl: string; headers?: Record<string,string> }`, `ConnectionInfo { claude: {baseUrl:string}; openai: ProviderRoute; headroomBaseUrl: string }`, `StackPorts { headroom: number; meridian: number }`, `DEFAULT_PORTS: StackPorts`, `compatRoute(headroomBaseUrl: string, upstreamBaseUrl: string): ProviderRoute`, `buildConnectionInfo(ports: StackPorts): ConnectionInfo`, `DoctorCheckResult { name: string; ok: boolean; message: string }`, `resolveStateDir(env?: NodeJS.ProcessEnv): string`.

- [ ] **Step 1: Create the root workspace files**

`package.json`:
```json
{
  "name": "opencode-token-stack",
  "private": true,
  "type": "module",
  "workspaces": ["packages/*"],
  "engines": { "node": ">=20" },
  "scripts": {
    "build": "npm run build --workspaces --if-present",
    "test": "vitest run"
  },
  "devDependencies": {
    "typescript": "^5.6.0",
    "vitest": "^2.1.0",
    "@types/node": "^22.0.0"
  }
}
```

`tsconfig.base.json`:
```json
{
  "compilerOptions": {
    "target": "ES2022",
    "module": "NodeNext",
    "moduleResolution": "NodeNext",
    "strict": true,
    "declaration": true,
    "esModuleInterop": true,
    "skipLibCheck": true
  }
}
```

`vitest.config.ts`:
```typescript
import { defineConfig } from "vitest/config"

export default defineConfig({
  test: {
    include: ["packages/*/test/**/*.test.ts"],
  },
})
```

`.gitignore`:
```
node_modules/
dist/
*.tsbuildinfo
```

- [ ] **Step 2: Create the core package skeleton**

`packages/core/package.json`:
```json
{
  "name": "@token-stack/core",
  "version": "0.1.0",
  "type": "module",
  "main": "dist/index.js",
  "types": "dist/index.d.ts",
  "scripts": { "build": "tsc -p tsconfig.json" }
}
```

`packages/core/tsconfig.json`:
```json
{
  "extends": "../../tsconfig.base.json",
  "compilerOptions": { "outDir": "dist", "rootDir": "src" },
  "include": ["src"]
}
```

- [ ] **Step 3: Write the failing tests**

`packages/core/test/types.test.ts`:
```typescript
import { describe, expect, it } from "vitest"
import { buildConnectionInfo, compatRoute, DEFAULT_PORTS } from "../src/types.js"

describe("compatRoute", () => {
  it("routes through headroom with the upstream tagged in a header", () => {
    const route = compatRoute("http://127.0.0.1:8787", "https://openrouter.ai/api")
    expect(route).toEqual({
      baseUrl: "http://127.0.0.1:8787/v1",
      headers: { "x-headroom-base-url": "https://openrouter.ai/api" },
    })
  })
})

describe("buildConnectionInfo", () => {
  it("derives claude/openai/headroom URLs from the configured ports", () => {
    const info = buildConnectionInfo(DEFAULT_PORTS)
    expect(info.claude.baseUrl).toBe("http://127.0.0.1:3456")
    expect(info.openai.baseUrl).toBe("http://127.0.0.1:8787/v1")
    expect(info.headroomBaseUrl).toBe("http://127.0.0.1:8787")
  })
})
```

`packages/core/test/state/paths.test.ts`:
```typescript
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
```

- [ ] **Step 4: Run tests to verify they fail**

Run: `npm install && npx vitest run packages/core/test/types.test.ts packages/core/test/state/paths.test.ts`
Expected: FAIL — `../src/types.js` and `../../src/state/paths.js` do not exist.

- [ ] **Step 5: Implement the source files**

`packages/core/src/types.ts`:
```typescript
export interface ProviderRoute {
  baseUrl: string
  headers?: Record<string, string>
}

export interface ConnectionInfo {
  claude: { baseUrl: string }
  openai: ProviderRoute
  headroomBaseUrl: string
}

export interface StackPorts {
  headroom: number
  meridian: number
}

export const DEFAULT_PORTS: StackPorts = { headroom: 8787, meridian: 3456 }

export interface DoctorCheckResult {
  name: string
  ok: boolean
  message: string
}

export function compatRoute(headroomBaseUrl: string, upstreamBaseUrl: string): ProviderRoute {
  return {
    baseUrl: `${headroomBaseUrl}/v1`,
    headers: { "x-headroom-base-url": upstreamBaseUrl },
  }
}

export function buildConnectionInfo(ports: StackPorts): ConnectionInfo {
  const headroomBaseUrl = `http://127.0.0.1:${ports.headroom}`
  return {
    claude: { baseUrl: `http://127.0.0.1:${ports.meridian}` },
    openai: { baseUrl: `${headroomBaseUrl}/v1` },
    headroomBaseUrl,
  }
}
```

`packages/core/src/state/paths.ts`:
```typescript
import { homedir } from "node:os"
import { join } from "node:path"

export function resolveStateDir(env: NodeJS.ProcessEnv = process.env): string {
  const xdgState = env.XDG_STATE_HOME
  const base = xdgState && xdgState.trim() !== "" ? xdgState : join(homedir(), ".local", "state")
  return join(base, "opencode-token-stack")
}
```

- [ ] **Step 6: Run tests to verify they pass**

Run: `npx vitest run packages/core/test/types.test.ts packages/core/test/state/paths.test.ts`
Expected: PASS (4 tests)

- [ ] **Step 7: Commit**

```bash
git add package.json tsconfig.base.json vitest.config.ts .gitignore packages/core
git commit -m "feat(core): scaffold workspace, add ConnectionInfo types and state dir resolution"
```

---

## Task 2: Headroom subprocess environment builder

**Files:**
- Create: `packages/core/src/headroom/env.ts`
- Test: `packages/core/test/headroom/env.test.ts`

**Interfaces:**
- Consumes: `StackPorts` (Task 1).
- Produces: `HeadroomEnvOptions { ports: StackPorts; baseEnv?: NodeJS.ProcessEnv; anthropicTargetApiUrl?: string }`, `buildHeadroomEnv(options: HeadroomEnvOptions): NodeJS.ProcessEnv`.

- [ ] **Step 1: Write the failing test**

`packages/core/test/headroom/env.test.ts`:
```typescript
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
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run packages/core/test/headroom/env.test.ts`
Expected: FAIL — `../../src/headroom/env.js` does not exist.

- [ ] **Step 3: Implement**

`packages/core/src/headroom/env.ts`:
```typescript
import type { StackPorts } from "../types.js"

export interface HeadroomEnvOptions {
  ports: StackPorts
  baseEnv?: NodeJS.ProcessEnv
  anthropicTargetApiUrl?: string
}

export function buildHeadroomEnv(options: HeadroomEnvOptions): NodeJS.ProcessEnv {
  const { ports, baseEnv = process.env, anthropicTargetApiUrl } = options
  const env: NodeJS.ProcessEnv = {
    ...baseEnv,
    HEADROOM_PORT: String(ports.headroom),
    HEADROOM_HOST: "127.0.0.1",
    HEADROOM_BEACON: "off",
  }
  if (anthropicTargetApiUrl) {
    env.ANTHROPIC_TARGET_API_URL = anthropicTargetApiUrl
  }
  return env
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run packages/core/test/headroom/env.test.ts`
Expected: PASS (3 tests)

- [ ] **Step 5: Commit**

```bash
git add packages/core/src/headroom/env.ts packages/core/test/headroom/env.test.ts
git commit -m "feat(core): build headroom subprocess env with beacon disabled by default"
```

---

## Task 3: Headroom process lifecycle (start/stop/pidfile)

**Files:**
- Create: `packages/core/src/headroom/process.ts`
- Test: `packages/core/test/headroom/process.test.ts`

**Interfaces:**
- Consumes: nothing new (uses plain `string`/`NodeJS.ProcessEnv`).
- Produces: `SpawnedProcessHandle { pid?: number; unref(): void }`, `ProcessSpawner`, `HeadroomProcessOptions { stateDir: string; env: NodeJS.ProcessEnv; spawnFn?: ProcessSpawner }`, `startHeadroom(options: HeadroomProcessOptions): Promise<{ pid: number }>`, `readPid(stateDir: string): Promise<number | undefined>`, `isProcessAlive(pid: number): boolean`, `stopHeadroom(stateDir: string): Promise<{ stopped: boolean; pid?: number }>`.

- [ ] **Step 1: Write the failing test**

`packages/core/test/headroom/process.test.ts`:
```typescript
import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  isProcessAlive,
  readPid,
  startHeadroom,
  stopHeadroom,
  type SpawnedProcessHandle,
} from "../../src/headroom/process.js"

describe("headroom process lifecycle", () => {
  let stateDir: string

  beforeEach(async () => {
    stateDir = await mkdtemp(join(tmpdir(), "token-stack-"))
  })

  afterEach(async () => {
    await rm(stateDir, { recursive: true, force: true })
  })

  it("writes a pidfile from the spawned process's pid", async () => {
    const fakeHandle: SpawnedProcessHandle = { pid: 4242, unref: () => {} }
    const spawnFn = () => fakeHandle

    const result = await startHeadroom({ stateDir, env: {}, spawnFn })

    expect(result.pid).toBe(4242)
    expect(await readPid(stateDir)).toBe(4242)
  })

  it("refuses to start a second time while the recorded pid is alive", async () => {
    const spawnFn = () => ({ pid: process.pid, unref: () => {} })
    await startHeadroom({ stateDir, env: {}, spawnFn })

    await expect(startHeadroom({ stateDir, env: {}, spawnFn })).rejects.toThrow(/already running/)
  })

  it("readPid returns undefined when no pidfile exists", async () => {
    expect(await readPid(stateDir)).toBeUndefined()
  })

  it("isProcessAlive is true for the current process and false for an invalid pid", () => {
    expect(isProcessAlive(process.pid)).toBe(true)
    expect(isProcessAlive(999_999_999)).toBe(false)
  })

  it("stopHeadroom removes the pidfile and reports the pid it stopped", async () => {
    const spawnFn = () => ({ pid: process.pid, unref: () => {} })
    await startHeadroom({ stateDir, env: {}, spawnFn })

    // Replace SIGTERM delivery with a no-op so the test doesn't kill the test runner:
    const originalKill = process.kill.bind(process)
    process.kill = ((pid: number, signal?: string | number) => {
      if (pid === process.pid && signal === "SIGTERM") return true
      return originalKill(pid, signal)
    }) as typeof process.kill

    try {
      const result = await stopHeadroom(stateDir)
      expect(result).toEqual({ stopped: true, pid: process.pid })
      expect(await readPid(stateDir)).toBeUndefined()
    } finally {
      process.kill = originalKill
    }
  })

  it("stopHeadroom reports nothing to stop when no pidfile exists", async () => {
    expect(await stopHeadroom(stateDir)).toEqual({ stopped: false })
  })
})
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run packages/core/test/headroom/process.test.ts`
Expected: FAIL — `../../src/headroom/process.js` does not exist.

- [ ] **Step 3: Implement**

`packages/core/src/headroom/process.ts`:
```typescript
import { spawn } from "node:child_process"
import { mkdir, readFile, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"

export interface SpawnedProcessHandle {
  pid?: number
  unref(): void
}

export type ProcessSpawner = (
  command: string,
  args: string[],
  options: { env: NodeJS.ProcessEnv; detached: boolean; stdio: "ignore" },
) => SpawnedProcessHandle

export interface HeadroomProcessOptions {
  stateDir: string
  env: NodeJS.ProcessEnv
  spawnFn?: ProcessSpawner
}

function pidFilePath(stateDir: string): string {
  return join(stateDir, "headroom.pid")
}

export async function readPid(stateDir: string): Promise<number | undefined> {
  try {
    const raw = await readFile(pidFilePath(stateDir), "utf8")
    const pid = Number.parseInt(raw.trim(), 10)
    return Number.isNaN(pid) ? undefined : pid
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined
    throw error
  }
}

export function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch {
    return false
  }
}

export async function startHeadroom(options: HeadroomProcessOptions): Promise<{ pid: number }> {
  const { stateDir, env, spawnFn = spawn as unknown as ProcessSpawner } = options
  await mkdir(stateDir, { recursive: true })

  const existing = await readPid(stateDir)
  if (existing !== undefined && isProcessAlive(existing)) {
    throw new Error(`headroom already running (pid ${existing})`)
  }

  const child = spawnFn("headroom", ["proxy"], { env, detached: true, stdio: "ignore" })
  if (child.pid === undefined) {
    throw new Error("failed to spawn headroom: no pid assigned")
  }
  child.unref()
  await writeFile(pidFilePath(stateDir), String(child.pid), "utf8")
  return { pid: child.pid }
}

export async function stopHeadroom(stateDir: string): Promise<{ stopped: boolean; pid?: number }> {
  const pid = await readPid(stateDir)
  if (pid === undefined) return { stopped: false }
  if (isProcessAlive(pid)) {
    process.kill(pid, "SIGTERM")
  }
  await rm(pidFilePath(stateDir), { force: true })
  return { stopped: true, pid }
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run packages/core/test/headroom/process.test.ts`
Expected: PASS (6 tests)

- [ ] **Step 5: Commit**

```bash
git add packages/core/src/headroom/process.ts packages/core/test/headroom/process.test.ts
git commit -m "feat(core): manage the headroom subprocess via an injectable spawner and pidfile"
```

---

## Task 4: Headroom savings report reader

Headroom already tracks compression savings durably (`headroom savings --json`, backed by `headroom/savings_ledger.py`, verified against the installed source at `/home/user/headroomlabs-ai/headroom/headroom/savings_ledger.py`). This task wraps that CLI output — no ledger of our own.

**Files:**
- Create: `packages/core/src/headroom/savings.ts`
- Test: `packages/core/test/headroom/savings.test.ts`

**Interfaces:**
- Consumes: nothing new.
- Produces: `SavingsWindow { tokens_saved: number; tokens_before: number; cost_usd: number; calls: number; savings_percent: number }`, `SavingsReport { schema_version: number; path: string; top_model: string; lifetime: SavingsWindow; windows: { today: SavingsWindow; last_7_days: SavingsWindow; last_30_days: SavingsWindow }; by_model: Array<SavingsWindow & { model: string }>; by_client: Array<SavingsWindow & { client: string }> }`, `Exec = (command: string, args: string[]) => Promise<{ stdout: string }>`, `readSavingsReport(exec?: Exec): Promise<SavingsReport>`.

- [ ] **Step 1: Write the failing test**

`packages/core/test/headroom/savings.test.ts`:
```typescript
import { describe, expect, it } from "vitest"
import { readSavingsReport, type Exec } from "../../src/headroom/savings.js"

const FIXTURE_REPORT = {
  schema_version: 1,
  path: "/home/user/.headroom/savings_events.jsonl",
  top_model: "claude-sonnet-4-5",
  lifetime: { tokens_saved: 1200, tokens_before: 4000, cost_usd: 0.0132, calls: 8, savings_percent: 30.0 },
  windows: {
    today: { tokens_saved: 100, tokens_before: 400, cost_usd: 0.001, calls: 1, savings_percent: 25.0 },
    last_7_days: { tokens_saved: 600, tokens_before: 2000, cost_usd: 0.006, calls: 4, savings_percent: 30.0 },
    last_30_days: { tokens_saved: 1200, tokens_before: 4000, cost_usd: 0.0132, calls: 8, savings_percent: 30.0 },
  },
  by_model: [{ model: "claude-sonnet-4-5", tokens_saved: 1200, tokens_before: 4000, cost_usd: 0.0132, calls: 8, savings_percent: 30.0 }],
  by_client: [{ client: "opencode", tokens_saved: 1200, tokens_before: 4000, cost_usd: 0.0132, calls: 8, savings_percent: 30.0 }],
}

describe("readSavingsReport", () => {
  it("runs `headroom savings --json` and parses the result", async () => {
    const calls: Array<{ command: string; args: string[] }> = []
    const exec: Exec = async (command, args) => {
      calls.push({ command, args })
      return { stdout: JSON.stringify(FIXTURE_REPORT) }
    }

    const report = await readSavingsReport(exec)

    expect(calls).toEqual([{ command: "headroom", args: ["savings", "--json"] }])
    expect(report.lifetime.tokens_saved).toBe(1200)
    expect(report.windows.last_7_days.savings_percent).toBe(30.0)
    expect(report.by_client[0].client).toBe("opencode")
  })
})
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run packages/core/test/headroom/savings.test.ts`
Expected: FAIL — `../../src/headroom/savings.js` does not exist.

- [ ] **Step 3: Implement**

`packages/core/src/headroom/savings.ts`:
```typescript
import { execFile } from "node:child_process"
import { promisify } from "node:util"

const execFileAsync = promisify(execFile)

export interface SavingsWindow {
  tokens_saved: number
  tokens_before: number
  cost_usd: number
  calls: number
  savings_percent: number
}

export interface SavingsReport {
  schema_version: number
  path: string
  top_model: string
  lifetime: SavingsWindow
  windows: {
    today: SavingsWindow
    last_7_days: SavingsWindow
    last_30_days: SavingsWindow
  }
  by_model: Array<SavingsWindow & { model: string }>
  by_client: Array<SavingsWindow & { client: string }>
}

export type Exec = (command: string, args: string[]) => Promise<{ stdout: string }>

const defaultExec: Exec = (command, args) => execFileAsync(command, args)

export async function readSavingsReport(exec: Exec = defaultExec): Promise<SavingsReport> {
  const { stdout } = await exec("headroom", ["savings", "--json"])
  return JSON.parse(stdout) as SavingsReport
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run packages/core/test/headroom/savings.test.ts`
Expected: PASS (1 test)

- [ ] **Step 5: Commit**

```bash
git add packages/core/src/headroom/savings.ts packages/core/test/headroom/savings.test.ts
git commit -m "feat(core): read headroom's own savings ledger instead of tracking our own"
```

---

## Task 5: Meridian profile writer

Writes the `api`-type profile (`baseUrl`, no `apiKey`) that routes Meridian's Claude Max SDK subprocess through Headroom, per spec §3.1, non-destructively — matching Meridian's own "never overwrite opencode.json; merge non-destructively" precedent (their changelog #519/#538), applied here to `profiles.json`.

**Files:**
- Create: `packages/core/src/meridian/profile.ts`
- Test: `packages/core/test/meridian/profile.test.ts`

**Interfaces:**
- Consumes: nothing new.
- Produces: `MeridianProfile { id: string; type?: "claude-max" | "api" | "oauth-token"; claudeConfigDir?: string; apiKey?: string; baseUrl?: string; oauthToken?: string }`, `VIA_HEADROOM_PROFILE_ID: string`, `buildViaHeadroomProfile(headroomBaseUrl: string): MeridianProfile`, `readProfiles(path: string): Promise<MeridianProfile[]>`, `mergeProfile(profiles: MeridianProfile[], profile: MeridianProfile): MeridianProfile[]`, `writeViaHeadroomProfile(path: string, headroomBaseUrl: string): Promise<void>`.

- [ ] **Step 1: Write the failing test**

`packages/core/test/meridian/profile.test.ts`:
```typescript
import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  buildViaHeadroomProfile,
  mergeProfile,
  VIA_HEADROOM_PROFILE_ID,
  writeViaHeadroomProfile,
} from "../../src/meridian/profile.js"

describe("buildViaHeadroomProfile", () => {
  it("is an api-type profile with a baseUrl and no apiKey", () => {
    const profile = buildViaHeadroomProfile("http://127.0.0.1:8787")
    expect(profile).toEqual({ id: VIA_HEADROOM_PROFILE_ID, type: "api", baseUrl: "http://127.0.0.1:8787" })
  })
})

describe("mergeProfile", () => {
  it("appends a new profile", () => {
    const result = mergeProfile([{ id: "personal", type: "claude-max" }], { id: "via-headroom", type: "api" })
    expect(result).toEqual([{ id: "personal", type: "claude-max" }, { id: "via-headroom", type: "api" }])
  })

  it("replaces an existing profile with the same id in place", () => {
    const result = mergeProfile(
      [{ id: "via-headroom", type: "api", baseUrl: "http://old" }],
      { id: "via-headroom", type: "api", baseUrl: "http://new" },
    )
    expect(result).toEqual([{ id: "via-headroom", type: "api", baseUrl: "http://new" }])
  })
})

describe("writeViaHeadroomProfile", () => {
  let dir: string
  let path: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "token-stack-meridian-"))
    path = join(dir, "profiles.json")
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("creates profiles.json when it doesn't exist", async () => {
    await writeViaHeadroomProfile(path, "http://127.0.0.1:8787")
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written).toEqual([{ id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787" }])
  })

  it("preserves unrelated existing profiles", async () => {
    await writeFile(path, JSON.stringify([{ id: "personal", type: "claude-max" }]), "utf8")
    await writeViaHeadroomProfile(path, "http://127.0.0.1:8787")
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written).toEqual([
      { id: "personal", type: "claude-max" },
      { id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787" },
    ])
  })
})
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run packages/core/test/meridian/profile.test.ts`
Expected: FAIL — `../../src/meridian/profile.js` does not exist.

- [ ] **Step 3: Implement**

`packages/core/src/meridian/profile.ts`:
```typescript
import { mkdir, readFile, writeFile } from "node:fs/promises"
import { dirname } from "node:path"

export interface MeridianProfile {
  id: string
  type?: "claude-max" | "api" | "oauth-token"
  claudeConfigDir?: string
  apiKey?: string
  baseUrl?: string
  oauthToken?: string
}

export const VIA_HEADROOM_PROFILE_ID = "via-headroom"

export function buildViaHeadroomProfile(headroomBaseUrl: string): MeridianProfile {
  return { id: VIA_HEADROOM_PROFILE_ID, type: "api", baseUrl: headroomBaseUrl }
}

export async function readProfiles(path: string): Promise<MeridianProfile[]> {
  try {
    const raw = await readFile(path, "utf8")
    const parsed = JSON.parse(raw)
    return Array.isArray(parsed) ? parsed : []
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return []
    throw error
  }
}

export function mergeProfile(profiles: MeridianProfile[], profile: MeridianProfile): MeridianProfile[] {
  const index = profiles.findIndex((p) => p.id === profile.id)
  if (index === -1) return [...profiles, profile]
  const next = [...profiles]
  next[index] = profile
  return next
}

export async function writeViaHeadroomProfile(path: string, headroomBaseUrl: string): Promise<void> {
  const existing = await readProfiles(path)
  const merged = mergeProfile(existing, buildViaHeadroomProfile(headroomBaseUrl))
  await mkdir(dirname(path), { recursive: true })
  await writeFile(path, `${JSON.stringify(merged, null, 2)}\n`, "utf8")
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run packages/core/test/meridian/profile.test.ts`
Expected: PASS (5 tests)

- [ ] **Step 5: Commit**

```bash
git add packages/core/src/meridian/profile.ts packages/core/test/meridian/profile.test.ts
git commit -m "feat(core): write meridian's via-headroom api profile non-destructively"
```

---

## Task 6: Doctor health checks + core package barrel export

Implements the two harness-agnostic checks from spec §5/§4.1: is Headroom actually up, and is our profile the one Meridian is actually serving (catching the "second Meridian instance" split-brain risk).

**Files:**
- Create: `packages/core/src/doctor/checks.ts`
- Create: `packages/core/src/index.ts`
- Test: `packages/core/test/doctor/checks.test.ts`
- Test: `packages/core/test/index.test.ts`

**Interfaces:**
- Consumes: `DoctorCheckResult` (Task 1).
- Produces: `Fetcher = (url: string) => Promise<{ ok: boolean; status: number; text(): Promise<string> }>`, `checkHeadroomHealth(headroomBaseUrl: string, fetchFn?: Fetcher): Promise<DoctorCheckResult>`, `checkMeridianProfileActive(meridianBaseUrl: string, expectedProfileId: string, fetchFn?: Fetcher): Promise<DoctorCheckResult>`. `packages/core/src/index.ts` re-exports everything from `types.ts`, `state/paths.ts`, `headroom/env.ts`, `headroom/process.ts`, `headroom/savings.ts`, `meridian/profile.ts`, `doctor/checks.ts` as the `@token-stack/core` public API.

- [ ] **Step 1: Write the failing tests**

`packages/core/test/doctor/checks.test.ts`:
```typescript
import { describe, expect, it } from "vitest"
import { checkHeadroomHealth, checkMeridianProfileActive, type Fetcher } from "../../src/doctor/checks.js"

function fakeFetcher(response: { ok: boolean; status: number; body: string }): Fetcher {
  return async () => ({ ok: response.ok, status: response.status, text: async () => response.body })
}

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
})

describe("checkMeridianProfileActive", () => {
  it("is ok when the expected profile id appears in the response body", async () => {
    const fetchFn = fakeFetcher({ ok: true, status: 200, body: '[{"id":"via-headroom","type":"api"}]' })
    const result = await checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", fetchFn)
    expect(result.ok).toBe(true)
  })

  it("is not ok when the expected profile id is absent (possible second-instance split-brain)", async () => {
    const fetchFn = fakeFetcher({ ok: true, status: 200, body: '[{"id":"personal","type":"claude-max"}]' })
    const result = await checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", fetchFn)
    expect(result.ok).toBe(false)
    expect(result.message).toContain("second Meridian instance")
  })

  it("is not ok when meridian is unreachable", async () => {
    const throwingFetcher: Fetcher = async () => {
      throw new Error("ECONNREFUSED")
    }
    const result = await checkMeridianProfileActive("http://127.0.0.1:3456", "via-headroom", throwingFetcher)
    expect(result.ok).toBe(false)
  })
})
```

`packages/core/test/index.test.ts`:
```typescript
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
    expect(core.VIA_HEADROOM_PROFILE_ID).toBe("via-headroom")
    expect(typeof core.checkHeadroomHealth).toBe("function")
    expect(typeof core.checkMeridianProfileActive).toBe("function")
  })
})
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `npx vitest run packages/core/test/doctor/checks.test.ts packages/core/test/index.test.ts`
Expected: FAIL — `../../src/doctor/checks.js` and `../src/index.js` do not exist.

- [ ] **Step 3: Implement**

`packages/core/src/doctor/checks.ts`:
```typescript
import type { DoctorCheckResult } from "../types.js"

export type Fetcher = (url: string) => Promise<{ ok: boolean; status: number; text(): Promise<string> }>

const defaultFetch: Fetcher = (url) => fetch(url)

export async function checkHeadroomHealth(
  headroomBaseUrl: string,
  fetchFn: Fetcher = defaultFetch,
): Promise<DoctorCheckResult> {
  const url = `${headroomBaseUrl}/health`
  try {
    const res = await fetchFn(url)
    return { name: "headroom-health", ok: res.ok, message: `headroom responded ${res.status} at ${url}` }
  } catch (error) {
    return { name: "headroom-health", ok: false, message: `headroom unreachable at ${url}: ${(error as Error).message}` }
  }
}

export async function checkMeridianProfileActive(
  meridianBaseUrl: string,
  expectedProfileId: string,
  fetchFn: Fetcher = defaultFetch,
): Promise<DoctorCheckResult> {
  const url = `${meridianBaseUrl}/profiles/list`
  try {
    const res = await fetchFn(url)
    if (!res.ok) {
      return { name: "meridian-profile", ok: false, message: `meridian /profiles/list responded ${res.status} at ${url}` }
    }
    const body = await res.text()
    if (body.includes(expectedProfileId)) {
      return { name: "meridian-profile", ok: true, message: `profile "${expectedProfileId}" present at ${meridianBaseUrl}` }
    }
    return {
      name: "meridian-profile",
      ok: false,
      message:
        `profile "${expectedProfileId}" not found at ${meridianBaseUrl} — a second Meridian instance may be running ` +
        `(see docs/superpowers/specs/2026-08-29-opencode-token-saving-stack-design.md §4.1)`,
    }
  } catch (error) {
    return {
      name: "meridian-profile",
      ok: false,
      message: `meridian unreachable at ${meridianBaseUrl}: ${(error as Error).message} — is opencode-with-claude running?`,
    }
  }
}
```

`packages/core/src/index.ts`:
```typescript
export * from "./types.js"
export * from "./state/paths.js"
export * from "./headroom/env.js"
export * from "./headroom/process.js"
export * from "./headroom/savings.js"
export * from "./meridian/profile.js"
export * from "./doctor/checks.js"
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `npx vitest run packages/core/test/doctor/checks.test.ts packages/core/test/index.test.ts`
Expected: PASS (7 tests)

- [ ] **Step 5: Commit**

```bash
git add packages/core/src/doctor/checks.ts packages/core/src/index.ts packages/core/test/doctor/checks.test.ts packages/core/test/index.test.ts
git commit -m "feat(core): doctor checks for headroom health and meridian profile split-brain; export public API"
```

---

## Task 7: OpenCode hook — detection and Meridian version check

Implements the spec §5 doctor requirement specific to OpenCode: is `opencode-with-claude`'s `@rynfar/meridian` dependency at or above `1.62.6`, the release that fixed [rynfar/meridian#848](https://github.com/rynfar/meridian/issues/848) (verified against `/home/user/rynfar/meridian/CHANGELOG.md` and `package.json`, currently at `1.62.7`).

**Files:**
- Create: `packages/hook-opencode/package.json`
- Create: `packages/hook-opencode/tsconfig.json`
- Create: `packages/hook-opencode/src/detect.ts`
- Test: `packages/hook-opencode/test/detect.test.ts`

**Interfaces:**
- Consumes: `DoctorCheckResult` from `@token-stack/core` (Task 6).
- Produces: `findOpencodeConfigPath(cwd: string): Promise<string | undefined>`, `checkOpencodeConfigFound(cwd: string): Promise<DoctorCheckResult>`, `MIN_SAFE_MERIDIAN_VERSION: string`, `compareVersions(a: string, b: string): number`, `resolveMeridianPackageJsonPath(fromDir: string): string | undefined`, `resolveMeridianVersion(packageJsonPath: string): Promise<string | undefined>`, `checkMeridianVersion(packageJsonPath: string): Promise<DoctorCheckResult>`.

- [ ] **Step 1: Create the package skeleton**

`packages/hook-opencode/package.json`:
```json
{
  "name": "@token-stack/hook-opencode",
  "version": "0.1.0",
  "type": "module",
  "main": "dist/index.js",
  "types": "dist/index.d.ts",
  "scripts": { "build": "tsc -p tsconfig.json" },
  "dependencies": {
    "@token-stack/core": "*"
  }
}
```

`packages/hook-opencode/tsconfig.json`:
```json
{
  "extends": "../../tsconfig.base.json",
  "compilerOptions": { "outDir": "dist", "rootDir": "src" },
  "include": ["src"]
}
```

- [ ] **Step 2: Write the failing test**

`packages/hook-opencode/test/detect.test.ts`:
```typescript
import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  checkMeridianVersion,
  checkOpencodeConfigFound,
  compareVersions,
  findOpencodeConfigPath,
  MIN_SAFE_MERIDIAN_VERSION,
  resolveMeridianVersion,
} from "../src/detect.js"

describe("findOpencodeConfigPath / checkOpencodeConfigFound", () => {
  let dir: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "token-stack-detect-"))
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("returns the path when opencode.json exists in cwd", async () => {
    await writeFile(join(dir, "opencode.json"), "{}", "utf8")
    expect(await findOpencodeConfigPath(dir)).toBe(join(dir, "opencode.json"))
  })

  it("returns undefined when it doesn't exist", async () => {
    expect(await findOpencodeConfigPath(dir)).toBeUndefined()
  })

  it("checkOpencodeConfigFound is ok when opencode.json exists", async () => {
    await writeFile(join(dir, "opencode.json"), "{}", "utf8")
    const result = await checkOpencodeConfigFound(dir)
    expect(result.ok).toBe(true)
  })

  it("checkOpencodeConfigFound fails with guidance when it doesn't exist", async () => {
    const result = await checkOpencodeConfigFound(dir)
    expect(result.ok).toBe(false)
    expect(result.message).toContain("opencode.json")
  })
})

describe("compareVersions", () => {
  it("orders semver-shaped triples numerically", () => {
    expect(compareVersions("1.62.7", "1.62.6")).toBe(1)
    expect(compareVersions("1.62.6", "1.62.6")).toBe(0)
    expect(compareVersions("1.62.5", "1.62.6")).toBe(-1)
    expect(compareVersions("2.0.0", "1.99.99")).toBe(1)
  })
})

describe("resolveMeridianVersion / checkMeridianVersion", () => {
  let dir: string
  let packageJsonPath: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "token-stack-meridian-pkg-"))
    packageJsonPath = join(dir, "package.json")
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("reads the version field", async () => {
    await writeFile(packageJsonPath, JSON.stringify({ name: "@rynfar/meridian", version: "1.62.7" }), "utf8")
    expect(await resolveMeridianVersion(packageJsonPath)).toBe("1.62.7")
  })

  it("returns undefined when the file doesn't exist", async () => {
    expect(await resolveMeridianVersion(join(dir, "missing.json"))).toBeUndefined()
  })

  it("passes when the installed version is at or above the minimum safe version", async () => {
    await writeFile(packageJsonPath, JSON.stringify({ version: MIN_SAFE_MERIDIAN_VERSION }), "utf8")
    const result = await checkMeridianVersion(packageJsonPath)
    expect(result.ok).toBe(true)
  })

  it("fails and cites the issue when the installed version predates the fix", async () => {
    await writeFile(packageJsonPath, JSON.stringify({ version: "1.62.5" }), "utf8")
    const result = await checkMeridianVersion(packageJsonPath)
    expect(result.ok).toBe(false)
    expect(result.message).toContain("meridian#848")
  })

  it("fails when meridian's package.json cannot be found at all", async () => {
    const result = await checkMeridianVersion(join(dir, "missing.json"))
    expect(result.ok).toBe(false)
  })
})
```

- [ ] **Step 3: Run test to verify it fails**

Run: `npx vitest run packages/hook-opencode/test/detect.test.ts`
Expected: FAIL — `../src/detect.js` does not exist.

- [ ] **Step 4: Implement**

`packages/hook-opencode/src/detect.ts`:
```typescript
import type { DoctorCheckResult } from "@token-stack/core"
import { access, readFile } from "node:fs/promises"
import { constants } from "node:fs"
import { createRequire } from "node:module"
import { join } from "node:path"

export async function findOpencodeConfigPath(cwd: string): Promise<string | undefined> {
  const candidate = join(cwd, "opencode.json")
  try {
    await access(candidate, constants.F_OK)
    return candidate
  } catch {
    return undefined
  }
}

export async function checkOpencodeConfigFound(cwd: string): Promise<DoctorCheckResult> {
  const path = await findOpencodeConfigPath(cwd)
  return path
    ? { name: "opencode-config", ok: true, message: `found ${path}` }
    : {
        name: "opencode-config",
        ok: false,
        message: `no opencode.json found in ${cwd} — run "token-stack up" from your OpenCode project directory`,
      }
}

// Fixed in @rynfar/meridian 1.62.6 (rynfar/meridian#848): OpenCode's internal
// title/summary/compaction agents share the user's session id, and before this
// fix they shared one turn lease too, causing HTTP 400 session_turn_conflict
// or multi-second stalls on the user's real turn. See spec §5.
export const MIN_SAFE_MERIDIAN_VERSION = "1.62.6"

export function compareVersions(a: string, b: string): number {
  const pa = a.split(".").map(Number)
  const pb = b.split(".").map(Number)
  const length = Math.max(pa.length, pb.length)
  for (let i = 0; i < length; i++) {
    const diff = (pa[i] ?? 0) - (pb[i] ?? 0)
    if (diff !== 0) return Math.sign(diff)
  }
  return 0
}

export function resolveMeridianPackageJsonPath(fromDir: string): string | undefined {
  try {
    const require = createRequire(join(fromDir, "noop.js"))
    return require.resolve("@rynfar/meridian/package.json")
  } catch {
    return undefined
  }
}

export async function resolveMeridianVersion(packageJsonPath: string): Promise<string | undefined> {
  try {
    const raw = await readFile(packageJsonPath, "utf8")
    const parsed = JSON.parse(raw) as { version?: string }
    return parsed.version
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined
    throw error
  }
}

export async function checkMeridianVersion(packageJsonPath: string): Promise<DoctorCheckResult> {
  const version = await resolveMeridianVersion(packageJsonPath)
  if (version === undefined) {
    return {
      name: "meridian-version",
      ok: false,
      message: `could not find @rynfar/meridian at ${packageJsonPath} — is opencode-with-claude installed?`,
    }
  }
  if (compareVersions(version, MIN_SAFE_MERIDIAN_VERSION) >= 0) {
    return {
      name: "meridian-version",
      ok: true,
      message: `@rynfar/meridian ${version} >= ${MIN_SAFE_MERIDIAN_VERSION} (has the meridian#848 fix)`,
    }
  }
  return {
    name: "meridian-version",
    ok: false,
    message:
      `@rynfar/meridian ${version} < ${MIN_SAFE_MERIDIAN_VERSION} — missing the fix for rynfar/meridian#848 ` +
      `(OpenCode's title/summary agents can collide with your session, causing "session_turn_conflict" errors or ` +
      `multi-second stalls). Run: npm install -g opencode-with-claude@latest`,
  }
}
```

- [ ] **Step 5: Run test to verify it passes**

Run: `npx vitest run packages/hook-opencode/test/detect.test.ts`
Expected: PASS (11 tests)

- [ ] **Step 6: Commit**

```bash
git add packages/hook-opencode/package.json packages/hook-opencode/tsconfig.json packages/hook-opencode/src/detect.ts packages/hook-opencode/test/detect.test.ts
git commit -m "feat(hook-opencode): detect opencode.json and check meridian's version against the #848 fix"
```

---

## Task 8: OpenCode hook — opencode.json configuration writer

Non-destructively merges the provider block OpenCode needs (spec §3.2) and ensures the `opencode-with-claude` plugin is registered, without clobbering unrelated keys (model choice, agent config, etc.) a user already has in `opencode.json`.

**Files:**
- Create: `packages/hook-opencode/src/configure.ts`
- Create: `packages/hook-opencode/src/index.ts`
- Test: `packages/hook-opencode/test/configure.test.ts`

**Interfaces:**
- Consumes: `ProviderRoute` from `@token-stack/core` (Task 1).
- Produces: `OpencodeProviderConfig { options?: { baseURL?: string; headers?: Record<string,string> } }`, `OpencodeConfig { plugin?: string[]; provider?: Record<string, OpencodeProviderConfig>; [key: string]: unknown }`, `readOpencodeConfig(path: string): Promise<OpencodeConfig>`, `withRequiredPlugin(config: OpencodeConfig): OpencodeConfig`, `withProviderRoute(config: OpencodeConfig, providerId: string, route: ProviderRoute): OpencodeConfig`, `writeOpencodeConfig(path: string, config: OpencodeConfig): Promise<void>`, `configureOpencode(path: string, routes: { openai: ProviderRoute; extra?: Record<string, ProviderRoute> }): Promise<OpencodeConfig>`.

- [ ] **Step 1: Write the failing test**

`packages/hook-opencode/test/configure.test.ts`:
```typescript
import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { configureOpencode, withProviderRoute, withRequiredPlugin } from "../src/configure.js"

describe("withRequiredPlugin", () => {
  it("adds the plugin when absent", () => {
    expect(withRequiredPlugin({})).toEqual({ plugin: ["opencode-with-claude"] })
  })

  it("does not duplicate the plugin when already present", () => {
    const config = { plugin: ["opencode-with-claude"] }
    expect(withRequiredPlugin(config)).toEqual(config)
  })

  it("preserves other plugins already listed", () => {
    expect(withRequiredPlugin({ plugin: ["other-plugin"] })).toEqual({ plugin: ["other-plugin", "opencode-with-claude"] })
  })
})

describe("withProviderRoute", () => {
  it("sets baseURL and headers for a provider, preserving unrelated providers", () => {
    const config = { provider: { anthropic: { options: { baseURL: "http://keep-me" } } } }
    const result = withProviderRoute(config, "openai", {
      baseUrl: "http://127.0.0.1:8787/v1",
      headers: { "x-headroom-base-url": "https://openrouter.ai/api" },
    })
    expect(result.provider!.anthropic).toEqual({ options: { baseURL: "http://keep-me" } })
    expect(result.provider!.openai).toEqual({
      options: { baseURL: "http://127.0.0.1:8787/v1", headers: { "x-headroom-base-url": "https://openrouter.ai/api" } },
    })
  })
})

describe("configureOpencode", () => {
  let dir: string
  let path: string

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "token-stack-opencode-"))
    path = join(dir, "opencode.json")
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it("creates opencode.json with the plugin and openai route when none exists", async () => {
    await configureOpencode(path, { openai: { baseUrl: "http://127.0.0.1:8787/v1" } })
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written.plugin).toEqual(["opencode-with-claude"])
    expect(written.provider.openai.options.baseURL).toBe("http://127.0.0.1:8787/v1")
  })

  it("preserves unrelated existing keys like model choice", async () => {
    await writeFile(path, JSON.stringify({ model: "anthropic/claude-sonnet-4-5" }), "utf8")
    await configureOpencode(path, { openai: { baseUrl: "http://127.0.0.1:8787/v1" } })
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written.model).toBe("anthropic/claude-sonnet-4-5")
  })

  it("is idempotent — running twice does not duplicate the plugin entry", async () => {
    await configureOpencode(path, { openai: { baseUrl: "http://127.0.0.1:8787/v1" } })
    await configureOpencode(path, { openai: { baseUrl: "http://127.0.0.1:8787/v1" } })
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written.plugin).toEqual(["opencode-with-claude"])
  })

  it("configures extra compat providers with their headroom-routing headers", async () => {
    await configureOpencode(path, {
      openai: { baseUrl: "http://127.0.0.1:8787/v1" },
      extra: {
        openrouter: {
          baseUrl: "http://127.0.0.1:8787/v1",
          headers: { "x-headroom-base-url": "https://openrouter.ai/api" },
        },
      },
    })
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written.provider.openrouter.options.headers).toEqual({ "x-headroom-base-url": "https://openrouter.ai/api" })
  })
})
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run packages/hook-opencode/test/configure.test.ts`
Expected: FAIL — `../src/configure.js` does not exist.

- [ ] **Step 3: Implement**

`packages/hook-opencode/src/configure.ts`:
```typescript
import type { ProviderRoute } from "@token-stack/core"
import { readFile, writeFile } from "node:fs/promises"

export interface OpencodeProviderConfig {
  options?: {
    baseURL?: string
    headers?: Record<string, string>
  }
}

export interface OpencodeConfig {
  plugin?: string[]
  provider?: Record<string, OpencodeProviderConfig>
  [key: string]: unknown
}

const REQUIRED_PLUGIN = "opencode-with-claude"

export async function readOpencodeConfig(path: string): Promise<OpencodeConfig> {
  try {
    const raw = await readFile(path, "utf8")
    return JSON.parse(raw) as OpencodeConfig
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return {}
    throw error
  }
}

export function withRequiredPlugin(config: OpencodeConfig): OpencodeConfig {
  const plugins = config.plugin ?? []
  if (plugins.includes(REQUIRED_PLUGIN)) return config
  return { ...config, plugin: [...plugins, REQUIRED_PLUGIN] }
}

export function withProviderRoute(config: OpencodeConfig, providerId: string, route: ProviderRoute): OpencodeConfig {
  const providers = config.provider ?? {}
  const existing = providers[providerId]
  return {
    ...config,
    provider: {
      ...providers,
      [providerId]: {
        options: {
          ...existing?.options,
          baseURL: route.baseUrl,
          ...(route.headers ? { headers: { ...existing?.options?.headers, ...route.headers } } : {}),
        },
      },
    },
  }
}

export async function writeOpencodeConfig(path: string, config: OpencodeConfig): Promise<void> {
  await writeFile(path, `${JSON.stringify(config, null, 2)}\n`, "utf8")
}

export async function configureOpencode(
  path: string,
  routes: { openai: ProviderRoute; extra?: Record<string, ProviderRoute> },
): Promise<OpencodeConfig> {
  let config = await readOpencodeConfig(path)
  config = withRequiredPlugin(config)
  config = withProviderRoute(config, "openai", routes.openai)
  for (const [providerId, route] of Object.entries(routes.extra ?? {})) {
    config = withProviderRoute(config, providerId, route)
  }
  await writeOpencodeConfig(path, config)
  return config
}
```

`packages/hook-opencode/src/index.ts`:
```typescript
export * from "./detect.js"
export * from "./configure.js"
```

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run packages/hook-opencode/test/configure.test.ts`
Expected: PASS (8 tests)

- [ ] **Step 5: Commit**

```bash
git add packages/hook-opencode/src/configure.ts packages/hook-opencode/src/index.ts packages/hook-opencode/test/configure.test.ts
git commit -m "feat(hook-opencode): merge opencode.json provider routes non-destructively"
```

---

## Task 9: CLI scaffold + `doctor` command

**Files:**
- Create: `packages/cli/package.json`
- Create: `packages/cli/tsconfig.json`
- Create: `packages/cli/bin/cli.js`
- Create: `packages/cli/src/commands/doctor.ts`
- Test: `packages/cli/test/commands/doctor.test.ts`

**Interfaces:**
- Consumes: `checkHeadroomHealth`, `checkMeridianProfileActive`, `buildConnectionInfo`, `DEFAULT_PORTS`, `VIA_HEADROOM_PROFILE_ID`, `DoctorCheckResult` from `@token-stack/core` (Task 6); `checkMeridianVersion`, `resolveMeridianPackageJsonPath`, `checkOpencodeConfigFound` from `@token-stack/hook-opencode` (Task 7).
- Produces: `DoctorCheck = () => Promise<DoctorCheckResult>`, `runDoctor(checks: DoctorCheck[]): Promise<{ ok: boolean; results: DoctorCheckResult[] }>`, `defaultDoctorChecks(cwd: string): DoctorCheck[]`.

- [ ] **Step 1: Create the package skeleton**

`packages/cli/package.json`:
```json
{
  "name": "@token-stack/cli",
  "version": "0.1.0",
  "type": "module",
  "bin": { "token-stack": "bin/cli.js" },
  "scripts": { "build": "tsc -p tsconfig.json" },
  "dependencies": {
    "@token-stack/core": "*",
    "@token-stack/hook-opencode": "*"
  }
}
```

`packages/cli/tsconfig.json`:
```json
{
  "extends": "../../tsconfig.base.json",
  "compilerOptions": { "outDir": "dist", "rootDir": "src" },
  "include": ["src"]
}
```

`packages/cli/bin/cli.js`:
```javascript
#!/usr/bin/env node
import "../dist/index.js"
```

- [ ] **Step 2: Write the failing test**

`packages/cli/test/commands/doctor.test.ts`:
```typescript
import { describe, expect, it } from "vitest"
import { runDoctor, type DoctorCheck } from "../../src/commands/doctor.js"

describe("runDoctor", () => {
  it("is ok when every check passes", async () => {
    const checks: DoctorCheck[] = [
      async () => ({ name: "a", ok: true, message: "fine" }),
      async () => ({ name: "b", ok: true, message: "fine" }),
    ]
    const report = await runDoctor(checks)
    expect(report.ok).toBe(true)
    expect(report.results).toHaveLength(2)
  })

  it("is not ok when any check fails, and still reports every result", async () => {
    const checks: DoctorCheck[] = [
      async () => ({ name: "a", ok: true, message: "fine" }),
      async () => ({ name: "b", ok: false, message: "broken" }),
    ]
    const report = await runDoctor(checks)
    expect(report.ok).toBe(false)
    expect(report.results.map((r) => r.name)).toEqual(["a", "b"])
  })
})
```

- [ ] **Step 3: Run test to verify it fails**

Run: `npx vitest run packages/cli/test/commands/doctor.test.ts`
Expected: FAIL — `../../src/commands/doctor.js` does not exist.

- [ ] **Step 4: Implement**

`packages/cli/src/commands/doctor.ts`:
```typescript
import {
  buildConnectionInfo,
  checkHeadroomHealth,
  checkMeridianProfileActive,
  DEFAULT_PORTS,
  VIA_HEADROOM_PROFILE_ID,
  type DoctorCheckResult,
} from "@token-stack/core"
import { checkMeridianVersion, checkOpencodeConfigFound, resolveMeridianPackageJsonPath } from "@token-stack/hook-opencode"

export type DoctorCheck = () => Promise<DoctorCheckResult>

export async function runDoctor(checks: DoctorCheck[]): Promise<{ ok: boolean; results: DoctorCheckResult[] }> {
  const results = await Promise.all(checks.map((check) => check()))
  return { ok: results.every((r) => r.ok), results }
}

export function defaultDoctorChecks(cwd: string): DoctorCheck[] {
  const info = buildConnectionInfo(DEFAULT_PORTS)
  const meridianPkgPath = resolveMeridianPackageJsonPath(cwd)
  return [
    () => checkOpencodeConfigFound(cwd),
    () => checkHeadroomHealth(info.headroomBaseUrl),
    () => checkMeridianProfileActive(info.claude.baseUrl, VIA_HEADROOM_PROFILE_ID),
    () =>
      meridianPkgPath
        ? checkMeridianVersion(meridianPkgPath)
        : Promise.resolve({
            name: "meridian-version",
            ok: false,
            message: "could not resolve @rynfar/meridian — is opencode-with-claude installed?",
          }),
  ]
}
```

- [ ] **Step 5: Run test to verify it passes**

Run: `npx vitest run packages/cli/test/commands/doctor.test.ts`
Expected: PASS (2 tests)

- [ ] **Step 6: Commit**

```bash
git add packages/cli/package.json packages/cli/tsconfig.json packages/cli/bin/cli.js packages/cli/src/commands/doctor.ts packages/cli/test/commands/doctor.test.ts
git commit -m "feat(cli): scaffold package and add the doctor command's check-aggregation logic"
```

---

## Task 10: CLI `up` command

Writes Meridian's profile, configures `opencode.json`, and starts Headroom — the full spec §3 flow in one command. Tested against a fake `headroom` binary on `PATH` (a shim script) so the real spawn path is exercised without needing Headroom installed.

**Files:**
- Create: `packages/cli/src/commands/up.ts`
- Test: `packages/cli/test/commands/up.test.ts`

**Interfaces:**
- Consumes: `buildConnectionInfo`, `DEFAULT_PORTS`, `buildHeadroomEnv`, `startHeadroom`, `writeViaHeadroomProfile` from `@token-stack/core`; `configureOpencode` from `@token-stack/hook-opencode`.
- Produces: `runUp(options: { cwd: string; meridianProfilesPath: string; stateDir: string; log?: (line: string) => void }): Promise<void>`.

- [ ] **Step 1: Write the failing test**

`packages/cli/test/commands/up.test.ts`:
```typescript
import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runUp } from "../../src/commands/up.js"

describe("runUp", () => {
  let cwd: string
  let stateDir: string
  let meridianProfilesPath: string
  let binDir: string
  let originalPath: string | undefined

  beforeEach(async () => {
    cwd = await mkdtemp(join(tmpdir(), "token-stack-up-cwd-"))
    stateDir = await mkdtemp(join(tmpdir(), "token-stack-up-state-"))
    meridianProfilesPath = join(await mkdtemp(join(tmpdir(), "token-stack-up-meridian-")), "profiles.json")
    binDir = await mkdtemp(join(tmpdir(), "token-stack-up-bin-"))

    // A fake `headroom` executable standing in for the real Python CLI: it
    // just sleeps, so startHeadroom's spawn call succeeds and the pid is real.
    const fakeHeadroomPath = join(binDir, "headroom")
    await writeFile(fakeHeadroomPath, "#!/bin/sh\nsleep 60\n", "utf8")
    await chmod(fakeHeadroomPath, 0o755)

    originalPath = process.env.PATH
    process.env.PATH = `${binDir}:${originalPath}`
  })

  afterEach(async () => {
    process.env.PATH = originalPath
    await rm(cwd, { recursive: true, force: true })
    await rm(stateDir, { recursive: true, force: true })
    await rm(binDir, { recursive: true, force: true })
  })

  it("writes the meridian profile, configures opencode.json, and starts headroom", async () => {
    const lines: string[] = []
    await runUp({ cwd, meridianProfilesPath, stateDir, log: (line) => lines.push(line) })

    const profiles = JSON.parse(await readFile(meridianProfilesPath, "utf8"))
    expect(profiles).toEqual([{ id: "via-headroom", type: "api", baseUrl: "http://127.0.0.1:8787" }])

    const opencodeConfig = JSON.parse(await readFile(join(cwd, "opencode.json"), "utf8"))
    expect(opencodeConfig.plugin).toEqual(["opencode-with-claude"])
    expect(opencodeConfig.provider.openai.options.baseURL).toBe("http://127.0.0.1:8787/v1")

    expect(lines.some((line) => line.includes("headroom proxy started"))).toBe(true)

    // Clean up the process this test started.
    const pidRaw = await readFile(join(stateDir, "headroom.pid"), "utf8")
    process.kill(Number.parseInt(pidRaw, 10), "SIGKILL")
  })
})
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run packages/cli/test/commands/up.test.ts`
Expected: FAIL — `../../src/commands/up.js` does not exist.

- [ ] **Step 3: Implement**

`packages/cli/src/commands/up.ts`:
```typescript
import { buildConnectionInfo, buildHeadroomEnv, DEFAULT_PORTS, startHeadroom, writeViaHeadroomProfile } from "@token-stack/core"
import { configureOpencode } from "@token-stack/hook-opencode"
import { join } from "node:path"

export interface RunUpOptions {
  cwd: string
  meridianProfilesPath: string
  stateDir: string
  log?: (line: string) => void
}

export async function runUp(options: RunUpOptions): Promise<void> {
  const { cwd, meridianProfilesPath, stateDir, log = console.log } = options
  const ports = DEFAULT_PORTS
  const info = buildConnectionInfo(ports)

  await writeViaHeadroomProfile(meridianProfilesPath, info.headroomBaseUrl)
  log(`meridian profile "via-headroom" written to ${meridianProfilesPath}`)

  await configureOpencode(join(cwd, "opencode.json"), { openai: info.openai })
  log(`opencode.json updated: openai -> ${info.openai.baseUrl}`)

  const env = buildHeadroomEnv({ ports })
  const { pid } = await startHeadroom({ stateDir, env })
  log(`headroom proxy started (pid ${pid}) on ${info.headroomBaseUrl}`)
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run packages/cli/test/commands/up.test.ts`
Expected: PASS (1 test)

- [ ] **Step 5: Commit**

```bash
git add packages/cli/src/commands/up.ts packages/cli/test/commands/up.test.ts
git commit -m "feat(cli): add the up command wiring meridian profile, opencode config, and headroom start"
```

---

## Task 11: CLI `down` command

**Files:**
- Create: `packages/cli/src/commands/down.ts`
- Test: `packages/cli/test/commands/down.test.ts`

**Interfaces:**
- Consumes: `stopHeadroom` from `@token-stack/core`.
- Produces: `runDown(options: { stateDir: string; log?: (line: string) => void }): Promise<void>`.

- [ ] **Step 1: Write the failing test**

`packages/cli/test/commands/down.test.ts`:
```typescript
import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runDown } from "../../src/commands/down.js"

describe("runDown", () => {
  let stateDir: string

  beforeEach(async () => {
    stateDir = await mkdtemp(join(tmpdir(), "token-stack-down-"))
  })

  afterEach(async () => {
    await rm(stateDir, { recursive: true, force: true })
  })

  it("stops the recorded process and reports it", async () => {
    await writeFile(join(stateDir, "headroom.pid"), String(process.pid), "utf8")
    const originalKill = process.kill.bind(process)
    process.kill = ((pid: number, signal?: string | number) => {
      if (pid === process.pid && signal === "SIGTERM") return true
      return originalKill(pid, signal)
    }) as typeof process.kill

    const lines: string[] = []
    try {
      await runDown({ stateDir, log: (line) => lines.push(line) })
    } finally {
      process.kill = originalKill
    }

    expect(lines.some((line) => line.includes(`stopped (pid ${process.pid})`))).toBe(true)
    await expect(readFile(join(stateDir, "headroom.pid"), "utf8")).rejects.toThrow()
  })

  it("reports nothing to stop when headroom wasn't running", async () => {
    const lines: string[] = []
    await runDown({ stateDir, log: (line) => lines.push(line) })
    expect(lines).toEqual(["headroom proxy was not running"])
  })
})
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run packages/cli/test/commands/down.test.ts`
Expected: FAIL — `../../src/commands/down.js` does not exist.

- [ ] **Step 3: Implement**

`packages/cli/src/commands/down.ts`:
```typescript
import { stopHeadroom } from "@token-stack/core"

export interface RunDownOptions {
  stateDir: string
  log?: (line: string) => void
}

export async function runDown(options: RunDownOptions): Promise<void> {
  const { stateDir, log = console.log } = options
  const { stopped, pid } = await stopHeadroom(stateDir)
  log(stopped ? `headroom proxy stopped (pid ${pid})` : "headroom proxy was not running")
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run packages/cli/test/commands/down.test.ts`
Expected: PASS (2 tests)

- [ ] **Step 5: Commit**

```bash
git add packages/cli/src/commands/down.ts packages/cli/test/commands/down.test.ts
git commit -m "feat(cli): add the down command"
```

---

## Task 12: CLI `savings` command

**Files:**
- Create: `packages/cli/src/commands/savings.ts`
- Test: `packages/cli/test/commands/savings.test.ts`

**Interfaces:**
- Consumes: `readSavingsReport`, `type Exec`, `type SavingsReport` from `@token-stack/core`.
- Produces: `runSavings(options?: { exec?: Exec; log?: (line: string) => void }): Promise<void>`.

- [ ] **Step 1: Write the failing test**

`packages/cli/test/commands/savings.test.ts`:
```typescript
import { describe, expect, it } from "vitest"
import type { Exec } from "@token-stack/core"
import { runSavings } from "../../src/commands/savings.js"

const FIXTURE_REPORT = {
  schema_version: 1,
  path: "/home/user/.headroom/savings_events.jsonl",
  top_model: "claude-sonnet-4-5",
  lifetime: { tokens_saved: 1200, tokens_before: 4000, cost_usd: 0.0132, calls: 8, savings_percent: 30.0 },
  windows: {
    today: { tokens_saved: 100, tokens_before: 400, cost_usd: 0.001, calls: 1, savings_percent: 25.0 },
    last_7_days: { tokens_saved: 600, tokens_before: 2000, cost_usd: 0.006, calls: 4, savings_percent: 30.0 },
    last_30_days: { tokens_saved: 1200, tokens_before: 4000, cost_usd: 0.0132, calls: 8, savings_percent: 30.0 },
  },
  by_model: [],
  by_client: [],
}

describe("runSavings", () => {
  it("prints the lifetime and 7-day summary from headroom's own ledger", async () => {
    const exec: Exec = async () => ({ stdout: JSON.stringify(FIXTURE_REPORT) })
    const lines: string[] = []

    await runSavings({ exec, log: (line) => lines.push(line) })

    expect(lines[0]).toBe("Lifetime: saved 1200 / 4000 tokens (30%), $0.0132")
    expect(lines[1]).toBe("Last 7 days: 600 tokens saved")
  })
})
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run packages/cli/test/commands/savings.test.ts`
Expected: FAIL — `../../src/commands/savings.js` does not exist.

- [ ] **Step 3: Implement**

`packages/cli/src/commands/savings.ts`:
```typescript
import { readSavingsReport, type Exec } from "@token-stack/core"

export interface RunSavingsOptions {
  exec?: Exec
  log?: (line: string) => void
}

export async function runSavings(options: RunSavingsOptions = {}): Promise<void> {
  const { exec, log = console.log } = options
  const report = await readSavingsReport(exec)
  log(
    `Lifetime: saved ${report.lifetime.tokens_saved} / ${report.lifetime.tokens_before} tokens ` +
      `(${report.lifetime.savings_percent}%), $${report.lifetime.cost_usd}`,
  )
  log(`Last 7 days: ${report.windows.last_7_days.tokens_saved} tokens saved`)
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run packages/cli/test/commands/savings.test.ts`
Expected: PASS (1 test)

- [ ] **Step 5: Commit**

```bash
git add packages/cli/src/commands/savings.ts packages/cli/test/commands/savings.test.ts
git commit -m "feat(cli): add the savings command reading headroom's own ledger"
```

---

## Task 13: Wire the CLI dispatcher + manual end-to-end verification

Ties the four commands to `token-stack <command>` on argv, and — since a real end-to-end run needs a live Claude Max subscription and a real Headroom/Meridian/OpenCode install, which cannot be part of an automated test suite (spec §8) — closes with a concrete manual verification checklist.

**Files:**
- Create: `packages/cli/src/index.ts`
- Test: `packages/cli/test/index.test.ts`

**Interfaces:**
- Consumes: `runDoctor`, `defaultDoctorChecks` (Task 9), `runUp` (Task 10), `runDown` (Task 11), `runSavings` (Task 12), `resolveStateDir` from `@token-stack/core`.
- Produces: `dispatch(argv: string[], options: { cwd: string; stateDir: string; meridianProfilesPath: string }): Promise<number>` (returns the process exit code).

- [ ] **Step 1: Write the failing test**

`packages/cli/test/index.test.ts`:
```typescript
import { describe, expect, it, vi } from "vitest"
import { dispatch } from "../src/index.js"

describe("dispatch", () => {
  it("returns exit code 1 and prints usage for an unknown command", async () => {
    const logSpy = vi.spyOn(console, "error").mockImplementation(() => {})
    const code = await dispatch(["nonsense"], { cwd: "/tmp", stateDir: "/tmp/state", meridianProfilesPath: "/tmp/profiles.json" })
    expect(code).toBe(1)
    expect(logSpy).toHaveBeenCalledWith(expect.stringContaining("Usage: token-stack <up|down|doctor|savings>"))
    logSpy.mockRestore()
  })

  it("returns exit code 1 when no command is given", async () => {
    const logSpy = vi.spyOn(console, "error").mockImplementation(() => {})
    const code = await dispatch([], { cwd: "/tmp", stateDir: "/tmp/state", meridianProfilesPath: "/tmp/profiles.json" })
    expect(code).toBe(1)
    logSpy.mockRestore()
  })

  it("returns exit code 0 for doctor when every check passes", async () => {
    const code = await dispatch(["doctor"], {
      cwd: "/tmp",
      stateDir: "/tmp/state",
      meridianProfilesPath: "/tmp/profiles.json",
      // @ts-expect-error test-only override, see Step 3 for the real signature
      checksOverride: [async () => ({ name: "fake", ok: true, message: "fine" })],
    })
    expect(code).toBe(0)
  })
})
```

- [ ] **Step 2: Run test to verify it fails**

Run: `npx vitest run packages/cli/test/index.test.ts`
Expected: FAIL — `../src/index.js` does not exist.

- [ ] **Step 3: Implement**

`packages/cli/src/index.ts`:
```typescript
import { resolveStateDir, type DoctorCheckResult } from "@token-stack/core"
import { defaultDoctorChecks, runDoctor, type DoctorCheck } from "./commands/doctor.js"
import { runDown } from "./commands/down.js"
import { runSavings } from "./commands/savings.js"
import { runUp } from "./commands/up.js"
import { homedir } from "node:os"
import { join } from "node:path"

const USAGE = "Usage: token-stack <up|down|doctor|savings>"

export interface DispatchOptions {
  cwd: string
  stateDir: string
  meridianProfilesPath: string
  checksOverride?: DoctorCheck[]
}

export async function dispatch(argv: string[], options: DispatchOptions): Promise<number> {
  const [command] = argv
  if (command === "up") {
    await runUp({ cwd: options.cwd, meridianProfilesPath: options.meridianProfilesPath, stateDir: options.stateDir })
    return 0
  }
  if (command === "down") {
    await runDown({ stateDir: options.stateDir })
    return 0
  }
  if (command === "doctor") {
    const checks = options.checksOverride ?? defaultDoctorChecks(options.cwd)
    const report = await runDoctor(checks)
    for (const result of report.results as DoctorCheckResult[]) {
      console.log(`[${result.ok ? "ok" : "fail"}] ${result.name}: ${result.message}`)
    }
    return report.ok ? 0 : 1
  }
  if (command === "savings") {
    await runSavings()
    return 0
  }
  console.error(USAGE)
  return 1
}

async function main(): Promise<void> {
  const code = await dispatch(process.argv.slice(2), {
    cwd: process.cwd(),
    stateDir: resolveStateDir(),
    meridianProfilesPath: join(homedir(), ".config", "meridian", "profiles.json"),
  })
  process.exitCode = code
}

main()
```

- [ ] **Step 4: Run test to verify it passes**

Run: `npx vitest run packages/cli/test/index.test.ts`
Expected: PASS (3 tests)

- [ ] **Step 5: Build everything and run the full suite**

Run: `npm run build && npx vitest run`
Expected: all packages compile; every test across `packages/core`, `packages/hook-opencode`, `packages/cli` passes.

- [ ] **Step 6: Commit**

```bash
git add packages/cli/src/index.ts packages/cli/test/index.test.ts
git commit -m "feat(cli): wire up/down/doctor/savings into a single dispatcher"
```

- [ ] **Step 7: Manual end-to-end verification**

Automated tests stop at injected fakes (spec §8 — no real network calls, no live subscription in CI). Before calling this done, run once against the real tools:

1. Install real dependencies: `pip install headroom-ai[proxy]`, `npm install -g opencode-with-claude @anthropic-ai/claude-code`, then `npm link` this repo's `packages/cli` (or `npm install -g .` from `packages/cli` after `npm run build`).
2. `claude auth login` (Claude Max OAuth) if not already logged in.
3. In an OpenCode project directory: `token-stack up`. Confirm the three log lines (meridian profile written, opencode.json updated, headroom started).
4. `token-stack doctor`. Confirm all three checks report `ok` — if `meridian-profile` fails, launch `opencode` first (it spawns Meridian via the `opencode-with-claude` plugin; doctor can't see a Meridian that isn't running yet).
5. Launch `opencode` and run a real multi-turn conversation that includes at least one tool call, specifically to trigger OpenCode's internal `title`/`summary` agents (the case that reproduces spec §5's bug on unpatched Meridian) — confirm no `session_turn_conflict` and no multi-second stall on the first turn.
6. Send a request through the OpenAI leg (configure an `openai` model in OpenCode and use it) and confirm it succeeds.
7. `token-stack savings` — confirm it prints non-zero savings after the above conversation.
8. `token-stack down` — confirm the headroom process actually exits (`ps aux | grep headroom` shows nothing).

Record the outcome (pass/fail per step, and Meridian/OpenCode/opencode-with-claude versions used) in the PR description or a follow-up note — this is the evidence gate before claiming the stack works end-to-end, per `superpowers:verification-before-completion`.

---

## Deferred from this plan (self-review findings)

Two spec items are intentionally not built here, called out per the writing-plans self-review step rather than silently dropped:

- **Spec §5's "report elapsed time on the first probe turn as a canary for a lease stall"** — this needs `doctor` to drive a real conversational turn through Meridian, not just a static health/profile check, and only makes sense once there's a live OpenCode session to probe. Revisit once Task 13's manual verification has been run at least once and there's a real turn-latency baseline to compare against.
- **Spec §8's "one integration test per named failure mode, run against a real local Headroom + Meridian pair in CI"** — this plan's tests all inject fakes (spec §8's own "no live network calls" constraint for the automated suite); the real-process coverage is Task 13 Step 7's manual checklist. Wiring that into CI (spinning up real `headroom proxy` + `meridian serve` processes in a workflow) is follow-up work once the manual checklist has been run cleanly at least once.
