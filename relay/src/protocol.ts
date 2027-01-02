//! Кадри WebSocket між Durable Object і Slicenv. Той самий перелік — у crates/mcp/src/relay.rs.
//!
//! Текстові кадри — JSON нижче. Двійкові (лише до застосунку) — шматок файлу:
//! 4 байти номера передачі (little-endian) + дані.

import type { Refusal } from "./access";

/** Версія протоколу в заголовку `x-slicenv-protocol`. */
export const PROTOCOL = "1";

export type ToApp =
  /** HTTP-запит MCP: тіло — один JSON-RPC, `headers` — лише `mcp-*`. */
  /** `grant` — який дозвіл OAuth звертається; без нього — токен клієнта власного воркера. */
  /** `computer` — назва цього комп’ютера в групі: застосунок дописує її до результату інструмента. */
  | { t: "req"; id: number; session: string; headers: Record<string, string>; body: string; grant?: string; computer?: string }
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
  /** Усі чинні дозволи пристрою, разом із дозволами комп’ютерів, до яких його приєднано. */
  | { t: "grants"; ids: string[] }
  // Далі — лише для застосунку, що назвав `computers` у `hello`.
  /**
   * Claude, підключений до комп’ютера `name`, просить доступ і до цього: у чаті назвали його код.
   * Відповідь запізнилася — теж `auth_gone`.
   */
  | { t: "join_request"; id: string; name: string; number: number; expires_in: number }
  /**
   * Комп’ютери, приєднані до цього, і ті, до яких приєднано цей. Усі назви — як у чаті: `name` — цього комп’ютера,
   * `label` — його ж у чаті того комп’ютера. `online: null` — невідомо. `bonds` — зв’язки з комп’ютером, по одному на чат.
   */
  | {
      t: "computers";
      name: string;
      members: { device: string; name: string; online: boolean | null; bonds: string[] }[];
      homes: { grant: string; name: string; label: string }[];
    }
  // Далі — вхід через Google (docs/ACCOUNT.md), лише для застосунку, що назвав `account` у `hello`, і лише коли вхід
  // налаштовано. Перший такий кадр — `account` після `hello`: з нього застосунок і дізнається, що вхід є.
  /** `computers` — інші комп’ютери акаунта; `null` — переліку не питали. */
  | { t: "account"; signed_in: boolean; computers: AccountComputer[] | null }
  /** Вхід почато: браузеру відкрити `/account/start?login=…` цього сервера. `state` — той, що назвав застосунок. */
  | { t: "account_login"; state: string; login: string; expires_in: number }
  | { t: "account_failed"; act: AccountAct; why: AccountWhy }
  /** Відповідь на `account_add`; `why: null` — комп’ютер додано. */
  | { t: "account_added"; grant: string; why: AddWhy | null }
  /** Перелік змінився: перепитати, якщо він на екрані. */
  | { t: "account_changed" };

export type AccountAct = "login" | "list" | "leave" | "delete";
/** `expired` — код хибний, чужий чи застарів; `full` — в акаунті немає місця; решта — `Refusal` або `failed`. */
export type AccountWhy = "expired" | "full" | "limited" | "failed" | Refusal;
/** `gone` — того входу Claude вже немає; `full` — місця там немає; `homes` — цей комп’ютер додано до найбільшої кількості. */
export type AddWhy = "already" | "gone" | "full" | "homes" | "limited" | "failed" | Refusal;
export interface AccountComputer {
  device: string;
  name: string;
  /** Входи Claude на ньому, по одному на підключення; `null` — той об’єкт не відповів. */
  logins: { id: string; client: string; host: string; state: "free" | "added" | "full" }[] | null;
}

export type FromApp =
  /** Готові відповіді на час, коли застосунок не підключено. */
  /** `computers` — застосунок уміє приєднання; `name` — назва цього комп’ютера. */
  /** `account` — застосунок уміє вхід через Google. */
  | { t: "hello"; offline: Record<string, unknown>; computers?: boolean; name?: string; account?: boolean }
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
  | { t: "revoke"; ids: string[] }
  /** Відповідь на `join_request`; `grant` — як в `auth_reply`. */
  | { t: "join_reply"; id: string; grant: string | null }
  /** Прибрати приєднаний комп’ютер. Підтвердження — `computers` без цих зв’язків, хоч би їх уже й не було. */
  | { t: "remove"; bonds: string[] }
  | { t: "name"; name: string }
  /** `port` — де застосунок чекає на `http://127.0.0.1:<port>/account`; `challenge` — PKCE S256. */
  | { t: "account_begin"; challenge: string; state: string; port: number }
  | { t: "account_finish"; code: string; verifier: string }
  | { t: "account_list" }
  /** Додати цей комп’ютер до входу Claude `login` на комп’ютері `device`; `grant` — як в `auth_reply`. */
  | { t: "account_add"; device: string; login: string; grant: string }
  | { t: "account_leave" }
  | { t: "account_delete" };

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
  /** Викликів `add_computer`: коди ще й рахує `Hub`. */
  addRate: 5,
  /** Входів через Google, переліків та інших дій з акаунтом. */
  signInRate: 5,
  accountRate: 40,
  /** Комп’ютерів в одному підключенні Claude, разом із головним. */
  computers: 5,
  /** До скількох підключень Claude приєднано один комп’ютер. */
  homes: 10,
} as const;

export const TIMES = {
  /** Застосунок мусить підтвердити отримання: інакше зв’язок мертвий, хоч сокет ще відкритий. */
  ackMs: 10_000,
  /** Довше чекати на заголовок відповіді не варто: відкриваємо SSE самі. */
  headMs: 15_000,
  /** workerd помічає, що клієнт пішов, лише під час запису: пінг визначає, як швидко зупиниться нарізка. */
  pingMs: 5_000,
  /** Відповідь іншого об’єкта на коротке запитання. Мовчить — стан невідомий. */
  peerMs: 3_000,
  /** Початок відповіді на пересланий виклик: той об’єкт сам чекає застосунок `ackMs` і `headMs`. */
  forwardMs: 40_000,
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
