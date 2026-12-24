//! Відповіді JSON-RPC, які релей дає сам, коли Slicenv недоступний.

export type RpcId = string | number;
export interface Rpc {
  id?: RpcId;
  method: string;
  params?: Record<string, unknown>;
}

const STATELESS = "2026-07-28";
const HANDSHAKE = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

export const OFFLINE =
  "Slicenv не підключено. Попросіть людину запустити Slicenv на комп’ютері й увімкнути Налаштування (Ctrl+,) → «Claude й інші AI» → " +
  "«Зв’язок із claude.ai», потім повторіть виклик. / Slicenv is not connected. Ask the user to start Slicenv on their " +
  "computer and turn on Settings (Ctrl+,) → “Claude and other AI” → “Connection to claude.ai”, then call the tool again.";
export const LOST =
  "Зв’язок зі Slicenv обірвався під час виклику, результат невідомий. Перевірте стан через project_summary і повторіть. / " +
  "The connection to Slicenv dropped during the call. Check project_summary, then retry.";
export const TIMEOUT =
  "Slicenv не встиг відповісти, виклик зупинено. / Slicenv did not answer in time, the call was stopped.";

export function parseRpc(text: string): Rpc | null {
  try {
    const value: unknown = JSON.parse(text);
    if (typeof value !== "object" || value === null || !("method" in value)) return null;
    const { method, id, params } = value as Record<string, unknown>;
    if (typeof method !== "string") return null;
    if (id !== undefined && typeof id !== "string" && typeof id !== "number") return null;
    return { method, id, params: typeof params === "object" ? (params as Record<string, unknown>) : undefined };
  } catch {
    return null;
  }
}

/** `offline` — відповіді, які застосунок надіслав під час останнього підключення. */
export function offlineReply(rpc: Rpc, version: string | null, offline: Record<string, unknown>, why: string): object {
  const stateless = version !== null && version >= STATELESS;
  const extra = stateless ? { resultType: "complete" } : {};
  const reply = (result: object) => ({ jsonrpc: "2.0", id: rpc.id, result: { ...result, ...extra } });
  const known = offline[rpc.method];
  switch (rpc.method) {
    case "ping":
      return reply({});
    case "initialize": {
      const asked = rpc.params?.["protocolVersion"];
      const protocolVersion = HANDSHAKE.find((v) => v === asked) ?? HANDSHAKE.at(-1);
      return reply({
        capabilities: { tools: {} },
        serverInfo: { name: "slicenv", version: "0" },
        ...(known as object | undefined),
        protocolVersion,
      });
    }
    case "tools/list":
      return reply({ tools: [], ...(known as object | undefined), ...(stateless ? { ttlMs: 0, cacheScope: "private" } : {}) });
    case "server/discover":
      if (known) return reply(known as object);
      break;
    case "tools/call":
      return reply({ content: [{ type: "text", text: why }], isError: true });
  }
  return { jsonrpc: "2.0", id: rpc.id, error: { code: -32000, message: why } };
}
