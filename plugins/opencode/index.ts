import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Model, Plugin, Provider, Skill } from "@opencode/plugin";
import { aliases } from "../omp/feed";
import { routingHeaders, sessionHeaders } from "../omp/session";

const codingHeaders = ["x-opencode-session", "x-session-affinity", "x-session-id", "session-id", "session_id"];

export default Plugin.define({
  id: "rproxy",
  async setup(ctx) {
    const { gateway, rows } = aliases(ctx.options?.rproxyExecutable || "rproxy");
    if (!rows.length) console.warn("rproxy has no mapped aliases. Run rproxy provider connect to set one up.");
    const id = Provider.ID.make("rproxy");
    await ctx.provider.transform((editor) => {
      const models = rows.map((row) => {
        const model = Model.Info.default(id, Model.ID.make(row.id));
        return {
          ...model, name: row.label,
          package: row.transport === "openai-responses"
            ? "@opencode/ai/providers/openai-compatible/responses"
            : "@opencode/ai/providers/anthropic-compatible",
          options: row.transport === "openai-responses" ? { store: false } : {},
          capabilities: { ...model.capabilities, tools: true },
        };
      });
      editor.add({
        info: {
          ...Provider.Info.empty(id), name: "rproxy", activation: "enabled",
          package: "@opencode/ai/providers/anthropic-compatible",
          settings: { baseURL: `${gateway}/v1`, apiKey: "local-placeholder" },
        },
        models,
      });
    });
    const path = new URL("../omp/skills/rproxy/SKILL.md", import.meta.url);
    await ctx.skill.transform((editor) => editor.add({
      id: Skill.ID.make("rproxy"), name: Skill.Name.make("rproxy"),
      description: "Inspect and configure rproxy aliases and providers.",
      path: Skill.Info.fields.path.make(fileURLToPath(path)), content: readFileSync(path, "utf8"),
    }));
    const firstPrompts = new Set<string>();
    const hooks = [
      await ctx.session.hook("prompt", async ({ sessionID }) => {
        firstPrompts.delete(sessionID);
        try {
          const session = await ctx.session.get({ sessionID });
          if (session.parentID || session.fork || session.time.busy || session.time.idle) return;
          const history = await ctx.session.context({ sessionID });
          if (history.length !== 0) return;
          // Cancelled admissions may never reach the provider hook.
          if (firstPrompts.size >= 256) firstPrompts.delete(firstPrompts.values().next().value!);
          firstPrompts.add(sessionID);
        } catch {
          // A prompt without verifiable history cannot open a route binding.
        }
      }),
      await ctx.session.hook("context", ({ sessionID, model, messages }) => {
        if (model.providerID !== id || messages.length !== 1 || messages[0].role !== "user") {
          firstPrompts.delete(sessionID);
        }
      }),
      await ctx.session.hook("retry", (event) => {
        if (event.error.status === 409) event.decision = { retry: false };
      }, { providerID: id }),
      await ctx.session.hook("model.request", (event) => {
        const headers = event.headers;
        headers["x-meridian-agent"] = "opencode";
        for (const key of Object.keys(headers)) {
          const lower = key.toLowerCase();
          if (routingHeaders.some((header) => header === lower)
              || (event.kind !== "primary" && codingHeaders.includes(lower))) {
            delete headers[key];
          }
        }
        if (event.kind === "primary") {
          headers["x-opencode-session"] = event.sessionID;
          if (!Object.keys(headers).some((key) => key.toLowerCase() === "session-id")) {
            headers["session-id"] = event.sessionID;
          }
        } else {
          headers["x-meridian-source"] = `subagent-${event.kind}`;
        }
      }, { providerID: id }),
      await ctx.session.hook("http.request", async ({ request, sessionID, model, kind }) => {
        const url = new URL(request.url);
        if (url.origin !== gateway || request.method !== "POST") return;
        const protocol = url.pathname === "/v1/messages" ? "messages"
          : url.pathname === "/v1/responses" ? "responses" : undefined;
        if (!protocol) return;

        const headers = request.headers;
        headers.set("x-meridian-agent", "opencode");
        for (const header of routingHeaders) headers.delete(header);
        if (kind !== "primary") {
          for (const header of codingHeaders) headers.delete(header);
          headers.set("x-meridian-source", `subagent-${kind}`);
          return;
        }

        if (headers.get("x-meridian-source")?.startsWith("subagent-")) {
          headers.delete("x-meridian-source");
        }
        headers.set("x-opencode-session", sessionID);
        if (!headers.has("session-id")) headers.set("session-id", sessionID);
        const session = await ctx.session.get({ sessionID }).catch(() => {
          throw new Error("OpenCode could not read this session. Retry the request.");
        });
        if (session.parentID) {
          // A child keeps its own legacy Go identity without opening a primary binding.
          headers.set("session-id", sessionID);
          return;
        }
        const lifecycle = session.fork ? "fork" : firstPrompts.has(sessionID) ? "new" : "resume";
        const metadata = await sessionHeaders(gateway, "opencode", sessionID, model.id, protocol, lifecycle);
        for (const [key, value] of Object.entries(metadata)) headers.set(key, value);
      }, { providerID: id }),
    ];
    return async () => { await Promise.all(hooks.map((hook) => hook.dispose())); };
  },
});
