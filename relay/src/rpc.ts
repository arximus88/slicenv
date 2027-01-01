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
  "Slicenv не підключено. Попросіть людину запустити Slicenv на комп’ютері й увімкнути Налаштування (Ctrl+,) → «Claude і MCP» → " +
  "«Claude 3D Builds», потім повторіть виклик. / Slicenv is not connected. Ask the user to start Slicenv on their " +
  "computer and turn on Settings (Ctrl+,) → “Claude and MCP” → “Claude 3D Builds”, then call the tool again.";
export const LOST =
  "Зв’язок зі Slicenv обірвався під час виклику, результат невідомий. Перевірте стан через project_summary і повторіть. / " +
  "The connection to Slicenv dropped during the call. Check project_summary, then retry.";
export const TIMEOUT =
  "Slicenv не встиг відповісти, виклик зупинено. / Slicenv did not answer in time, the call was stopped.";
export const REVOKED = "Людина відключила Claude у Slicenv. / The user disconnected Claude in Slicenv.";
/** Відмови спільного сервера: що сталося й коли минеться. */
export const REFUSED = {
  paused:
    "Спільний сервер Slicenv призупинив той, хто ним керує. Спробуйте пізніше; Slicenv на комп’ютері працює й без нього. / " +
    "The shared Slicenv server is paused by its operator. Try again later; Slicenv on the computer works without it.",
  busy:
    "Спільний сервер Slicenv вичерпав денну межу. Він запрацює після 00:00 UTC. / " +
    "The shared Slicenv server has used up its limit for today. It works again after 00:00 UTC.",
  "device-limit":
    "Цей Slicenv вичерпав свою денну межу на спільному сервері. Вона оновиться о 00:00 UTC. / " +
    "This Slicenv has used up its daily limit on the shared server. It resets at 00:00 UTC.",
} as const;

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

/**
 * `offline` — відповіді, які застосунок надіслав під час останнього підключення. `computer` — рядок про
 * комп’ютер, якого стосується відмова, коли їх кілька.
 */
export function offlineReply(rpc: Rpc, version: string | null, offline: Record<string, unknown>, why: string, computer?: string): object {
  const stateless = isStateless(version);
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
      return reply({ content: [why, ...(computer ? [computer] : [])].map((text) => ({ type: "text", text })), isError: true });
  }
  return { jsonrpc: "2.0", id: rpc.id, error: { code: -32000, message: why } };
}

export const isStateless = (version: string | null) => version !== null && version >= STATELESS;

/** Успішний результат інструмента, який виконує сам сервер. */
export function textReply(rpc: Rpc, version: string | null, text: string, structuredContent?: object): object {
  const reply = offlineReply(rpc, version, {}, text) as { result: object };
  return { ...reply, result: { ...reply.result, isError: false, ...(structuredContent && { structuredContent }) } };
}
