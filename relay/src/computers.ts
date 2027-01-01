//! Кілька комп’ютерів в одному конекторі Claude (docs/RELAY.md, «Кілька комп’ютерів»).
//!
//! «Головний» — пристрій, чий id вшито в токен Claude; до нього приєднують інші. Головний пам’ятає
//! учасників, приєднаний — свої «домівки». Доступ дає лише запис приєднаного: головний без нього
//! нічого не доб’ється, а зайвий запис на будь-якому боці прибирається, щойно це помічено.
//!
//! Тут — записи й тексти для чату; пересилання — у `device.ts`.
import { randomHex } from "./http";
import { LIMITS } from "./protocol";

export interface Member {
  device: string;
  /** Дозвіл, який вигадав застосунок приєднаного комп’ютера. */
  grant: string;
  name: string;
}
export interface Home {
  home: string;
  grant: string;
  name: string;
}
/** На головному: хтось увів його код, людина ще не відповіла. */
export interface Asking extends Member {
  id: string;
  number: number;
  expires: number;
}
/** На приєднуваному: чекає відповіді головного. */
export interface Wanted {
  home: string;
  grant: string;
  number: number;
  expires: number;
}

/** Чому не приєднано; слова до цього — в застосунку. */
export type Refused = "offline" | "outdated" | "already" | "full";
/** Що приєднаний комп’ютер каже головному про себе. */
export interface Status {
  name: string;
  online: boolean;
  /** Готові відповіді, як їх зберіг `hello`. */
  offline: string;
}
/** Комп’ютер групи так, як його бачить чат. `member` немає в самого головного. */
export interface Computer {
  name: string;
  member?: Member;
}

const JOIN_MS = 5 * 60_000;

/** Назва — чужий текст: один рядок без керівних і невидимих символів, до 40 знаків. */
export function cleanName(value: unknown): string {
  const text = typeof value === "string" ? value.slice(0, 1000).normalize("NFC") : "";
  const plain = text.replace(/\s+/gu, " ").replace(/\p{C}/gu, "").trim();
  return [...plain].slice(0, 40).join("").trim() || "Slicenv";
}

const fold = (name: string) => name.trim().normalize("NFC").toLowerCase();

export class Computers {
  constructor(readonly kv: SyncKvStorage) {}

  get name(): string {
    return this.kv.get<string>("name") ?? "Slicenv";
  }

  /** `true` — назва інша, ніж була. */
  rename(value: unknown): boolean {
    const name = cleanName(value);
    if (this.kv.get("name") === name) return false;
    this.kv.put("name", name);
    return true;
  }

  /** Чи вміє застосунок приєднання: він каже це в `hello`. */
  get capable(): boolean {
    return this.kv.get<boolean>("computers") === true;
  }
  set capable(value: boolean) {
    if (value !== this.capable) this.kv.put("computers", value);
  }

  // ---------- головний ----------

  members(): Member[] {
    return this.kv.get<Member[]>("members") ?? [];
  }

  /**
   * Учасники колись були: Claude міг запам’ятати перелік інструментів з аргументом `computer`, тож
   * і після відключення останнього він не має ламати виклик.
   */
  get grouped(): boolean {
    return this.kv.get<boolean>("grouped") === true;
  }

  add({ device, grant, name }: Member): void {
    this.kv.put("members", [...this.members().filter((m) => m.device !== device), { device, grant, name: cleanName(name) }]);
    this.kv.put("grouped", true);
  }

  /** З `grant` — лише той самий запис: комп’ютер могли вже приєднати наново. */
  remove(device: string, grant?: string): Member | undefined {
    const members = this.members();
    const found = members.find((m) => m.device === device && (grant === undefined || m.grant === grant));
    if (found) this.kv.put("members", members.filter((m) => m !== found));
    return found;
  }

  /** `false` — такого учасника немає. */
  renameMember(device: string, grant: string, name: string): boolean {
    const members = this.members();
    const found = members.find((m) => m.device === device && m.grant === grant);
    if (found && found.name !== name) {
      found.name = name;
      this.kv.put("members", members);
    }
    return found !== undefined;
  }

  /** Починає запит; `known` — дозвіл, який приєднуваний комп’ютер уже має на цей. */
  ask(from: Member, known: string | null): Asking | Refused {
    const members = this.members();
    if (known !== null && members.some((m) => m.device === from.device && m.grant === known)) return "already";
    if (members.filter((m) => m.device !== from.device).length >= LIMITS.computers - 1) return "full";
    const number = 10 + (crypto.getRandomValues(new Uint32Array(1))[0]! % 90);
    const asking: Asking = { ...from, name: cleanName(from.name), id: randomHex(16), number, expires: Date.now() + JOIN_MS };
    this.kv.put("asking", asking);
    return asking;
  }

  asking(): Asking | null {
    const asking = this.kv.get<Asking>("asking");
    return asking && asking.expires > Date.now() ? asking : null;
  }

  stopAsking(): void {
    this.kv.delete("asking");
  }

  /** Сам головний і учасники; однакові назви розрізняє номер. */
  list(): Computer[] {
    const taken = new Set<string>();
    const unique = (name: string) => {
      let text = name;
      for (let n = 2; taken.has(fold(text)); n++) text = `${name} ${n}`;
      taken.add(fold(text));
      return text;
    };
    return [{ name: unique(this.name) }, ...this.members().map((member) => ({ name: unique(member.name), member }))];
  }

  // ---------- приєднаний ----------

  homes(): Home[] {
    return this.kv.get<Home[]>("homes") ?? [];
  }

  grants(): string[] {
    return this.homes().map((h) => h.grant);
  }

  /** Єдина перевірка доступу головного до цього комп’ютера. */
  allows(home: string, grant: string): boolean {
    return this.homes().some((h) => h.home === home && h.grant === grant);
  }

  settle(home: Home): void {
    this.kv.put("homes", [...this.homes().filter((h) => h.home !== home.home), { ...home, name: cleanName(home.name) }]);
  }

  /** Прибирає домівки й повертає прибрані. */
  leave(gone: (home: Home) => boolean): Home[] {
    const homes = this.homes();
    const left = homes.filter(gone);
    if (left.length > 0) this.kv.put("homes", homes.filter((h) => !left.includes(h)));
    return left;
  }

  renameHome(home: string, grant: string, name: string): boolean {
    const homes = this.homes();
    const found = homes.find((h) => h.home === home && h.grant === grant);
    if (!found || found.name === name) return false;
    found.name = name;
    this.kv.put("homes", homes);
    return true;
  }

  want(home: string, grant: string): void {
    this.kv.put("wanted", { home, grant, number: 0, expires: Date.now() + JOIN_MS } satisfies Wanted);
  }

  wanted(): Wanted | null {
    const wanted = this.kv.get<Wanted>("wanted");
    return wanted && wanted.expires > Date.now() ? wanted : null;
  }

  /** Число й строк, які призначив головний; `false` — чекати вже перестали. */
  waiting(grant: string, number: number, expires: number): boolean {
    const wanted = this.wanted();
    if (wanted?.grant !== grant) return false;
    this.kv.put("wanted", { ...wanted, number, expires });
    return true;
  }

  stopWanting(): Wanted | null {
    const wanted = this.wanted();
    this.kv.delete("wanted");
    return wanted;
  }
}

// ---------- що бачить чат ----------

export const find = (list: Computer[], asked: unknown) =>
  typeof asked === "string" ? list.find((c) => fold(c.name) === fold(asked)) : undefined;

const names = (list: { name: string }[]) => list.map((c) => JSON.stringify(c.name)).join(", ");

export const choose = (on: { name: string }[]) =>
  `Slicenv увімкнено на кількох комп’ютерах: ${names(on)}. Запитайте в людини, на якому працювати, і повторіть виклик з аргументом computer. / ` +
  `Slicenv is on at several computers: ${names(on)}. Do not guess: ask the user which one to use, then call the tool again with the "computer" argument.`;

export const unknown = (list: { name: string }[]) =>
  `Комп’ютера з такою назвою в цьому конекторі немає. Є: ${names(list)}. / ` +
  `This connector has no computer with that name. Available: ${names(list)}.`;

export const turnedOff = (name: string) =>
  `Slicenv на комп’ютері ${JSON.stringify(name)} вимкнено або не підключено. Попросіть людину запустити його там, ` +
  `а інший комп’ютер використовуйте лише з її згоди. / Slicenv on the computer ${JSON.stringify(name)} is off or not connected. ` +
  `Ask the user to start it there; use another computer only if the user agrees.`;

/** Той самий рядок дописує до своїх відповідей застосунок (`crates/mcp/src/remote.rs`). */
export const ranOn = (name: string) => `Computer: ${JSON.stringify(name)}`;

const LIST_TOOL = {
  name: "list_computers",
  title: "List computers",
  description: "List the computers with Slicenv that this connector reaches, and whether each one is on.",
  inputSchema: { type: "object", properties: {}, additionalProperties: false },
  annotations: { title: "List computers", readOnlyHint: true, openWorldHint: false },
};
const UPLOADS = ["create_upload", "add_model", "replace_model"];

interface Tool {
  name: string;
  description?: string;
  inputSchema?: { properties?: Record<string, unknown> } & Record<string, unknown>;
}

/** Готові відповіді групи: інструменти всіх комп’ютерів, аргумент `computer` і пояснення. */
export function groupReplies(list: Computer[], saved: string[]): Record<string, unknown> {
  const all = saved.map((text) => JSON.parse(text || "{}") as Record<string, any>);
  const tools = new Map<string, Tool>();
  for (const offline of all) {
    const listed: unknown = offline["tools/list"]?.tools;
    for (const tool of (Array.isArray(listed) ? listed : []) as Tool[]) {
      if (typeof tool?.name === "string" && tool.name !== LIST_TOOL.name && !tools.has(tool.name)) tools.set(tool.name, tool);
    }
  }
  const computer = {
    type: "string",
    description: `Which computer to use, by name. Now: ${names(list)}. Optional while only one of them is on; list_computers shows the current state.`,
  };
  const replies: Record<string, unknown> = {};
  for (const method of ["initialize", "server/discover"]) {
    const known = all.find((offline) => offline[method])?.[method] as Record<string, unknown> | undefined;
    if (!known && method !== "initialize") continue;
    const own = typeof known?.["instructions"] === "string" ? `${known["instructions"]} ` : "";
    replies[method] = {
      ...known,
      instructions:
        `${own}This connector reaches several computers with Slicenv: ${names(list)}. Each has its own open project, object ids and upload_ids. ` +
        `Pass "computer" to choose one; when several are on and the user has not said which, ask instead of guessing. ` +
        `Every result names the computer it ran on: if it is not the one you were working with, stop and tell the user.`,
    };
  }
  replies["tools/list"] = {
    ...(all[0]?.["tools/list"] as object | undefined),
    tools: [
      ...[...tools.values()].map((tool) => ({
        ...tool,
        ...(UPLOADS.includes(tool.name) && {
          description: `${tool.description ?? ""}\nAn upload address and its upload_id work only on the computer that created them.`.trim(),
        }),
        inputSchema: { type: "object", ...tool.inputSchema, properties: { ...tool.inputSchema?.properties, computer } },
      })),
      LIST_TOOL,
    ],
  };
  return replies;
}
