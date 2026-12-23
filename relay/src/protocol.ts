//! Кадри WebSocket між Durable Object і Slicenv. Той самий перелік — у crates/mcp/src/relay.rs.
//!
//! Текстові кадри — JSON нижче. Двійкові (лише до застосунку) — шматок файлу:
//! 4 байти номера передачі (little-endian) + дані.

/** Версія протоколу в заголовку `x-slicenv-protocol`. */
export const PROTOCOL = "1";

export type ToApp =
  /** HTTP-запит MCP: тіло — один JSON-RPC, `headers` — лише `mcp-*`. */
  | { t: "req"; id: number; session: string; headers: Record<string, string>; body: string }
  /** Клієнт пішов або час вийшов: зупинити роботу. */
  | { t: "cancel"; id: number }
  | { t: "up_begin"; id: number; key: string; size: number | null }
  | { t: "up_end"; id: number }
  | { t: "up_abort"; id: number };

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
  | { t: "up_fail"; id: number; status: number; error: string };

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
  requestRate: 120,
  uploadRate: 20,
  failedAuthRate: 30,
  /** Вигадані ключі завантаження: своєї межі, щоб не займати `uploadRate` справжніх. */
  badKeyRate: 30,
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
} as const;

/** Застосунок, якого замінило нове підключення: сам не перепідключається. */
export const CLOSE_REPLACED = 4001;
/** Застосунок не відповідає або порушив протокол: перепідключитися. */
export const CLOSE_RETRY = 4002;
