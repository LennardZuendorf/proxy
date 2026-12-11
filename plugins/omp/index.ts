import { readFileSync } from "node:fs";
import { aliases } from "./feed";

export default function rproxy(pi: any) {
  let executable = "rproxy";
  try {
    executable = JSON.parse(readFileSync(new URL("./rproxy-install.json", import.meta.url), "utf8")).rproxyExecutable || executable;
  } catch (error: any) {
    if (error.code !== "ENOENT") throw error;
  }
  const { gateway, rows } = aliases(executable);
  if (!rows.length) console.warn("rproxy has no mapped aliases. Run rproxy provider connect to set one up.");
  pi.registerProvider("rproxy", {
    name: "rproxy",
    apiKey: "rproxy",
    api: "anthropic-messages",
    baseUrl: gateway,
    headers: { "x-meridian-agent": "pi" },
    models: rows.map((row: any) => ({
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
