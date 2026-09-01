import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { configureOpencode, readOpencodeConfig, withProviderRoute, withRequiredPlugin } from "../src/configure.js"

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

  it("preserves sibling keys on the provider being rerouted (npm/models/name/api/env)", () => {
    const config = {
      provider: {
        openai: {
          npm: "@ai-sdk/openai-compatible",
          name: "My Gateway",
          api: "https://gateway.example/v1",
          env: ["MY_GATEWAY_KEY"],
          models: { "gpt-4o": { name: "GPT-4o" } },
          options: { baseURL: "https://gateway.example/v1", apiKey: "keep-me" },
        },
      },
    }
    const result = withProviderRoute(config, "openai", { baseUrl: "http://127.0.0.1:8787/v1" })
    expect(result.provider!.openai).toEqual({
      npm: "@ai-sdk/openai-compatible",
      name: "My Gateway",
      api: "https://gateway.example/v1",
      env: ["MY_GATEWAY_KEY"],
      models: { "gpt-4o": { name: "GPT-4o" } },
      options: { baseURL: "http://127.0.0.1:8787/v1", apiKey: "keep-me" },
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

  it("preserves sibling provider keys through a full read/merge/write round trip", async () => {
    await writeFile(
      path,
      JSON.stringify({
        provider: {
          openai: {
            npm: "@ai-sdk/openai-compatible",
            name: "My Gateway",
            models: { "gpt-4o": { name: "GPT-4o" } },
          },
        },
      }),
      "utf8",
    )
    await configureOpencode(path, { openai: { baseUrl: "http://127.0.0.1:8787/v1" } })
    const written = JSON.parse(await readFile(path, "utf8"))
    expect(written.provider.openai.npm).toBe("@ai-sdk/openai-compatible")
    expect(written.provider.openai.name).toBe("My Gateway")
    expect(written.provider.openai.models).toEqual({ "gpt-4o": { name: "GPT-4o" } })
    expect(written.provider.openai.options.baseURL).toBe("http://127.0.0.1:8787/v1")
  })

  it("reads a JSONC opencode.json with // comments and trailing commas, and preserves the comments on write", async () => {
    await writeFile(
      path,
      [
        "{",
        '  // the model I actually use',
        '  "model": "anthropic/claude-sonnet-4-5",',
        '  /* block comment */',
        '  "provider": {',
        '    "openai": { "name": "My Gateway" },',
        "  },",
        "}",
      ].join("\n"),
      "utf8",
    )

    await expect(
      configureOpencode(path, { openai: { baseUrl: "http://127.0.0.1:8787/v1" } }),
    ).resolves.toBeDefined()

    const writtenRaw = await readFile(path, "utf8")
    const written = await readOpencodeConfig(path)
    expect(written.model).toBe("anthropic/claude-sonnet-4-5")
    expect(written.plugin).toEqual(["opencode-with-claude"])
    expect(written.provider!.openai!.name).toBe("My Gateway")
    expect(written.provider!.openai!.options!.baseURL).toBe("http://127.0.0.1:8787/v1")
    // The comments this user had are no longer silently discarded on write.
    expect(writtenRaw).toContain("// the model I actually use")
    expect(writtenRaw).toContain("/* block comment */")
  })

  it("throws a message naming the file when it is genuinely malformed", async () => {
    await writeFile(path, "{ this is not json at all ", "utf8")
    await expect(configureOpencode(path, { openai: { baseUrl: "http://127.0.0.1:8787/v1" } })).rejects.toThrow(
      /could not parse/,
    )
  })
})
