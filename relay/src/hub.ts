import { DurableObject } from "cloudflare:workers";
import { budget, CODE_MS, HUB, MINUTE, today, type Usage, within } from "./access";
import { randomHex, sha256, toHex } from "./http";

/** Звідки запит: хеші адреси (IPv6 — мережі /64) і ширшої мережі (/48), яку легко отримати одному. */
export interface Source {
  ip: string;
  net: string;
}

export type Redeemed = { device: string } | { error: "wrong" | "attempt" | "limited" };

/**
 * Спільне для всіх пристроїв, один об’єкт на воркер: які коди чинні, скільки було хибних і скільки
 * витрачено за добу. Ні токенів, ні запитів тут немає — вони у власному об’єкті кожного пристрою.
 * Усе зберігається хешами й живе не довше доби.
 */
export class Hub extends DurableObject<Env> {
  #sql = this.ctx.storage.sql;

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    this.#sql.exec(`
      CREATE TABLE IF NOT EXISTS codes (hash TEXT PRIMARY KEY, device TEXT NOT NULL UNIQUE, expires INTEGER NOT NULL);
      CREATE TABLE IF NOT EXISTS counts (key TEXT PRIMARY KEY, n INTEGER NOT NULL, expires INTEGER NOT NULL);
      CREATE TABLE IF NOT EXISTS days (day TEXT PRIMARY KEY, requests INTEGER, uploads INTEGER, mb INTEGER, seconds INTEGER);
      CREATE TABLE IF NOT EXISTS salts (day TEXT PRIMARY KEY, salt TEXT NOT NULL);
    `);
  }

  /** Код пристрою; попередній більше не діє. `false` — забагато кодів або такий уже є. */
  putCode(hash: string, device: string): boolean {
    this.#prune();
    this.dropCode(device);
    const { n } = this.#sql.exec<{ n: number }>("SELECT count(*) AS n FROM codes").one();
    if (n >= HUB.codes) return false;
    const put = this.#sql.exec("INSERT OR IGNORE INTO codes VALUES (?, ?, ?)", hash, device, Date.now() + CODE_MS);
    return put.rowsWritten > 0;
  }

  dropCode(device: string): void {
    this.#sql.exec("DELETE FROM codes WHERE device = ?", device);
  }

  /** Гасить код. Хибний зараховується спробі входу, адресі й мережі. */
  async redeem(hash: string, attempt: string, source: Source): Promise<Redeemed> {
    const from = await this.#salted(source);
    // Далі без `await`: перевірка лічильників і зарахування — одна дія.
    this.#prune();
    if (this.#count(`ip:${from.ip}`) >= HUB.perIp || this.#count(`net:${from.net}`) >= HUB.perNet) return { error: "limited" };
    if (this.#count(`try:${attempt}`) >= HUB.perAttempt) return { error: "attempt" };
    const [row] = this.#sql.exec<{ device: string }>("DELETE FROM codes WHERE hash = ? RETURNING device", hash).toArray();
    if (row) return { device: row.device };
    for (const key of [`ip:${from.ip}`, `net:${from.net}`, `try:${attempt}`]) this.#add(key, HUB.windowMs);
    return { error: this.#count(`try:${attempt}`) >= HUB.perAttempt ? "attempt" : "wrong" };
  }

  /** Чи прийняти пристрій, якого сервер ще не бачив. */
  async admit(source: Source): Promise<boolean> {
    const from = await this.#salted(source);
    this.#prune();
    const [ip, net] = [`new:${from.ip}`, `newnet:${from.net}`];
    if (this.#count("new") >= HUB.newTotal || this.#count(ip) >= HUB.newPerIp || this.#count(net) >= HUB.newPerNet) return false;
    this.#add("new", 60 * MINUTE);
    for (const key of [ip, net]) this.#add(key, 24 * 60 * MINUTE);
    return true;
  }

  /** Чи почати ще один вхід через Google: про це просить сам пристрій, тож чужий його межі не вичерпає. */
  signIn(device: string): boolean {
    this.#prune();
    return this.#hit({ [`indev:${device}`]: HUB.enterPerDevice });
  }

  /** Чи показати ще одну сторінку цього входу. */
  async enter(source: Source): Promise<boolean> {
    const from = await this.#salted(source);
    this.#prune();
    return this.#hit({ [`in:${from.ip}`]: HUB.enterPerIp, [`innet:${from.net}`]: HUB.enterPerNet });
  }

  #hit(limits: Record<string, number>): boolean {
    if (Object.entries(limits).some(([key, most]) => this.#count(key) >= most)) return false;
    for (const key of Object.keys(limits)) this.#add(key, HUB.windowMs);
    return true;
  }

  /** Загальний добовий запобіжник. `false` — на сьогодні все. */
  spend(add: Usage): boolean {
    const day = today();
    const used = this.#sql.exec<Usage & Record<string, SqlStorageValue>>("SELECT requests, uploads, mb, seconds FROM days WHERE day = ?", day).toArray()[0];
    const next: Usage = {
      requests: (used?.requests ?? 0) + add.requests,
      uploads: (used?.uploads ?? 0) + add.uploads,
      mb: (used?.mb ?? 0) + add.mb,
      seconds: (used?.seconds ?? 0) + add.seconds,
    };
    if (!within(next, budget(this.env.SHARED_DAILY))) return false;
    if (!used) this.#sql.exec("DELETE FROM days");
    this.#sql.exec("INSERT OR REPLACE INTO days VALUES (?, ?, ?, ?, ?)", day, next.requests, next.uploads, next.mb, next.seconds);
    return true;
  }

  /**
   * Хеш адреси із сіллю дня. Адрес IPv4 так мало, що хеш без солі підбирається перебором; сіль
   * живе добу, і після її видалення адресу з бази вже не відновити. Опівночі UTC лічильники адрес
   * починаються заново.
   */
  async #salted(from: Source): Promise<Source> {
    const day = today();
    this.#sql.exec("DELETE FROM salts WHERE day <> ?", day);
    this.#sql.exec("INSERT OR IGNORE INTO salts VALUES (?, ?)", day, randomHex(32));
    const { salt } = this.#sql.exec<{ salt: string }>("SELECT salt FROM salts WHERE day = ?", day).one();
    const key = async (net: string) => toHex(await sha256(`${salt}:${net}`)).slice(0, 32);
    return { ip: await key(from.ip), net: await key(from.net) };
  }

  #prune(): void {
    for (const table of ["codes", "counts"]) this.#sql.exec(`DELETE FROM ${table} WHERE expires <= ?`, Date.now());
  }

  #count(key: string): number {
    return this.#sql.exec<{ n: number }>("SELECT n FROM counts WHERE key = ?", key).toArray()[0]?.n ?? 0;
  }

  #add(key: string, ms: number): void {
    this.#sql.exec(
      "INSERT INTO counts VALUES (?, 1, ?) ON CONFLICT (key) DO UPDATE SET n = n + 1",
      key, Date.now() + ms,
    );
    void this.#wake();
  }

  /** Хеші адрес не переживають свого строку, навіть коли на сервер більше ніхто не заходить. */
  async #wake(): Promise<void> {
    const { at } = this.#sql.exec<{ at: number | null }>("SELECT min(expires) AS at FROM counts").one();
    if (at !== null) await this.ctx.storage.setAlarm(at);
    else this.#sql.exec("DELETE FROM salts");
  }

  override async alarm(): Promise<void> {
    this.#prune();
    await this.#wake();
  }
}
