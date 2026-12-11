import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Model, Plugin, Provider, Skill } from "@opencode/plugin";
import { aliases } from "../omp/feed";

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
    const hooks = [];
    for (const event of ["model.request", "http.request"]) {
      hooks.push(await ctx.session.hook(event, (input) => {
        const headers = event === "http.request" ? input.request.headers : input.headers;
        const remove = (key) => {
          if (headers instanceof Headers) headers.delete(key);
          else for (const name of Object.keys(headers)) if (name.toLowerCase() === key) delete headers[name];
        };
        const set = (key, value) => {
          remove(key);
          if (headers instanceof Headers) headers.set(key, value);
          else headers[key] = value;
        };
        set("x-meridian-agent", "opencode");
        if (input.kind === "title" || input.kind === "generate" || input.agent === "title" || input.agent === "summary") {
          for (const key of ["x-opencode-session", "x-session-affinity", "x-session-id", "session-id", "session_id"]) remove(key);
          set("x-meridian-source", `subagent-${input.kind || input.agent}`);
        } else {
          set("x-opencode-session", String(input.sessionID));
          const existing = headers instanceof Headers ? headers.get("session-id") : Object.entries(headers).find(([key]) => key.toLowerCase() === "session-id")?.[1];
          if (!existing) set("session-id", String(input.sessionID));
        }
      }, { providerID: id }));
    }
    return async () => { await Promise.all(hooks.map((hook) => hook.dispose())); };
  },
});
