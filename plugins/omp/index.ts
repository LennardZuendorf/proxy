import { readFileSync } from "node:fs";
import { ensureServer } from "./ensure";
import { aliases } from "./feed";
import { routingHeaders, sessionHeaders } from "./session";
import { streamAnthropic } from "@oh-my-pi/pi-ai/providers/anthropic";
import { streamOpenAIResponses } from "@oh-my-pi/pi-ai/providers/openai-responses";

export default function rproxy(pi: any) {
  let executable = "rproxy";
  try {
    executable = JSON.parse(readFileSync(new URL("./rproxy-install.json", import.meta.url), "utf8")).rproxyExecutable || executable;
  } catch (error: any) {
    if (error.code !== "ENOENT") throw error;
  }
  const { gateway, rows } = aliases(executable);
  void ensureServer(executable);
  let sessionId: string | undefined;
  let agentSession: string | undefined;
  let fresh = false;
  let fork = false;
  const reset = (ctx: any, allowFresh: boolean, copied = false) => {
    sessionId = ctx.sessionManager.getSessionId();
    agentSession = undefined;
    fork = copied || Boolean(ctx.sessionManager.getHeader?.()?.parentSession);
    fresh = allowFresh && !fork && !ctx.sessionManager.getBranch().some((entry: any) =>
      ["message", "custom_message", "compaction", "branch_summary"].includes(entry.type));
  };
  pi.on("session_start", (_event: any, ctx: any) => reset(ctx, true));
  pi.on("session_switch", (event: any, ctx: any) => reset(ctx, event.reason === "new", event.reason === "fork"));
  pi.on("session_branch", (event: any, ctx: any) => reset(ctx, false, event.reason === "fork"));
  pi.on("agent_start", (_event: any, ctx: any) => {
    agentSession = ctx.sessionManager.getSessionId();
  });
  pi.on("agent_end", () => { agentSession = undefined; });
  if (!rows.length) console.warn("rproxy has no mapped aliases. Run rproxy provider connect to set one up.");
  pi.registerProvider("rproxy", {
    name: "rproxy",
    apiKey: "rproxy",
    api: "anthropic-messages",
    baseUrl: gateway,
    headers: { "x-meridian-agent": "pi" },
    stream: (model: any, context: any, options: any) => {
      const protocol = model.api === "anthropic-messages" ? "messages" : model.api === "openai-responses" ? "responses" : undefined;
      const native = protocol === "messages" ? streamAnthropic : streamOpenAIResponses;
      const id = sessionId;
      // OMP 19.6.1 summary streams can share the root ID and response callback.
      // Only agent-loop requests carry the active session and SSE observer together.
      const primary = model.provider === "rproxy" && protocol && id && agentSession === id
        && options?.sessionId === id && !options?.parentSessionId
        && typeof options?.onSseEvent === "function" && typeof options?.onProviderRetry === "function";
      const roles = context.messages.map((message: any) => message.role);
      const first = fresh && roles.length === 1 && roles[0] === "user";
      const lifecycle = first ? "new" : fork ? "fork" : "resume";
      const priorFetch = options?.fetch ?? globalThis.fetch;
      const scopedFetch = async (input: any, init?: RequestInit) => {
        const request = new Request(input, init);
        const url = new URL(request.url);
        if (!protocol || url.origin !== gateway || request.method !== "POST"
            || url.pathname !== `/v1/${protocol}`) return priorFetch(request);

        // The server may have stopped since the plugin loaded, for example by a reboot.
        await ensureServer(executable);

        const headers = new Headers(request.headers);
        for (const header of routingHeaders) headers.delete(header);
        if (primary) {
          const identity = await sessionHeaders(gateway, "omp", id, model.id, protocol, lifecycle);
          for (const [key, value] of Object.entries(identity)) headers.set(key, value);
        }
        return priorFetch(new Request(request, { headers }));
      };
      return native(model, context, { ...options, fetch: scopedFetch });
    },
    models: rows.map((row) => ({
      id: row.id,
      name: row.label,
      api: row.transport,
      baseUrl: row.transport === "openai-responses" ? `${gateway}/v1` : gateway,
      reasoning: false,
      input: ["text", "image"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      contextWindow: 200000,
      maxTokens: 16384,
      compat: { statefulResponses: false },
    })),
  });
}
