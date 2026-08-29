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
