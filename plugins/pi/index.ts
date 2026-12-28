import { readFileSync } from "node:fs";
import { createProvider, type ProviderStreams, type StreamOptions } from "@earendil-works/pi-ai";
import { anthropicMessagesApi, openAIResponsesApi } from "@earendil-works/pi-ai/compat";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { ensureServer } from "../omp/ensure";
import { aliases } from "../omp/feed";

export default function rproxy(pi: ExtensionAPI) {
  let executable = "rproxy";
  try {
    executable = JSON.parse(readFileSync(new URL("./rproxy-install.json", import.meta.url), "utf8"))
      .rproxyExecutable || executable;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }

  const { gateway, rows } = aliases(executable);
  if (!rows.length) {
    console.warn("rproxy has no mapped aliases. Run rproxy provider connect to set one up.");
  }

  let codingSession: string | undefined;
  // Pi emits session_start on startup and after replacing the active session.
  pi.on("session_start", async (_event, ctx) => {
    codingSession = ctx.sessionManager.getSessionId();
    // Only warm the server up: this session may use another provider.
    void ensureServer(executable);
  });
  // Pi streams start synchronously. It waits for this hook before each model request.
  pi.on("before_provider_request", async (_event, ctx) => {
    if (ctx.model?.provider === "rproxy") await ensureServer(executable);
  });

  function requestOptions<T extends StreamOptions>(options?: T): T | undefined {
    // Pi assigns separate routing IDs to compaction and summaries.
    if (!codingSession || options?.sessionId !== codingSession) return options;
    return {
      ...options,
      headers: {
        ...options.headers,
        "x-rproxy-client": "pi",
        "x-rproxy-session": codingSession,
      },
    };
  }

  function withSession(streams: ProviderStreams): ProviderStreams {
    return {
      stream: (model, context, options) => streams.stream(model, context, requestOptions(options)),
      streamSimple: (model, context, options) =>
        streams.streamSimple(model, context, requestOptions(options)),
    };
  }

  pi.registerProvider(createProvider({
    id: "rproxy",
    name: "rproxy",
    headers: { "x-meridian-agent": "pi" },
    auth: {
      apiKey: {
        name: "rproxy",
        async resolve() {
          return { auth: { apiKey: "local-placeholder" }, source: "rproxy loopback" };
        },
      },
    },
    models: rows.map((row) => ({
      id: row.id,
      name: row.label,
      provider: "rproxy",
      api: row.transport,
      baseUrl: row.transport === "openai-responses" ? `${gateway}/v1` : gateway,
      reasoning: false,
      input: ["text"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      contextWindow: 200000,
      maxTokens: 16384,
    })),
    api: {
      "anthropic-messages": withSession(anthropicMessagesApi()),
      "openai-responses": withSession(openAIResponsesApi()),
    },
  }));
}
