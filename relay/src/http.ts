const encoder = new TextEncoder();

export function fail(status: number, error: string, headers: Record<string, string> = {}): Response {
  if (status === 401) headers["www-authenticate"] = "Bearer";
  if (status === 429) headers["retry-after"] = "60";
  return Response.json({ error }, { status, headers: { "cache-control": "no-store", ...headers } });
}

/** SHA-256 секрету з `Authorization: Bearer …`; `null` — заголовка немає або він не такий. */
export async function bearerHash(request: Request): Promise<Uint8Array | null> {
  const secret = /^Bearer ([0-9a-f]{64})$/i.exec(request.headers.get("authorization") ?? "")?.[1];
  return secret ? new Uint8Array(await crypto.subtle.digest("SHA-256", encoder.encode(secret))) : null;
}

export function sameHash(a: Uint8Array, b: Uint8Array): boolean {
  return a.byteLength === b.byteLength && crypto.subtle.timingSafeEqual(a, b);
}

export function fromHex(hex: string): Uint8Array | null {
  if (!/^[0-9a-f]{64}$/.test(hex)) return null;
  return Uint8Array.from(hex.match(/../g) ?? [], (byte) => parseInt(byte, 16));
}

/** Тіло як текст, не більше `limit` байтів; `null` — завелике. */
export async function readText(request: Request, limit: number): Promise<string | null> {
  if (Number(request.headers.get("content-length") ?? 0) > limit) return null;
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
