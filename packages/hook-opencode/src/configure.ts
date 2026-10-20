import { readTextOrEmpty, updateJsonc, type JsonEdit, type ProviderRoute } from "@proxy/core"
import { writeFile } from "node:fs/promises"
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

export const REQUIRED_PLUGIN = "opencode-with-claude"

/**
 * OpenCode itself reads `opencode.json` as JSONC — `//` comments and trailing
 * commas are legal in a real user's file — so this must not use `JSON.parse`,
 * which throws on both.
 */
function parseOpencodeConfigText(raw: string, path: string): OpencodeConfig {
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

export async function readOpencodeConfig(path: string): Promise<OpencodeConfig> {
  const raw = await readTextOrEmpty(path)
  return parseOpencodeConfigText(raw, path)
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

/** Full-document write. Kept for callers that want to write an already-built config outright. */
export async function writeOpencodeConfig(path: string, config: OpencodeConfig): Promise<void> {
  await writeFile(path, `${JSON.stringify(config, null, 2)}\n`, "utf8")
}

export async function configureOpencode(
  path: string,
  routes: { openai: ProviderRoute; extra?: Record<string, ProviderRoute> },
): Promise<OpencodeConfig> {
  const rawBefore = await readTextOrEmpty(path)
  let config = parseOpencodeConfigText(rawBefore, path)
  config = withRequiredPlugin(config)
  config = withProviderRoute(config, "openai", routes.openai)
  const extraIds = Object.keys(routes.extra ?? {})
  for (const id of extraIds) config = withProviderRoute(config, id, routes.extra![id])

  // Apply only the paths this tool actually owns as targeted JSONC edits onto
  // the ORIGINAL text, via the same `updateJsonc` primitive
  // `writeViaHeadroomProfile` (core) uses — rather than re-serializing the
  // whole document, which previously discarded every comment and any
  // formatting the user had anywhere in the file, not just in the touched
  // provider entries (see PR #1 review).
  const edits: JsonEdit[] = [
    { path: ["plugin"], value: config.plugin },
    { path: ["provider", "openai"], value: config.provider!.openai },
    ...extraIds.map((id): JsonEdit => ({ path: ["provider", id], value: config.provider![id] })),
  ]
  const newText = updateJsonc(rawBefore, edits)
  await writeFile(path, newText.endsWith("\n") ? newText : `${newText}\n`, "utf8")
  return config
}
