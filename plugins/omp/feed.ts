import { spawnSync } from "node:child_process";

type Transport = "anthropic-messages" | "openai-responses";
type Model = { id: string; label: string; transport: Transport };

function object(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function modelsFeed(executable: string, flag: "--catalog" | "--json") {
  const result = spawnSync(executable, ["aliases", flag], {
    encoding: "utf8", timeout: 5000, maxBuffer: 8 * 1024 * 1024,
  });
  // Versions before the catalog flag report the legacy usage and exit with code 1.
  if (flag === "--catalog" && result.status === 1 && result.stdout === ""
      && /^Error: "Usage: rproxy aliases \[--json \| defaults \[--dry-run\]\] \| alias set /.test(result.stderr)) {
    return undefined;
  }
  if (result.error || result.status !== 0) {
    const details = (result.error as NodeJS.ErrnoException | undefined)?.code === "ENOENT"
      ? "Put rproxy on PATH or configure rproxyExecutable."
      : `Run rproxy aliases ${flag} to inspect the error.`;
    throw new Error(`Cannot run ${executable} aliases ${flag}. ${details}`, { cause: result.error });
  }
  let data: unknown;
  try {
    data = JSON.parse(result.stdout);
  } catch {
    throw new Error("Invalid rproxy model feed JSON");
  }
  if (!object(data)) throw new Error("Invalid rproxy model feed");
  return data;
}

function gateway(value: unknown): string {
  if (typeof value !== "string") throw new Error("Invalid rproxy gateway");
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    throw new Error("Invalid rproxy gateway");
  }
  const loopback = url.hostname === "[::1]" || /^127(?:\.\d{1,3}){3}$/.test(url.hostname);
  if (url.protocol !== "http:" || !loopback || url.username || url.password
      || url.pathname !== "/" || url.search || url.hash) {
    throw new Error("Invalid rproxy gateway");
  }
  return url.origin;
}

function validModel(row: unknown, seen: Set<string>): row is Record<string, unknown> & Pick<Model, "id" | "label"> {
  if (!object(row) || typeof row.id !== "string" || !/^[A-Za-z0-9._-]{1,128}$/.test(row.id)
      || seen.has(row.id) || typeof row.label !== "string") {
    return false;
  }
  seen.add(row.id);
  return true;
}

function supportedTransport(value: unknown): value is Transport {
  return value === "anthropic-messages" || value === "openai-responses";
}

function catalogRows(data: Record<string, unknown>): Model[] {
  if (!Array.isArray(data.models)) throw new Error("Invalid rproxy catalog");
  const seen = new Set<string>();
  const rows: Model[] = [];
  for (const row of data.models) {
    if (!validModel(row, seen) || !object(row.capabilities)) throw new Error("Invalid rproxy catalog row");
    const transports = row.capabilities.transports;
    if (!Array.isArray(transports) || transports.length === 0
        || !transports.every((value) => typeof value === "string" && value.length > 0)) {
      throw new Error("Invalid rproxy catalog transports");
    }
    const transport = transports.find(supportedTransport);
    if (transport) rows.push({ id: row.id, label: row.label, transport });
  }
  return rows;
}

function validTarget(target: unknown): target is Record<string, unknown> {
  return object(target) && (target.provider === "meridian" || target.provider === "chatgpt")
    && typeof target.model === "string" && /^[\x21-\x7e]{1,256}$/.test(target.model)
    && (target.model !== "auto" || target.provider === "meridian");
}

function legacyRows(data: Record<string, unknown>): Model[] {
  if (data.schema_version !== 1 || !Array.isArray(data.aliases)) throw new Error("Invalid rproxy aliases feed");
  const seen = new Set<string>();
  const rows: Model[] = [];
  for (const row of data.aliases) {
    if (!validModel(row, seen)) throw new Error("Invalid rproxy alias row");
    if (row.status === "unmapped" && row.primary === null && row.fallback === null && row.transport === null) {
      continue;
    }
    if (row.status !== "mapped" || !validTarget(row.primary)
        || (row.fallback !== null && !validTarget(row.fallback))
        || (row.fallback && row.primary.provider === row.fallback.provider && row.primary.model === row.fallback.model)) {
      throw new Error("Invalid rproxy alias row");
    }
    const transport = row.primary.provider === "meridian" && (row.fallback === null || row.fallback.provider === "meridian")
      ? "anthropic-messages" : "openai-responses";
    if (row.transport !== transport) throw new Error("Invalid rproxy alias row");
    rows.push({ id: row.id, label: row.label, transport });
  }
  return rows;
}

export function aliases(executable = "rproxy") {
  const catalog = modelsFeed(executable, "--catalog");
  if (catalog) {
    if (catalog.schema_version === 1) return { gateway: gateway(catalog.gateway), rows: catalogRows(catalog) };
    if (typeof catalog.schema_version !== "number" || !Number.isSafeInteger(catalog.schema_version)
        || catalog.schema_version < 1) {
      throw new Error("Invalid rproxy catalog version");
    }
  }
  const legacy = modelsFeed(executable, "--json");
  if (!legacy) throw new Error("Missing rproxy aliases feed");
  return { gateway: gateway(legacy.gateway), rows: legacyRows(legacy) };
}
