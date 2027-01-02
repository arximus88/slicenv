import type { Refusal } from "./access";
import { REFUSED } from "./rpc";

const encoder = new TextEncoder();

export function fail(status: number, error: string, headers: Record<string, string> = {}): Response {
  if (status === 401) headers["www-authenticate"] ??= "Bearer";
  if (status === 429) headers["retry-after"] = "60";
  return Response.json({ error }, { status, headers: { "cache-control": "no-store", ...headers } });
}

/** Відмова спільного сервера: застосунок упізнає її за заголовком. */
export const refuse = (reason: Refusal) => fail(reason === "device-limit" ? 429 : 503, REFUSED[reason], { "x-slicenv-reason": reason });

/** SHA-256 секрету з `Authorization: Bearer …`; `null` — заголовка немає або він не такий. */
export async function bearerHash(request: Request): Promise<Uint8Array | null> {
  const secret = /^Bearer ([0-9a-f]{64})$/i.exec(request.headers.get("authorization") ?? "")?.[1];
  return secret ? sha256(secret) : null;
}

export async function sha256(text: string): Promise<Uint8Array> {
  return new Uint8Array(await crypto.subtle.digest("SHA-256", encoder.encode(text)));
}

export const toHex = (bytes: Uint8Array) => Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
export const randomHex = (bytes: number) => toHex(crypto.getRandomValues(new Uint8Array(bytes)));

export function sameHash(a: Uint8Array, b: Uint8Array): boolean {
  return a.byteLength === b.byteLength && crypto.subtle.timingSafeEqual(a, b);
}

/** Без доповнення, як у PKCE. */
export const base64url = (bytes: Uint8Array) =>
  btoa(String.fromCharCode(...bytes)).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");

/** `content-length` запиту: `null` — не заявлено, `undefined` — некоректний (`-1`, `1.5`, `1e9`). */
export function declaredLength(request: Request | Response): number | null | undefined {
  const text = request.headers.get("content-length");
  if (text === null) return null;
  return /^\d{1,15}$/.test(text) ? Number(text) : undefined;
}

/**
 * Чи видав цей ключ завантаження застосунок: друга половина — печатка першої, зроблена з хешу токена
 * клієнта (`seal` у crates/mcp/src/uploads.rs). Вигадані ключі відпадають тут, без запиту до застосунку.
 */
export async function sealed(key: string, client: Uint8Array): Promise<boolean> {
  const bytes = fromHex(key);
  if (!bytes) return false;
  const prefix = encoder.encode("slicenv-upload");
  const input = new Uint8Array(prefix.length + 48);
  input.set(prefix);
  input.set(client, prefix.length);
  input.set(bytes.subarray(0, 16), prefix.length + 32);
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", input));
  return sameHash(hash.slice(0, 16), bytes.slice(16));
}

export function fromHex(hex: string): Uint8Array | null {
  if (!/^[0-9a-f]{64}$/.test(hex)) return null;
  return Uint8Array.from(hex.match(/../g) ?? [], (byte) => parseInt(byte, 16));
}

/** Тіло як текст, не більше `limit` байтів; `null` — завелике. */
export async function readText(request: Request | Response, limit: number): Promise<string | null> {
  if ((declaredLength(request) ?? 0) > limit) return null;
  if (!request.body) return "";
  const decoder = new TextDecoder();
  let text = "";
  let size = 0;
  for await (const chunk of request.body) {
    size += chunk.byteLength;
    if (size > limit) return null;
    text += decoder.decode(chunk, { stream: true });
  }
  return text + decoder.decode();
}

/** Лічильник на хвилину. Живе в пам’яті: після присипляння об’єкта починається з нуля. */
export class Rate {
  #start = 0;
  #count = 0;
  constructor(readonly limit: number) {}

  hit(): boolean {
    const now = Date.now();
    if (now - this.#start >= 60_000) {
      this.#start = now;
      this.#count = 0;
    }
    return ++this.#count <= this.limit;
  }
}

/** Обіцянка, яку завершують ззовні; `within` — `null`, якщо не встигла. */
export class Signal<T> {
  readonly promise: Promise<T>;
  resolve!: (value: T) => void;
  constructor() {
    this.promise = new Promise((resolve) => (this.resolve = resolve));
  }

  async within(ms: number): Promise<T | null> {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const late = new Promise<null>((resolve) => (timer = setTimeout(resolve, ms, null)));
    try {
      return await Promise.race([this.promise, late]);
    } finally {
      clearTimeout(timer);
    }
  }
}
