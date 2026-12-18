export type RoutingProtocol = "messages" | "responses";
export type SessionLifecycle = "new" | "resume" | "fork";

export const routingHeaders = [
  "x-rproxy-client",
  "x-rproxy-session",
  "x-rproxy-session-state",
] as const;

export async function sessionHeaders(
  gateway: string,
  client: string,
  session: string,
  alias: string,
  protocol: RoutingProtocol,
  lifecycle: SessionLifecycle,
): Promise<Record<string, string>> {
  if (!/^[\x21-\x7e]{1,256}$/.test(session)) return {};

  const headers: Record<string, string> = {
    "x-rproxy-client": client,
    "x-rproxy-session": session,
  };
  const lookup = new URL("/internal/routes/binding", gateway);
  lookup.searchParams.set("alias", alias);
  lookup.searchParams.set("protocol", protocol);
  let state: unknown;
  try {
    const response = await fetch(lookup, {
      headers,
      cache: "no-store",
      redirect: "error",
      signal: AbortSignal.timeout(1000),
    });
    // The lookup does not exist on older gateways.
    if (response.status === 404) return headers;
    if (response.ok) state = (await response.json()).state;
  } catch {
    // The inference handler can still validate the binding if this read fails.
  }

  if (state === "unmanaged") return headers;
  if (state === "bound" || state === "conflict" || lifecycle === "resume") {
    headers["x-rproxy-session-state"] = "continue";
  } else if (lifecycle === "new") {
    headers["x-rproxy-session-state"] = "new";
  } else if (state !== "unbound") {
    // A verified fork with a normal unbound result has never bound this key.
    // For pending or unavailable proof, let the daemon settle the ambiguity.
    headers["x-rproxy-session-state"] = "continue";
  }
  return headers;
}
