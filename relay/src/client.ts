//! Хто просить доступ: метадані клієнта за його `client_id` (Client ID Metadata Document).
//!
//! Воркер звертається лише до доменів із `OAUTH_CLIENT_HOSTS`. Це водночас і захист від SSRF, і від
//! чужого застосунку, що назвався б Claude: реєстрації клієнтів (DCR) немає.
import { list } from "./access";
import type { Client } from "./grants";
import { readText } from "./http";

const FETCH_MS = 5000;
const MAX_BYTES = 16 * 1024;

export type Found = { client: Client; redirects: string[] };

function allowed(url: URL, hosts: string[]): boolean {
  if (url.username || url.password || url.hash) return false;
  if (url.protocol === "https:") return hosts.includes(url.host);
  // Локальна перевірка: лише коли 127.0.0.1 з портом явно вписано в перелік.
  return url.protocol === "http:" && url.hostname === "127.0.0.1" && hosts.includes(url.host);
}

const parse = (text: string) => (URL.canParse(text) ? new URL(text) : null);

/** `null` — клієнта не приймаємо; `"unavailable"` — його домен зараз не відповідає. */
export async function findClient(id: string, hosts: string): Promise<Found | null | "unavailable"> {
  const known = list(hosts);
  const url = parse(id);
  if (!url || url.href !== id || url.pathname === "/" || !allowed(url, known)) return null;
  let text: string | null;
  try {
    const reply = await fetch(id, {
      // Перенаправлення вивело б за межі переліку.
      redirect: "manual",
      headers: { accept: "application/json" },
      signal: AbortSignal.timeout(FETCH_MS),
      cf: { cacheEverything: true, cacheTtlByStatus: { "200-299": 3600, "300-599": 0 } },
    });
    if (reply.status !== 200) {
      await reply.body?.cancel();
      return "unavailable";
    }
    text = await readText(reply, MAX_BYTES);
  } catch {
    return "unavailable";
  }
  try {
    const doc = JSON.parse(text ?? "") as Record<string, unknown>;
    const redirects = doc["redirect_uris"];
    if (doc["client_id"] !== id || !Array.isArray(redirects)) return null;
    const name = typeof doc["client_name"] === "string" ? doc["client_name"].replace(/[^\p{L}\p{N} .()-]/gu, "").slice(0, 40).trim() : "";
    const usable = redirects.filter((r): r is string => {
      const to = typeof r === "string" ? parse(r) : null;
      return to !== null && (isLoopback(to) || allowed(to, known));
    });
    return { client: { id, host: url.host, name: name || url.host }, redirects: usable };
  } catch {
    return null;
  }
}

/** Програма на комп’ютері людини слухає на випадковому порту (RFC 8252). */
export const isLoopback = (url: URL) =>
  url.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname) && !url.username && !url.password && !url.hash;

/** Дослівний збіг; для адрес цього комп’ютера — без порту. */
export function redirectAllowed(asked: string, registered: string[]): boolean {
  if (registered.includes(asked)) return true;
  const url = parse(asked);
  if (!url || url.href !== asked || !isLoopback(url)) return false;
  return registered.some((text) => {
    const known = parse(text);
    return known !== null && isLoopback(known) && known.hostname === url.hostname &&
      known.pathname === url.pathname && known.search === url.search;
  });
}
