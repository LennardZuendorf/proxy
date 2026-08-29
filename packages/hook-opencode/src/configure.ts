import type { ProviderRoute } from "@token-stack/core"
import { readFile, writeFile } from "node:fs/promises"
import { parse as parseJsonc, type ParseError, printParseErrorCode } from "jsonc-parser"

/**
 * OpenCode's real `ProviderConfig` carries more than `options` — `api`, `name`,
 * `env`, `id`, `npm`, `models` are all valid sibling keys. They are modelled
 * loosely here (and kept open with an index signature) because this package only
 * ever *reads through* them: `withProviderRoute` must preserve every key it does
 * not own, not just the ones we happen to have typed.
 */
export interface OpencodeProviderConfig {
  options?: {
    baseURL?: string
    headers?: Record<string, string>
    [key: string]: unknown
  }
  api?: string
  name?: string
  env?: string[]
  id?: string
  npm?: string
  models?: Record<string, unknown>
  [key: string]: unknown
}

export interface OpencodeConfig {
  plugin?: string[]
  provider?: Record<string, OpencodeProviderConfig>
  [key: string]: unknown
}

const REQUIRED_PLUGIN = "opencode-with-claude"

/**
 * OpenCode itself reads `opencode.json` as JSONC — `//` comments and trailing
 * commas are legal in a real user's file — so this must not use `JSON.parse`,
 * which throws on both. Note the write path still re-serialises with
 * `JSON.stringify`, so comments are lost on write; reading no longer crashes,
 * which is the failure that left the Meridian profile and opencode.json out of
 * sync when `up` blew up mid-run.
 */
export async function readOpencodeConfig(path: string): Promise<OpencodeConfig> {
  let raw: string
  try {
    raw = await readFile(path, "utf8")
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return {}
    throw error
  }
  if (raw.trim() === "") return {}
  const errors: ParseError[] = []
  const parsed = parseJsonc(raw, errors, { allowTrailingComma: true, disallowComments: false }) as
    | OpencodeConfig
    | undefined
  if (errors.length > 0) {
    const detail = errors.map((e) => `${printParseErrorCode(e.error)} at offset ${e.offset}`).join(", ")
    throw new Error(`could not parse ${path} as JSON/JSONC: ${detail}`)
  }
  if (parsed === undefined || parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`could not parse ${path}: expected a JSON object at the top level`)
  }
  return parsed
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
      // Spread the whole existing provider entry, not just its `options`: a user
      // may legitimately have `npm`, `models`, `name`, `api`, `env` … on it, and
      // rebuilding the entry from scratch silently deleted all of them.
      [providerId]: {
        ...existing,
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
