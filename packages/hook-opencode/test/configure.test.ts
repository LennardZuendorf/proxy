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
