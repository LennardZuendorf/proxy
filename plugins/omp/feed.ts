import { execFileSync } from "node:child_process";

function validTarget(target: any): boolean {
  return target && ["meridian", "chatgpt"].includes(target.provider)
    && typeof target.model === "string" && /^[\x21-\x7e]{1,256}$/.test(target.model)
    && (target.model !== "auto" || target.provider === "meridian");
}

export function aliases(executable = "rproxy") {
  let raw: string;
  try {
    raw = execFileSync(executable, ["aliases", "--json"], { encoding: "utf8", timeout: 5000, maxBuffer: 1024 * 1024 });
  } catch (error) {
    throw new Error(`Cannot run ${executable} aliases --json. Put rproxy on PATH or configure rproxyExecutable.`, { cause: error });
  }
  const data = JSON.parse(raw);
  const url = new URL(data.gateway);
  if (data.schema_version !== 1 || url.protocol !== "http:" || !(url.hostname === "[::1]" || /^127(?:\.\d{1,3}){3}$/.test(url.hostname)) || url.username || url.password || url.pathname !== "/" || url.search || url.hash || !Array.isArray(data.aliases)) throw new Error("Invalid rproxy aliases feed");
  const seen = new Set<string>();
  for (const row of data.aliases) {
    const targetsValid = row?.status === "unmapped"
      ? row.primary === null && row.fallback === null && row.transport === null
      : row?.status === "mapped" && validTarget(row.primary)
        && (row.fallback === null || validTarget(row.fallback))
        && !(row.fallback && row.primary.provider === row.fallback.provider && row.primary.model === row.fallback.model)
        && row.transport === (row.primary.provider === "meridian" && (row.fallback === null || row.fallback.provider === "meridian") ? "anthropic-messages" : "openai-responses");
    if (!row || typeof row.id !== "string" || !/^[A-Za-z0-9._-]{1,128}$/.test(row.id) || seen.has(row.id) || typeof row.label !== "string" || !targetsValid) throw new Error("Invalid rproxy alias row");
    seen.add(row.id);
  }
  return { gateway: url.origin, rows: data.aliases.filter((row: any) => row.status === "mapped") };
}
