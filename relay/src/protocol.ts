//! Кадри WebSocket між Durable Object і Slicenv. Той самий перелік — у crates/mcp/src/relay.rs.
//!
//! Текстові кадри — JSON нижче. Двійкові (лише до застосунку) — шматок файлу:
//! 4 байти номера передачі (little-endian) + дані.

/** Версія протоколу в заголовку `x-slicenv-protocol`. */
export const PROTOCOL = "1";

export type ToApp =
  /** HTTP-запит MCP: тіло — один JSON-RPC, `headers` — лише `mcp-*`. */
  /** `grant` — який дозвіл OAuth звертається; без нього — токен клієнта власного воркера. */
  | { t: "req"; id: number; session: string; headers: Record<string, string>; body: string; grant?: string }
  /** Клієнт пішов або час вийшов: зупинити роботу. */
  | { t: "cancel"; id: number }
  | { t: "up_begin"; id: number; key: string; size: number | null }
  | { t: "up_end"; id: number }
  | { t: "up_abort"; id: number }
  // Далі — лише для застосунку, що підключився з `x-slicenv-mode: oauth`.
  /** Хеш коду прийнято; `expires_in` — секунди. `null` — ні, спробувати пізніше. */
  | { t: "code"; hash: string; expires_in: number | null }
  /** Хтось увів код: спитати людину. Те саме число — на сторінці входу. */
  | {
      t: "auth_request";
      id: string;
      client: string;
      host: string;
      redirect: string;
      country: string;
      number: number;
      expires_in: number;
    }
  /** Відповідь запізнилася: входу вже немає. */
  | { t: "auth_gone"; id: string }
  /** Усі чинні дозволи пристрою. */
  | { t: "grants"; ids: string[] };

export type FromApp =
  /** Готові відповіді на час, коли застосунок не підключено. */
  | { t: "hello"; offline: Record<string, unknown> }
  | { t: "ack"; id: number }
  | { t: "head"; id: number; status: number; type: string }
  | { t: "data"; id: number; text: string }
  | { t: "end"; id: number }
  | { t: "up_ready"; id: number }
  /** Скільки байтів передачі вже на диску: рухає вікно. */
  | { t: "up_ack"; id: number; bytes: number }
  | { t: "up_done"; id: number; result: Record<string, unknown> }
  | { t: "up_fail"; id: number; status: number; error: string }
  /** SHA-256 коду, який показує застосунок; `null` — код більше не потрібен. */
  | { t: "code"; hash: string | null }
  /** `grant` — ідентифікатор нового дозволу, який вигадав застосунок; `null` — відмова. */
  | { t: "auth_reply"; id: string; grant: string | null }
  | { t: "revoke"; ids: string[] };

export const MB = 1024 * 1024;
export const LIMITS = {
  /** Файл моделі. */
  uploadBytes: 30 * MB,
  chunkBytes: 256 * 1024,
  /** Стільки байтів може бути в дорозі без підтвердження застосунку (протитиск). */
  windowBytes: MB,
  /** Тіло запиту MCP: файлів у ньому не буває. */
  requestBytes: 256 * 1024,
  responseBytes: 4 * MB,
  requests: 8,
  /** Сповіщення рахуються окремо: скасування має пройти й тоді, коли всі місця зайняті. */
  notifications: 8,
  uploads: 2,
  /** На хвилину. */
  requestRate: 240,
  uploadRate: 40,
  failedAuthRate: 30,
  /** Вигадані ключі завантаження: своєї межі, щоб не займати `uploadRate` справжніх. */
  badKeyRate: 30,
  /** Нових кодів для входу. */
  codeRate: 6,
} as const;

export const TIMES = {
  /** Застосунок мусить підтвердити отримання: інакше зв’язок мертвий, хоч сокет ще відкритий. */
  ackMs: 10_000,
  /** Довше чекати на заголовок відповіді не варто: відкриваємо SSE самі. */
  headMs: 15_000,
  /** workerd помічає, що клієнт пішов, лише під час запису: пінг визначає, як швидко зупиниться нарізка. */
  pingMs: 5_000,
  /** Claude чекає інструмент 240 с. */
  requestMs: 230_000,
  uploadIdleMs: 60_000,
  uploadFinishMs: 60_000,
  /** Пристрій спільного сервера, що стільки не підключався, забувається разом із дозволами. */
  abandonedMs: 90 * 24 * 3600_000,
} as const;

/** Застосунок, якого замінило нове підключення: сам не перепідключається. */
export const CLOSE_REPLACED = 4001;
/** Застосунок не відповідає або порушив протокол: перепідключитися. */
export const CLOSE_RETRY = 4002;
