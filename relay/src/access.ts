//! Хто може користуватися воркером і скільки на добу: лише змінні `wrangler.jsonc`, без зміни коду.

/**
 * `owner` — без добових меж: пристрій з `ALLOWED_DEVICES` або власний воркер без переліку;
 * `shared` — будь-хто на спільному сервері, з межами; `paused` — спільний сервер вимкнено;
 * `denied` — чужий пристрій на власному воркері.
 */
export type Tier = "owner" | "shared" | "paused" | "denied";

export function tier(env: Env, device: string): Tier {
  const allowed = list(env.ALLOWED_DEVICES);
  if (allowed.includes(device)) return "owner";
  switch (String(env.SHARED ?? "").trim().toLowerCase()) {
    case "":
      return allowed.length > 0 ? "denied" : "owner";
    case "on":
      return "shared";
    default:
      // `off`, а також описка: краще зупинитись, ніж відкритися всім.
      return "paused";
  }
}

export const list = (text: string | undefined) => (text ?? "").split(",").map((s) => s.trim()).filter(Boolean);

/** Витрати за добу (UTC). `seconds` — скільки тривали виклики: за цей час платить Durable Object. */
export interface Usage {
  requests: number;
  uploads: number;
  mb: number;
  seconds: number;
}

/** `"requests=2000 uploads=100"` → межі. Чого не названо — без межі. */
export function budget(text: string | undefined): Usage {
  const out: Usage = { requests: Infinity, uploads: Infinity, mb: Infinity, seconds: Infinity };
  for (const [, key, value] of (text ?? "").matchAll(/(requests|uploads|mb|seconds)=(\d+)/g)) {
    out[key as keyof Usage] = Number(value);
  }
  return out;
}

export const within = (used: Usage, limit: Usage) =>
  (Object.keys(limit) as (keyof Usage)[]).every((key) => used[key] <= limit[key]);

export const today = () => new Date().toISOString().slice(0, 10);

/** Чому спільний сервер відмовляє; застосунок читає це з `x-slicenv-reason`. */
export type Refusal = "paused" | "busy" | "device-limit";

export const MINUTE = 60_000;
export const CODE_MS = 5 * MINUTE;
export const HUB = {
  /** Чинних кодів водночас. */
  codes: 5000,
  windowMs: 10 * MINUTE,
  /**
   * Хибних кодів за вікно: на одну спробу входу, на адресу й на мережу IPv6 /48. Спільної для всіх межі
   * немає навмисно: нею один зловмисник закривав би вхід усім, а вгаданий код дає лише запит у Slicenv.
   */
  perAttempt: 5,
  perIp: 10,
  perNet: 50,
  /** Нових пристроїв: з адреси й мережі — на добу, разом — на годину, щоб заповнена межа швидко минала. */
  newPerIp: 30,
  newPerNet: 60,
  newTotal: 500,
  /** Входів через Google за вікно: сторінок з адреси й мережі, початих — одним пристроєм. */
  enterPerIp: 20,
  enterPerNet: 60,
  enterPerDevice: 10,
} as const;
