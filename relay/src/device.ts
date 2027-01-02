import { DurableObject } from "cloudflare:workers";
import { budget, CODE_MS, type Refusal, tier, today, type Usage, within } from "./access";
import {
  asked as askedText, choose, type Computer, Computers, find, groupReplies, type Member, type Names, ranOn, REFUSALS, type Refused, type Status, turnedOff,
  unknown, unsure,
} from "./computers";
import { Grants, type LoginRequest, type Poll, type Tokens } from "./grants";
import { SignIns } from "./account";
import { google } from "./google";
import { bearerHash, declaredLength, fail, fromHex, randomHex, Rate, readText, refuse, sameHash, sealed, sha256, Signal, toHex } from "./http";
import { ALPHABET, resourceOf, sourceOf, unauthorized } from "./oauth";
import { type AccountAct, type AccountComputer, type AccountWhy, type AddWhy, CLOSE_REPLACED, CLOSE_RETRY, type FromApp, LIMITS, MB, PROTOCOL, TIMES, type ToApp } from "./protocol";
import { isStateless, LOST, OFFLINE, offlineReply, parseRpc, REFUSED, REVOKED, type Rpc, textReply, TIMEOUT } from "./rpc";

interface Head {
  status: number;
  type: string;
}

/** Запит MCP, на який ще відповідає застосунок. */
interface Call {
  link: string;
  grant?: string;
  notification: boolean;
  ack: Signal<true | "lost">;
  head: Signal<Head | "lost">;
  /** Тіло відповіді; дані, що прийшли раніше за потік, чекають тут. */
  early: string[];
  sink?: ReadableStreamDefaultController<Uint8Array>;
  bytes: number;
  ended: boolean;
  lost: boolean;
  finish: (why?: string) => void;
}

/**
 * Від чийого імені йде запит на спільному сервері. `live` — дозвіл чинний і запиту не скасовано; перевіряється без
 * `await` перед самим виконанням.
 */
interface Access {
  grant: string;
  live: () => boolean;
}
/** Вхід Claude на цьому пристрої. */
interface Login extends Access {
  by: string;
}

/** Запит, який цей об’єкт передав приєднаному комп’ютеру. */
interface Forward {
  device: string;
  /** Вхід Claude тут, від імені якого йде запит. */
  by: string;
  /** Обриває запит і каже клієнтові чому. */
  stop: (why: string) => void;
}

interface Upload {
  link: string;
  ready: Signal<true | UploadFailure>;
  done: Signal<Record<string, unknown> | UploadFailure>;
  acked: number;
  /** Будить передачу, коли вікно посунулось або все зламалось. */
  moved: Signal<void>;
  failure?: UploadFailure;
}

class UploadFailure {
  constructor(
    readonly status: number,
    readonly error: string,
  ) {}
}

/** Витрати пристрою за добу на спільному сервері. */
interface Day extends Usage {
  day: string;
  /** Скільки запитів і секунд уже зараховано спільному запобіжнику: він питається раз на `LEASE`. */
  leased: number;
  reported: number;
}
const LEASE = 20;

const encoder = new TextEncoder();
const OFFLINE_UPLOAD = new UploadFailure(503, "Slicenv is not connected");

const event = (message: object) => `event: message\ndata: ${JSON.stringify(message)}\n\n`;

/** Відповідь іншого об’єкта або помилка, коли він мовчить. */
function soon<P extends Promise<any>>(work: P): Promise<Awaited<P>> {
  let timer: ReturnType<typeof setTimeout>;
  const late = new Promise<never>((_, reject) => (timer = setTimeout(() => reject(new Error("timeout")), TIMES.peerMs)));
  return Promise.race([work, late]).finally(() => clearTimeout(timer));
}

const clientHash = (request: Request) => fromHex(request.headers.get("x-slicenv-client-hash") ?? "");

/** Чи це справді підключення застосунку: до обліку, щоб порожні запити не займали місць нових пристроїв. */
function handshake(request: Request): Response | null {
  if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") return fail(426, "expected a WebSocket");
  if (request.headers.get("x-slicenv-protocol") !== PROTOCOL) return fail(409, "unsupported protocol version");
  return clientHash(request) ? null : fail(400, "bad client hash");
}

/**
 * Один встановлений Slicenv: його WebSocket і запити Claude до нього.
 *
 * У сховищі лише хеші секретів і готові відповіді на `tools/list` та подібне. Запити, відповіді й
 * файли проходять через пам’ять і ніде не зберігаються й не журналюються.
 */
export class Device extends DurableObject<Env> {
  #calls = new Map<number, Call>();
  #uploads = new Map<number, Upload>();
  // Випадковий початок: після перезапуску об’єкта номер не збіжиться з давнім запитом застосунку.
  #next = crypto.getRandomValues(new Uint32Array(1))[0]! >>> 1;
  #requests = new Rate(LIMITS.requestRate);
  #uploadRate = new Rate(LIMITS.uploadRate);
  #badKeys = new Rate(LIMITS.badKeyRate);
  #failures = new Rate(LIMITS.failedAuthRate);
  #codes = new Rate(LIMITS.codeRate);
  #device = this.ctx.id.name ?? "";
  #computers = new Computers(this.ctx.storage.kv);
  #grants = new Grants(this.ctx.storage.kv, this.#device, () => this.#computers.grants());
  #adds = new Rate(LIMITS.addRate);
  #signIns = new SignIns(this.ctx.storage.kv, this.#device);
  #signInRate = new Rate(LIMITS.signInRate);
  #accountRate = new Rate(LIMITS.accountRate);
  /** Зв’язки, про які решта комп’ютерів акаунта вже знає. */
  #shown = this.#bonds;
  #forwards = new Set<Forward>();
  /** Номер останнього переліку комп’ютерів: пізніший не перекриє давніший. */
  #told = 0;
  /** Дозволи, про які ще домовляються з головним: звірка їх не чіпає. */
  #joining = new Set<string>();
  /** Скільки застосунків саме підключається: сокета ще немає, але пристрій уже не покинутий. */
  #arriving = 0;

  async fetch(request: Request): Promise<Response> {
    if (!new URL(request.url).pathname.startsWith("/device/")) return this.#route(request);
    this.#arriving++;
    try {
      return await this.#route(request);
    } finally {
      this.#arriving--;
    }
  }

  async #route(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const [, kind, id, key] = url.pathname.split("/");
    if (kind === "u") return this.#upload(request, key ?? "");
    // Лише від іншого такого об’єкта: `index.ts` цього шляху ззовні не пропускає.
    if (kind === "peer") return this.#peer(request);
    if (kind === "mcp" && id === undefined) {
      const token = request.headers.get("authorization")?.slice("Bearer ".length) ?? "";
      const grant = await this.#grants.authenticate(token, resourceOf(url));
      const by = grant === null ? undefined : this.#grants.session(grant);
      if (!grant || !by || tier(this.env, this.#device) === "denied") return unauthorized(url, true);
      return this.#mcp(request, { grant, by, live: () => !request.signal.aborted && this.#grants.session(grant) === by });
    }
    if (kind === "device" && request.headers.get("x-slicenv-mode") === "oauth") return this.#connectShared(request);
    // Перебір: після ліміту невдач чекають усі, хто не довів секрет.
    const hash = await bearerHash(request);
    const expected = this.ctx.storage.kv.get<Uint8Array>(kind === "device" ? "device" : "client");
    const pinning = kind === "device" && expected === undefined && hash !== null;
    if (!pinning && !(hash && expected && sameHash(hash, expected))) {
      return this.#failures.hit() ? fail(401, "unauthorized") : fail(429, "too many failed attempts");
    }
    if (kind !== "device") return this.#mcp(request);
    const bad = handshake(request);
    if (bad) return bad;
    const refusal = await this.#admit(request, pinning);
    return refusal ? refuse(refusal) : this.#connect(request, hash!);
  }

  // ---------- спільний сервер ----------

  /**
   * Підключення застосунку, що користується OAuth. Його ідентифікатор — хеш секрету, тож чужий
   * ідентифікатор не зайняти, навіть коли сервер про цей пристрій уже забув.
   */
  async #connectShared(request: Request): Promise<Response> {
    const secret = /^Bearer ([0-9a-f]{64})$/.exec(request.headers.get("authorization") ?? "")?.[1] ?? "";
    if (toHex(await sha256(`slicenv-device:${secret}`)).slice(0, 32) !== this.#device) return fail(401, "unauthorized");
    const bad = handshake(request);
    if (bad) return bad;
    const { kv } = this.ctx.storage;
    const device = await sha256(secret);
    const pinned = () => kv.get<Uint8Array>("device");
    const known = pinned();
    const refusal = await this.#admit(request, !(known && sameHash(known, device)));
    if (refusal) return refuse(refusal);
    // Хто закріпив цей ідентифікатор без доказу, нічого по собі не лишає. Читаємо знову: за час `await` міг
    // підключитися справжній власник.
    const holder = pinned();
    if (holder && !sameHash(holder, device)) await this.ctx.storage.deleteAll();
    const reply = this.#connect(request, device);
    if (reply.status === 101) kv.put("oauth", true);
    return reply;
  }

  /** Чи пустити пристрій на спільний сервер; власного воркера не стосується. */
  async #admit(request: Request, isNew: boolean): Promise<Refusal | null> {
    const refusal = await this.#spend({ requests: 1 });
    if (refusal || tier(this.env, this.#device) !== "shared") return refusal;
    if (isNew && !(await this.#hub().admit(await sourceOf(request)))) return "busy";
    await this.#abandon();
    return null;
  }

  /** Відсуває строк, коли пристрій вважається покинутим. */
  #abandon(): Promise<void> {
    this.ctx.storage.kv.put("abandoned", Date.now() + TIMES.abandonedMs);
    return this.#wake();
  }

  /** Будильник у пристрою один: на найближче з двох — покинутий вхід через Google або покинутий пристрій. */
  async #wake(): Promise<void> {
    const times = [this.ctx.storage.kv.get<number>("abandoned"), this.#signIns.expires].filter((at) => at !== undefined);
    if (times.length > 0) await this.ctx.storage.setAlarm(Math.min(...times));
  }

  /**
   * Пристрій спільного сервера давно не підключався: забути все про нього. Не можна, доки через нього
   * Claude ходить до приєднаних комп’ютерів: дозвіл, який Claude не оновлює, зникає за ті самі 90 діб.
   */
  async alarm(): Promise<void> {
    // Прострочений вхід зникає від самого читання.
    const abandoned = this.ctx.storage.kv.get<number>("abandoned") ?? 0;
    if (this.#signIns.expires !== undefined || abandoned > Date.now()) return this.#wake();
    if (tier(this.env, this.#device) === "owner") return;
    this.#prune();
    // Від цієї перевірки до стирання `await` немає: застосунок міг би підключитися саме тоді.
    if (this.#computers.members().length > 0 || this.ctx.getWebSockets().length > 0 || this.#arriving > 0) {
      return this.#abandon();
    }
    const homes = this.#computers.homes();
    const account = this.#account;
    await this.ctx.storage.deleteAll();
    if (account) await this.#accountOf(account).leave(this.#device).catch(() => {});
    // Не дійшло — інший бік прибере свій запис сам, щойно звернеться.
    await Promise.allSettled(homes.map((h) => this.#peerOf(h.home).memberLeft(this.#device, h.grant)));
  }

  #hub() {
    return this.env.HUB.getByName("hub");
  }

  #today(): Day {
    const day = today();
    const saved = this.ctx.storage.kv.get<Day>("day");
    return saved?.day === day ? saved : { day, requests: 0, uploads: 0, mb: 0, seconds: 0, leased: 0, reported: 0 };
  }

  /** Зараховує витрати; не `null` — спільний сервер відмовляє. Власного воркера не стосується. */
  async #spend(add: Partial<Usage>): Promise<Refusal | null> {
    const allowed = tier(this.env, this.#device);
    if (allowed === "paused") return "paused";
    if (allowed !== "shared") return null;
    const day = this.#today();
    for (const key of ["requests", "uploads", "mb"] as const) day[key] += add[key] ?? 0;
    if (!within(day, budget(this.env.DEVICE_DAILY))) return "device-limit";
    const seconds = Math.floor(day.seconds) - day.reported;
    const share = { requests: day.requests > day.leased ? LEASE : 0, uploads: add.uploads ?? 0, mb: add.mb ?? 0, seconds };
    const ask = share.requests > 0 || share.uploads > 0;
    if (ask) {
      day.leased += share.requests;
      day.reported += seconds;
    }
    // До звернення: одночасні запити мають бачити витрати одне одного.
    this.ctx.storage.kv.put("day", day);
    if (!ask || (await this.#hub().spend(share))) return null;
    const now = this.#today();
    now.leased -= share.requests;
    now.reported -= seconds;
    this.ctx.storage.kv.put("day", now);
    return "busy";
  }

  #took(started: number): void {
    if (tier(this.env, this.#device) !== "shared") return;
    const day = this.#today();
    day.seconds += (Date.now() - started) / 1000;
    this.ctx.storage.kv.put("day", day);
  }

  /** Код хибним не був: починає вхід і питає людину. `null` — Slicenv не на зв’язку. */
  async begin(request: LoginRequest, browser: string, country: string): Promise<string | null> {
    if (!this.#socket() || !this.ctx.storage.kv.get("oauth")) return null;
    const id = await this.#grants.begin(request, browser, country);
    this.#ask();
    return id;
  }

  poll(id: string, browser: string): Promise<Poll> {
    return this.#grants.poll(id, browser);
  }

  async token(form: Record<string, string>): Promise<Tokens | null> {
    if (tier(this.env, this.#device) === "denied") return null;
    const before = this.#ids();
    const reply = await (form["grant_type"] === "refresh_token" ? this.#grants.refresh(form) : this.#grants.exchange(form));
    this.#changed(before);
    return reply;
  }

  async revokeToken(token: string): Promise<void> {
    const id = await this.#grants.owner(token);
    if (id) this.#revoke([id]);
  }

  /** Усі дозволи, з якими сюди звертаються: вхід Claude і комп’ютери, до яких приєднано цей. */
  #ids(): string[] {
    return [...this.#grants.ids(), ...this.#computers.grants()];
  }

  #revoke(ids: string[]): void {
    const before = this.#ids();
    this.#grants.revoke(ids);
    const left = this.#computers.leave((h) => ids.includes(h.grant));
    this.#changed(before);
    if (left.length === 0) return;
    this.#later(async () => {
      await Promise.allSettled(left.map((h) => this.#peerOf(h.home).memberLeft(this.#device, h.grant)));
      await this.#tellComputers();
    });
  }

  /** Зниклий дозвіл обриває й ті виклики, що саме тривають. */
  #changed(before: string[]): void {
    const now = this.#ids();
    const gone = before.filter((id) => !now.includes(id));
    for (const [id, call] of this.#calls) {
      if (call.grant === undefined || !gone.includes(call.grant)) continue;
      call.lost = true;
      call.ack.resolve("lost");
      call.head.resolve("lost");
      call.finish(REVOKED);
      this.#send(call.link, { t: "cancel", id });
    }
    for (const forward of this.#forwards) if (!this.#grants.lives(forward.by)) forward.stop(REVOKED);
    this.#prune();
    if (gone.length === 0 && now.length === before.length) return;
    this.#tell({ t: "grants", ids: now });
    // Інші комп’ютери акаунта показують, чи працює тут Claude.
    const account = this.#account;
    if (account) this.#later(() => this.#accountOf(account).poke(this.#device));
  }

  #tell(frame: ToApp): void {
    const socket = this.#socket();
    if (socket) this.#send(socket.link, frame);
  }

  #ask(): void {
    const question = this.#grants.question();
    if (question) this.#tell(question);
  }

  async #onShared(frame: FromApp): Promise<void> {
    switch (frame.t) {
      case "hello":
        this.#computers.capable = frame.computers === true;
        if (this.#computers.capable) this.#computers.rename(frame.name);
        this.#tell({ t: "grants", ids: this.#ids() });
        this.#ask();
        this.#askJoin();
        if (this.#accountful !== (frame.account === true)) this.ctx.storage.kv.put("accountful", frame.account === true);
        return void (await Promise.all([this.#sync(), this.#greetAccount()]));
      case "code": {
        const { hash } = frame;
        if (hash === null) return this.#hub().dropCode(this.#device);
        if (typeof hash !== "string" || !/^[0-9a-f]{64}$/.test(hash)) return;
        const put = this.#codes.hit() && (await this.#hub().putCode(hash, this.#device));
        return this.#tell({ t: "code", hash, expires_in: put ? CODE_MS / 1000 : null });
      }
      case "auth_reply": {
        const { id, grant } = frame;
        if (grant !== null && !/^[0-9a-f]{32}$/.test(String(grant))) return;
        if (!this.#grants.decide(String(id), grant)) this.#tell({ t: "auth_gone", id: String(id) });
        return;
      }
      case "revoke":
        if (Array.isArray(frame.ids)) this.#revoke(frame.ids.map(String));
        return;
      case "join_reply": {
        const { id, grant } = frame;
        if (grant !== null && !/^[0-9a-f]{32}$/.test(String(grant))) return;
        return this.#joinReply(String(id), grant);
      }
      case "remove":
        if (Array.isArray(frame.bonds)) return this.#remove(frame.bonds);
        return;
      case "name":
        if (this.#computers.rename(frame.name)) await Promise.all([this.#sync(), this.#touchAccount()]);
        return;
      default:
        // Вхід не налаштовано — цих кадрів сервер не знає.
        if (google(this.env) && this.#accountful) await this.#onAccount(frame);
    }
  }

  // ---------- кілька комп’ютерів: записи ----------

  #peerOf(device: string) {
    return this.env.DEVICE.getByName(device);
  }

  /** Справа, на яку відповідь не чекає; невдача не страшна — записи звіряються під час підключення. */
  #later(work: () => Promise<unknown>): void {
    this.ctx.waitUntil(Promise.resolve().then(work).catch(() => {}));
  }

  /**
   * `add_computer` на головному: код показує комп’ютер, який додають, і там само питають людину. `null` — Claude тим
   * часом відключили.
   */
  async #add({ by, live }: Login, code: unknown): Promise<Refused | { number: number } | null> {
    if (!this.#adds.hit()) return "limited";
    if (this.#computers.members(by).length >= LIMITS.computers - 1) return "full";
    const typed = typeof code === "string" ? code.slice(0, 100).toUpperCase().replace(/[\s-]/g, "") : "";
    if (typed.length !== 8 || [...typed].some((c) => !ALPHABET.includes(c))) return "wrong";
    // Адреса тут — Claude, спільна для всіх людей: хибні коди рахуються самому пристрою.
    const source = { ip: `device:${this.#device}`, net: `device:${this.#device}` };
    const hash = toHex(await sha256(`slicenv-code:${typed}`));
    const found = await soon(this.#hub().redeem(hash, `add:${this.#device}`, source)).catch(() => null);
    if (!found) return "failed";
    if ("error" in found) return found.error === "wrong" ? "wrong" : "limited";
    if (!live()) return null;
    if (found.device === this.#device) return "self";
    const known = this.#computers.members(by).find((m) => m.device === found.device)?.grant ?? null;
    return soon(this.#peerOf(found.device).joinAsked(this.#device, by, this.#names().name, known)).catch(() => "failed" as const);
  }

  /** На комп’ютері, який додають: код був його. Питає людину або каже, чому не можна. */
  joinAsked(home: string, by: string, name: string, known: string | null): Refused | { number: number } {
    if (!this.#socket() || !this.ctx.storage.kv.get("oauth") || tier(this.env, this.#device) === "denied") return "offline";
    if (!this.#computers.capable) return "outdated";
    // Головний міг свій запис забути: тоді додають наново, і новий замінить тутешній.
    if (known !== null && this.#computers.allows(home, by, known)) return "already";
    if (this.#computers.homes().filter((h) => h.home !== home || h.by !== by).length >= LIMITS.homes) return "full";
    const earlier = this.#computers.asking();
    if (earlier) this.#tell({ t: "auth_gone", id: earlier.id });
    const { number } = this.#computers.ask(home, by, name);
    this.#askJoin();
    return { number };
  }

  #askJoin(): void {
    const asking = this.#computers.asking();
    if (!asking || !this.#computers.capable) return;
    const { id, name, number, expires } = asking;
    this.#tell({ t: "join_request", id, name, number, expires_in: Math.max(0, Math.round((expires - Date.now()) / 1000)) });
  }

  /** Людина відповіла; `grant` вигадав застосунок. */
  async #joinReply(id: string, grant: string | null): Promise<void> {
    const asking = this.#computers.asking();
    if (asking?.id !== id || (grant !== null && this.#ids().includes(grant))) return this.#tell({ t: "auth_gone", id });
    this.#computers.stopAsking();
    if (grant === null) return;
    if (!(await this.#settle(asking, grant))) this.#tell({ t: "auth_gone", id });
  }

  /**
   * Записує зв’язок з обох боків: людина тут уже погодилася — на запит чату або кнопкою «Додати» (`account`).
   * `false` — головний відмовив чи мовчить, і зв’язку немає.
   */
  async #settle({ home, by, name }: { home: string; by: string; name: string }, grant: string, account?: string): Promise<boolean> {
    // Спершу запис тут: доступ дає лише він. Головний відмовив чи мовчить — запису немає.
    const before = this.#ids();
    const bond = randomHex(16);
    this.#computers.settle({ home, by, grant, bond, name, label: this.#computers.name });
    this.#joining.add(grant);
    const member = { device: this.#device, by, grant, bond, name: this.#computers.name };
    const added = await soon(this.#peerOf(home).memberAdded(member, account)).catch(() => null);
    this.#joining.delete(grant);
    if (!added) {
      // Головний міг записати згоду й уже звернутися сюди, а загубилася лише його відповідь: виклики, що тривають,
      // обриваються разом із дозволом, а головний дізнається, що зв’язку немає.
      const settled = this.#ids();
      this.#computers.leave((h) => h.grant === grant);
      this.#changed(settled);
      this.#later(() => this.#peerOf(home).memberLeft(this.#device, grant));
    }
    // Людина встигла відключити: головний міг почути про це раніше, ніж записав згоду.
    else if (this.#computers.allows(home, by, grant)) this.#computers.renameHome(home, added);
    else this.#later(() => this.#peerOf(home).memberLeft(this.#device, grant));
    if (added) this.#changed(before);
    await this.#tellComputers();
    return added !== null;
  }

  /**
   * На головному: людина погодилася на тому комп’ютері. `null` — входу Claude вже немає або місця зайнято. `account` —
   * додають через акаунт: цей комп’ютер має бути в ньому й досі.
   */
  memberAdded(member: Member, account?: string): Names | null {
    if (account !== undefined && account !== this.#account) return null;
    const others = this.#computers.members(member.by).filter((m) => m.device !== member.device);
    if (!this.#grants.lives(member.by) || others.length >= LIMITS.computers - 1) return null;
    this.#computers.add(member);
    this.#later(() => this.#tellComputers());
    return this.#names(member.device);
  }

  /** Як цей комп’ютер і доданий `device` називаються в чаті. */
  #names(device?: string): Names {
    const [own, ...others] = this.#computers.list(this.#computers.members());
    return { name: own!.name, label: others.find((c) => c.member!.device === device)?.name ?? "" };
  }

  /** Людина прибрала приєднаний комп’ютер. Перелік у відповідь — підтвердження, навіть коли цих зв’язків уже немає. */
  async #remove(bonds: unknown[]): Promise<void> {
    this.#evict(this.#computers.remove((m) => bonds.includes(m.bond)));
    await this.#tellComputers();
  }

  /** Прибирає комп’ютери, додані входом, якого вже немає: відкликаним, витісненим чи покинутим. */
  #prune(): void {
    if (this.#grants.ids().length === 0) this.#computers.forgetLabels();
    const gone = this.#computers.remove((m) => !this.#grants.lives(m.by));
    if (gone.length === 0) return;
    this.#evict(gone);
    this.#later(() => this.#tellComputers());
  }

  #evict(gone: Member[]): void {
    for (const { device, by, grant } of gone) {
      for (const forward of this.#forwards) if (forward.device === device && forward.by === by) forward.stop(REVOKED);
      // Не дійшло — той комп’ютер дізнається, коли підключиться; звідси до нього вже не звернутися.
      this.#later(() => this.#peerOf(device).evicted(this.#device, grant));
    }
  }

  /** Головний прибрав цей комп’ютер. */
  evicted(home: string, grant: string): void {
    this.#dropHomes((h) => h.home === home && h.grant === grant);
  }

  #dropHomes(gone: Parameters<Computers["leave"]>[0]): void {
    const before = this.#ids();
    if (this.#computers.leave(gone).length === 0) return;
    this.#changed(before);
    this.#later(() => this.#tellComputers());
  }

  /** Приєднаний комп’ютер відключився від цього назавжди. */
  async memberLeft(device: string, grant: string): Promise<void> {
    // Виклики, що тривали, той комп’ютер уже завершив сам і назвав причину.
    if (this.#computers.remove((m) => m.device === device && m.grant === grant).length > 0) await this.#tellComputers();
  }

  /**
   * Приєднаний вітається: підключився, зник зі зв’язку чи змінив назву. Відповідь — назви обох у чаті
   * й ті з `grants`, які тут знають.
   */
  greet(device: string, grants: string[], name: string): Names & { known: string[] } {
    this.#prune();
    const known = this.#computers.members().filter((m) => m.device === device && grants.includes(m.grant)).map((m) => m.grant);
    if (known.length > 0) {
      this.#computers.renameMember(device, name);
      this.#later(() => this.#tellComputers());
    }
    return { ...this.#names(device), known };
  }

  /** Стан для головного; `grants` — ті з названих, які тут чинні: решту записів він прибирає. */
  status(home: string, grants: string[], names: Names): Status & { grants: string[] } {
    const known = this.#computers.homes().filter((h) => h.home === home && grants.includes(h.grant)).map((h) => h.grant);
    if (known.length === 0) return { grants: [], name: "", online: false, offline: "{}" };
    if (this.#computers.renameHome(home, names)) this.#later(() => this.#tellComputers());
    return {
      grants: known,
      name: this.#computers.name,
      online: this.#socket() !== null,
      offline: this.ctx.storage.kv.get<string>("offline") ?? "{}",
    };
  }

  /**
   * Стан приєднаних за пристроєм. Хто цього комп’ютера вже не знає, зникає з переліку. Чий об’єкт не відповів, того
   * тут немає: стан невідомий, а не «вимкнено».
   */
  async #statuses(members: Member[]): Promise<Map<string, Status>> {
    const found = new Map<string, Status>();
    await Promise.all(
      [...new Set(members.map((m) => m.device))].map(async (device) => {
        const grants = members.filter((m) => m.device === device).map((m) => m.grant);
        const status = await soon(this.#peerOf(device).status(this.#device, grants, this.#names(device))).catch(() => null);
        if (!status) return;
        this.#computers.remove((m) => m.device === device && grants.includes(m.grant) && !status.grants.includes(m.grant));
        if (status.grants.length === 0) return;
        this.#computers.renameMember(device, status.name);
        found.set(device, status);
      }),
    );
    return found;
  }

  /** Звіряє записи з обох боків: що забув один, те прибирає інший. */
  async #sync(): Promise<void> {
    await this.#greetHomes();
    await this.#tellComputers();
  }

  async #greetHomes(): Promise<void> {
    const homes = this.#computers.homes().filter((h) => !this.#joining.has(h.grant));
    await Promise.all(
      [...new Set(homes.map((h) => h.home))].map(async (home) => {
        const grants = homes.filter((h) => h.home === home).map((h) => h.grant);
        const reply = await soon(this.#peerOf(home).greet(this.#device, grants, this.#computers.name)).catch(() => null);
        if (!reply) return;
        this.#dropHomes((h) => h.home === home && grants.includes(h.grant) && !reply.known.includes(h.grant));
        this.#computers.renameHome(home, reply);
      }),
    );
  }

  get #bonds(): string {
    return JSON.stringify([this.#computers.members().map((m) => m.bond), this.#computers.homes().map((h) => h.bond)]);
  }

  /** Перелік акаунта показує, хто куди доданий і де є місце: змінилися зв’язки — його перечитують усі, й цей теж. */
  #showBonds(): void {
    const bonds = this.#bonds;
    if (bonds === this.#shown) return;
    this.#shown = bonds;
    const account = this.#account;
    if (!account) return;
    this.accountChanged(account);
    this.#later(() => this.#accountOf(account).poke(this.#device));
  }

  async #tellComputers(): Promise<void> {
    this.#showBonds();
    if (!this.#computers.capable || !this.#socket()) return;
    const turn = ++this.#told;
    const statuses = await this.#statuses(this.#computers.members());
    this.#showBonds();
    if (turn !== this.#told) return;
    // Один комп’ютер могли додати кілька чатів: людині він один.
    const all = this.#computers.members();
    const members = all.filter((m, i) => all.findIndex((o) => o.device === m.device) === i);
    const [own, ...others] = this.#computers.list(members);
    this.#tell({
      t: "computers",
      name: own!.name,
      members: others.map(({ name, member }) => {
        const { device } = member!;
        const bonds = all.filter((m) => m.device === device).map((m) => m.bond);
        return { device, name, online: statuses.get(device)?.online ?? null, bonds };
      }),
      homes: this.#computers.homes().map(({ grant, name, label }) => ({ grant, name, label })),
    });
  }

  // ---------- вхід через Google (docs/ACCOUNT.md) ----------

  /** Акаунт, у якому цей комп’ютер: назва об’єкта `Account`. */
  get #account(): string | undefined {
    return this.ctx.storage.kv.get<string>("account");
  }

  /** Чи вміє вхід застосунок: він каже це в `hello`. */
  get #accountful(): boolean {
    return this.ctx.storage.kv.get<boolean>("accountful") === true;
  }

  #accountOf(name: string) {
    return this.env.ACCOUNT.getByName(name);
  }

  #tellAccount(computers: AccountComputer[] | null = null): void {
    if (google(this.env) && this.#accountful) this.#tell({ t: "account", signed_in: this.#account !== undefined, computers });
  }

  /** Акаунта `name` більше немає або цей комп’ютер уже не в ньому. Тим часом могли ввійти в інший. */
  #forgetAccount(name: string): void {
    if (this.#account === name) this.ctx.storage.kv.delete("account");
  }

  async #touchAccount(): Promise<void> {
    const account = this.#account;
    if (!account || !google(this.env)) return;
    // Мовчить — стан невідомий: запис лишається.
    const known = await soon(this.#accountOf(account).touch(this.#device, this.#computers.name)).catch(() => true);
    if (!known) this.#forgetAccount(account);
  }

  async #greetAccount(): Promise<void> {
    await this.#touchAccount();
    this.#tellAccount();
  }

  async #onAccount(frame: FromApp): Promise<void> {
    const failed = (act: AccountAct, why: AccountWhy) => this.#tell({ t: "account_failed", act, why });
    switch (frame.t) {
      case "account_begin": {
        if (!this.#signInRate.hit()) return failed("login", "limited");
        const refusal = await this.#spend({ requests: 1 });
        if (refusal) return failed("login", refusal);
        if (!(await soon(this.#hub().signIn(this.#device)).catch(() => true))) return failed("login", "limited");
        const login = this.#signIns.begin(frame.challenge, frame.state, frame.port);
        await this.#wake();
        return login ? this.#tell({ t: "account_login", state: frame.state, ...login }) : failed("login", "failed");
      }
      case "account_finish": {
        const account = await this.#signIns.finish(frame.code, frame.verifier);
        if (!account) return failed("login", "expired");
        const joined = await soon(this.#accountOf(account).join(this.#device, this.#computers.name)).catch(() => null);
        if (!joined) return failed("login", joined === null ? "failed" : "full");
        const before = this.#account;
        this.ctx.storage.kv.put("account", account);
        if (before && before !== account) this.#later(() => this.#accountOf(before).leave(this.#device));
        this.#later(() => this.#accountOf(account).poke(this.#device));
        return this.#tellAccount();
      }
      case "account_list":
        return this.#accountRate.hit() ? this.#listAccount() : failed("list", "limited");
      case "account_add": {
        const { device, login, grant } = frame;
        if (![device, login, grant].every((id) => typeof id === "string" && /^[0-9a-f]{32}$/.test(id))) return;
        return this.#tell({ t: "account_added", grant, why: await this.#addHere(device, login, grant) });
      }
      case "account_leave": {
        const account = this.#account;
        if (account) {
          this.#forgetAccount(account);
          // Не дійшло — запис приберуть інші, коли побачать, що цей комп’ютер його не підтверджує.
          this.#later(() => this.#accountOf(account).leave(this.#device));
        }
        return this.#tellAccount();
      }
      case "account_delete": {
        const account = this.#account;
        if (account) {
          // Про успіх можна сказати, лише коли запис справді стерто.
          const erased = await soon(this.#accountOf(account).erase(this.#device)).catch(() => null);
          if (erased === null) return failed("delete", "failed");
          this.#forgetAccount(account);
        }
        return this.#tellAccount();
      }
    }
  }

  async #listAccount(): Promise<void> {
    const account = this.#account;
    if (!account) return this.#tellAccount();
    const others = await soon(this.#accountOf(account).others(this.#device)).catch(() => undefined);
    if (others === undefined) return this.#tell({ t: "account_failed", act: "list", why: "failed" });
    if (others === null) {
      this.#forgetAccount(account);
      return this.#tellAccount();
    }
    const computers = await Promise.all(
      others.map(async ({ device, name }): Promise<AccountComputer | null> => {
        const logins = await soon(this.#peerOf(device).accountLogins(account, this.#device)).catch(() => undefined);
        if (logins === undefined) return { device, name, logins: null };
        if (logins === null) {
          // Той комп’ютер вийшов, а запис лишився.
          this.#later(() => this.#accountOf(account).drop(device));
          return null;
        }
        const added = (by: string) => this.#computers.homes().some((h) => h.home === device && h.by === by);
        return { device, name, logins: logins.map((l) => (added(l.id) ? { ...l, state: "added" } : l)) };
      }),
    );
    // Тим часом могли вийти чи ввійти в інший акаунт.
    if (this.#account !== account) return;
    this.#tellAccount(computers.filter((c) => c !== null).sort((a, b) => (a.name < b.name ? -1 : 1)));
  }

  /** Входи Claude тут для іншого комп’ютера акаунта; `null` — цей комп’ютер не в ньому. */
  accountLogins(account: string, device: string): { id: string; client: string; host: string; state: "free" | "full" }[] | null {
    if (this.#account !== account) return null;
    if (!this.#computers.capable) return [];
    return this.#grants.logins().map(({ session, name, host }) => {
      const others = this.#computers.members(session).filter((m) => m.device !== device);
      return { id: session, client: name, host, state: others.length >= LIMITS.computers - 1 ? "full" : "free" };
    });
  }

  /**
   * «Додати»: цей комп’ютер — до входу Claude `by` на комп’ютері `home` того самого акаунта. Додати можна лише себе:
   * запит приходить власним WebSocket, а зв’язок записується так само, як після коду з чату.
   */
  async #addHere(home: string, by: string, grant: string): Promise<AddWhy | null> {
    if (!this.#adds.hit()) return "limited";
    const refusal = await this.#spend({ requests: 1 });
    if (refusal) return refusal;
    const account = this.#account;
    if (!account || home === this.#device) return "gone";
    const others = await soon(this.#accountOf(account).others(this.#device)).catch(() => undefined);
    if (others === undefined) return "failed";
    const found = others?.find((o) => o.device === home);
    if (!found) return "gone";
    const logins = await soon(this.#peerOf(home).accountLogins(account, this.#device)).catch(() => undefined);
    if (logins === undefined) return "failed";
    const login = logins?.find((l) => l.id === by);
    if (!login) return "gone";
    if (login.state === "full") return "full";
    // Від цієї перевірки до запису `await` немає.
    const homes = this.#computers.homes();
    if (homes.some((h) => h.home === home && h.by === by)) return "already";
    if (homes.length >= LIMITS.homes) return "homes";
    if (this.#account !== account) return "gone";
    if (this.#ids().includes(grant)) return "failed";
    return (await this.#settle({ home, by, name: found.name }, grant, account)) ? null : "failed";
  }

  /** Від `Account`: інший комп’ютер увійшов, вийшов чи змінився. */
  accountChanged(account: string): void {
    if (this.#account === account && this.#accountful) this.#tell({ t: "account_changed" });
  }

  /** Від `Account`: його видалено. */
  accountErased(account: string): void {
    if (this.#account !== account) return;
    this.#forgetAccount(account);
    this.#tellAccount();
  }

  // Далі — від сторінок входу (`signin.ts`).

  async signInStart(id: string, browser: string): Promise<{ state: string; nonce: string; challenge: string } | Refusal | null> {
    // id пристрою не секрет: вигадане посилання його добових меж не витрачає.
    if (!this.#signIns.has(id)) return null;
    return (await this.#spend({ requests: 1 })) ?? this.#signIns.start(id, browser);
  }

  signInBack(state: string, browser: string): Promise<{ id: string; nonce: string; verifier: string } | null> {
    return this.#signIns.back(state, browser);
  }

  async signInAnswer(id: string, result: { account: string } | { error: "denied" | "failed" }): Promise<string | null> {
    const url = await this.#signIns.answer(id, result);
    await this.#wake();
    return url;
  }

  // ---------- кілька комп’ютерів: виклики ----------

  /** Запит від головного. Дозвіл перевіряється за записом цього комп’ютера, а потім ще й у застосунку. */
  async #peer(request: Request): Promise<Response> {
    const header = (name: string) => request.headers.get(`x-slicenv-${name}`) ?? "";
    const grant = header("grant");
    const live = () => !request.signal.aborted && tier(this.env, this.#device) !== "denied" && this.#computers.allows(header("home"), header("by"), grant);
    if (!live()) return fail(410, "gone");
    const read = await this.#read(request);
    if (read instanceof Response) return read;
    if (!live()) return fail(410, "gone");
    // Сповіщення йде всім: вимкнений комп’ютер на нього не витрачається.
    if (read.rpc.id === undefined && !this.#socket()) return new Response(null, { status: 202 });
    return this.#local(request, read.rpc, read.body, { grant, live }, decodeURIComponent(header("computer")));
  }

  /**
   * Запит від Claude, чий головний — цей пристрій, коли застосунок підтримує кілька комп’ютерів або їх
   * уже кілька. `null` — виконати тут, як завжди.
   */
  async #group(request: Request, rpc: Rpc, body: string, login: Login): Promise<Response | null> {
    const { by, live } = login;
    const version = request.headers.get("mcp-protocol-version");
    const headers: Record<string, string> = { "cache-control": "no-store" };
    const json = (reply: object) => Response.json(reply, { headers });
    const problem = (why: string, computer?: string) => json(offlineReply(rpc, version, {}, why, computer));
    const members = this.#computers.members(by);
    const able = this.#computers.capable;

    if (rpc.id === undefined) {
      // Без номера бувають лише сповіщення: виклик інструмента так виконали б усі комп’ютери одразу.
      if (!rpc.method.startsWith("notifications/")) {
        const error = { code: -32600, message: "a request needs an id" };
        return Response.json({ jsonrpc: "2.0", id: null, error }, { status: 400, headers });
      }
      if (members.length === 0) return null;
      // Чий це номер запиту, знає лише той, хто його виконує: сповіщення отримують усі.
      const [own, ...others] = this.#computers.list(members);
      await Promise.allSettled([
        this.#socket() && this.#local(request, rpc, body, login, own!.name),
        ...others.map((c) => this.#forward(request, rpc, body, by, c.member!, c.name)),
      ]);
      return new Response(null, { status: 202 });
    }

    const args = rpc.params?.["arguments"] as Record<string, unknown> | null | undefined;
    const call = rpc.method === "tools/call";
    // Названо будь-що, навіть `null` чи порожній рядок, — комп’ютер уже не вибирається сам.
    const named = call && typeof args === "object" && args !== null && "computer" in args;
    const own = call && ["list_computers", ...(able ? ["add_computer"] : [])].find((name) => name === rpc.params?.["name"]);
    const listing = ["initialize", "tools/list", "server/discover"].includes(rpc.method);
    if (members.length === 0) {
      // Останній комп’ютер прибрано, а Claude ще пам’ятає інструменти групи.
      const ours = own || named || (able && listing);
      if (!ours) return null;
    }

    const statuses = async () => {
      const known = await this.#statuses(members);
      const on = (c: Computer) => (c.member ? (known.get(c.member.device)?.online ?? null) : this.#socket() !== null);
      return { known, list: this.#computers.list(this.#computers.members(by)).map((c) => ({ ...c, online: on(c) })) };
    };

    if (own || listing || rpc.method === "ping") {
      const refusal = await this.#spend({ requests: 1 });
      // Денна межа головного не стосується приєднаних: у них свої.
      if (own && refusal && (refusal !== "device-limit" || own === "add_computer")) return problem(REFUSED[refusal]);
      if (!live()) return problem(REVOKED);
      if (rpc.method === "ping") return json(offlineReply(rpc, version, {}, ""));
      if (own === "add_computer") {
        const added = await this.#add(login, args?.["code"]);
        if (added === null) return problem(REVOKED);
        return typeof added === "string" ? problem(REFUSALS[added]) : json(textReply(rpc, version, askedText(added.number)));
      }
      const { known, list } = await statuses();
      if (!live()) return problem(REVOKED);
      if (own) {
        const computers = list.map(({ name, online }) => ({ name, online: online ?? "unknown" }));
        const reply = textReply(rpc, version, JSON.stringify({ computers }), { computers });
        // Потоку подій поза запитом тут немає, тож про нові інструменти каже ця відповідь. Клієнт 2026-07-28
        // таких сповіщень поза підпискою не чекає: його переліки й так мають `ttlMs: 0`.
        const notify = this.#computers.isStale(by) && !isStateless(version) && request.headers.get("accept")?.includes("text/event-stream");
        if (!notify) return json(reply);
        const text = event({ jsonrpc: "2.0", method: "notifications/tools/list_changed" }) + event(reply);
        return new Response(text, { headers: { ...headers, "content-type": "text/event-stream" } });
      }
      if (rpc.method === "initialize") headers["mcp-session-id"] = crypto.randomUUID();
      // Чиї інструменти дізнатися не вдалося, через того чат має перечитати перелік ще раз.
      if (rpc.method === "tools/list" && list.every((c) => c.online !== null)) this.#computers.listRead(by);
      const saved = list.map((c) => (c.member ? known.get(c.member.device)?.offline : this.ctx.storage.kv.get<string>("offline")) ?? "{}");
      return json(offlineReply(rpc, version, groupReplies(list, saved, able), OFFLINE));
    }

    let target: Computer | undefined;
    if (named) {
      const list = this.#computers.list(members);
      target = find(list, args!["computer"]);
      if (!target) return problem(unknown(list));
    } else {
      const { list } = await statuses();
      const on = list.filter((c) => c.online);
      // Далі до самого пересилання `await` немає, а перелік щойно прочитано.
      if (!live()) return problem(REVOKED);
      if (call && on.length > 1) return problem(choose(on));
      if ((call || on.length === 0) && list.some((c) => c.online === null)) return problem(unsure(list));
      // Решта методів стану не мають: відповість будь-який увімкнений.
      target = on[0];
      if (!target) return problem(OFFLINE);
    }
    // Застосунок свого імені в аргументах не чекає.
    if (named) {
      const message = JSON.parse(body) as { params: { arguments: Record<string, unknown> } };
      delete message.params.arguments["computer"];
      body = JSON.stringify(message);
    }
    if (target.member) return this.#forward(request, rpc, body, by, target.member, target.name);
    return this.#local(request, rpc, body, login, target.name);
  }

  /** Передає запит приєднаному комп’ютеру. Рахує й обмежує його той, хто виконує. */
  async #forward(request: Request, rpc: Rpc, body: string, by: string, member: Member, name: string): Promise<Response> {
    const version = request.headers.get("mcp-protocol-version");
    const answer = (why: string) =>
      rpc.id === undefined
        ? new Response(null, { status: 202 })
        : Response.json(offlineReply(rpc, version, {}, why, ranOn(name)), { headers: { "cache-control": "no-store" } });
    // Заголовки клієнта сюди не потрапляють, крім `mcp-*`: підробити `x-slicenv-*` не можна.
    const headers = new Headers([...request.headers].filter(([k]) => k.startsWith("mcp-")));
    headers.set("x-slicenv-home", this.#device);
    headers.set("x-slicenv-by", by);
    headers.set("x-slicenv-grant", member.grant);
    headers.set("x-slicenv-computer", encodeURIComponent(name));
    // Подія `abort`, що вже сталася, слухачів не кличе.
    if (request.signal.aborted) return answer(LOST);

    const abort = new AbortController();
    let stopped: string | null = null;
    let close: (why?: string) => void = () => {};
    const forward: Forward = {
      device: member.device,
      by,
      stop: (why) => {
        stopped = why;
        close(why);
        abort.abort();
      },
    };
    this.#forwards.add(forward);
    const done = () => this.#forwards.delete(forward);
    request.signal.addEventListener("abort", () => {
      done();
      abort.abort();
    });
    const late = setTimeout(() => forward.stop(LOST), TIMES.forwardMs);
    let response: Response;
    try {
      response = await this.#peerOf(member.device).fetch("https://slicenv.internal/peer", { method: "POST", headers, body, signal: abort.signal });
    } catch {
      done();
      return answer(stopped ?? LOST);
    } finally {
      clearTimeout(late);
    }
    if (response.status === 410) {
      done();
      this.#computers.remove((m) => m.device === member.device && m.grant === member.grant);
      this.#later(() => this.#tellComputers());
      return answer(unknown(this.#computers.list(this.#computers.members(by))));
    }
    if (stopped !== null) {
      await response.body?.cancel().catch(() => {});
      return answer(stopped);
    }
    // Відповідь без потоку вже готова цілком: обривати в ній нічого.
    const sse = response.headers.get("content-type")?.startsWith("text/event-stream") ?? false;
    if (!response.body || !sse || rpc.id === undefined) {
      done();
      return response;
    }

    // Власний потік, а не чужий як є: після «Прибрати» чи «Відключити» клієнт має почути причину.
    const reader = response.body.getReader();
    const stream = new ReadableStream<Uint8Array>({
      start: (sink) => {
        close = (why) => {
          close = () => {};
          done();
          try {
            if (why !== undefined) sink.enqueue(encoder.encode(event(offlineReply(rpc, version, {}, why, ranOn(name)))));
            sink.close();
          } catch {
            // Клієнт уже пішов.
          }
        };
        if (stopped !== null) close(stopped);
      },
      pull: async (sink) => {
        try {
          const { done: end, value } = await reader.read();
          if (end) close();
          else if (stopped === null) sink.enqueue(value);
        } catch {
          close(LOST);
        }
      },
      cancel: async () => {
        done();
        await reader.cancel().catch(() => {});
        abort.abort();
      },
    });
    return new Response(stream, { status: response.status, headers: response.headers });
  }

  // ---------- застосунок ----------

  #connect(request: Request, device: Uint8Array): Response {
    const client = clientHash(request)!;
    const { kv } = this.ctx.storage;
    const pinned = kv.get<Uint8Array>("device");
    // Двоє нових водночас: закріпить лише перший.
    if (pinned && !sameHash(pinned, device)) return fail(401, "unauthorized");
    if (!pinned) kv.put("device", device);
    const previous = kv.get<Uint8Array>("client");
    // Новий токен клієнта діє одразу, старий із цієї миті недійсний.
    if (!previous || !sameHash(previous, client)) kv.put("client", client);

    for (const old of this.ctx.getWebSockets()) {
      const { link } = old.deserializeAttachment() as { link: string };
      this.#drop(link);
      old.close(CLOSE_REPLACED, "replaced");
    }
    const pair = new WebSocketPair();
    this.ctx.acceptWebSocket(pair[1]);
    pair[1].serializeAttachment({ link: crypto.randomUUID() });
    return new Response(null, { status: 101, webSocket: pair[0] });
  }

  #socket(): { ws: WebSocket; link: string } | null {
    const ws = this.ctx.getWebSockets().find((s) => s.readyState === WebSocket.OPEN);
    return ws ? { ws, link: (ws.deserializeAttachment() as { link: string }).link } : null;
  }

  #send(link: string, frame: ToApp | Uint8Array): boolean {
    const socket = this.#socket();
    if (socket?.link !== link) return false;
    try {
      socket.ws.send(frame instanceof Uint8Array ? frame : JSON.stringify(frame));
      return true;
    } catch {
      return false;
    }
  }

  async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    const { link } = ws.deserializeAttachment() as { link: string };
    let frame: FromApp;
    try {
      if (typeof message !== "string") throw new Error();
      frame = JSON.parse(message) as FromApp;
      if (typeof frame !== "object" || frame === null) throw new Error();
    } catch {
      this.#hangUp(ws, link);
      return;
    }
    if (frame.t === "hello") {
      const text = JSON.stringify(frame.offline ?? {});
      if (text.length < 1_000_000 && this.ctx.storage.kv.get("offline") !== text) {
        this.ctx.storage.kv.put("offline", text);
      }
    }
    if (!("id" in frame) || typeof frame.id !== "number") {
      if (this.ctx.storage.kv.get("oauth") && this.#socket()?.link === link) await this.#onShared(frame);
      return;
    }
    const call = this.#calls.get(frame.id);
    const upload = this.#uploads.get(frame.id);
    if (call?.link === link) this.#onCall(frame, call);
    else if (upload?.link === link) this.#onUpload(frame, upload);
  }

  webSocketClose(ws: WebSocket, code: number): void {
    this.#drop((ws.deserializeAttachment() as { link: string }).link);
    // 1005, 1006 і 1015 лише описують обрив, надсилати їх не можна.
    if (code >= 1000 && code < 5000 && ![1004, 1005, 1006, 1015].includes(code)) ws.close(code);
    else ws.close();
    this.#parted();
  }

  webSocketError(ws: WebSocket): void {
    this.#drop((ws.deserializeAttachment() as { link: string }).link);
    this.#parted();
  }

  /** Комп’ютери, до яких приєднано цей, показують, що його вимкнено. */
  #parted(): void {
    if (this.#socket() === null && this.#computers.homes().length > 0) this.#later(() => this.#greetHomes());
  }

  #hangUp(ws: WebSocket, link: string): void {
    this.#drop(link);
    ws.close(CLOSE_RETRY, "retry");
    this.#parted();
  }

  /** Підключення `link` зникло: усе, що від нього чекали, завершується помилкою. */
  #drop(link: string): void {
    for (const call of this.#calls.values()) {
      if (call.link !== link) continue;
      call.lost = true;
      call.ack.resolve("lost");
      call.head.resolve("lost");
      call.finish(LOST);
    }
    for (const upload of this.#uploads.values()) {
      if (upload.link === link) this.#failUpload(upload, OFFLINE_UPLOAD);
    }
  }

  #id(): number {
    this.#next = (this.#next + 1) >>> 0;
    return this.#next;
  }

  // ---------- MCP ----------

  async #mcp(request: Request, login?: Login): Promise<Response> {
    const read = await this.#read(request);
    if (read instanceof Response) return read;
    const { rpc, body } = read;
    // Доки йшло тіло запиту, Claude могли відключити.
    if (login && !login.live()) return unauthorized(new URL(request.url), true);
    if (login && (this.#computers.capable || this.#computers.grouped)) {
      const reply = await this.#group(request, rpc, body, login);
      if (reply) return reply;
    }
    return this.#local(request, rpc, body, login);
  }

  /** Тіло запиту й JSON-RPC у ньому, або відмова. */
  async #read(request: Request): Promise<{ rpc: Rpc; body: string } | Response> {
    // Потоку без запиту й сесій на сервері немає: стан живе в застосунку.
    if (request.method !== "POST") return fail(405, "use POST", { allow: "POST" });
    if (!this.#requests.hit()) return fail(429, "too many requests");
    if (declaredLength(request) === undefined) return fail(400, "bad content-length");
    const body = await readText(request, LIMITS.requestBytes);
    if (body === null) return fail(413, "request is too large");
    const rpc = parseRpc(body);
    if (!rpc) {
      return Response.json(
        { jsonrpc: "2.0", id: null, error: { code: -32600, message: "expected one JSON-RPC request" } },
        { status: 400 },
      );
    }
    return { rpc, body };
  }

  /** Виконує запит застосунок цього пристрою. `computer` — його назва, коли комп’ютерів кілька. */
  async #local(request: Request, rpc: Rpc, body: string, access?: Access, computer?: string): Promise<Response> {
    const grant = access?.grant;
    const refusal = await this.#spend({ requests: 1 });
    const notification = rpc.id === undefined;
    const busy = [...this.#calls.values()].filter((c) => c.notification === notification).length;
    if (busy >= (notification ? LIMITS.notifications : LIMITS.requests)) return fail(429, "too many concurrent requests");

    // Сесію видає релей лише для того, щоб скасування не зачепило однаковий номер іншого чату.
    const given = request.headers.get("mcp-session-id") ?? "";
    const session =
      rpc.method === "initialize" ? crypto.randomUUID() : /^[\x21-\x7e]{1,128}$/.test(given) ? given : "";
    const headers: Record<string, string> = { "cache-control": "no-store" };
    if (rpc.method === "initialize") headers["mcp-session-id"] = session;

    const version = request.headers.get("mcp-protocol-version");
    const note = computer === undefined ? undefined : ranOn(computer);
    const unavailable = (why: string) => {
      if (rpc.id === undefined) return new Response(null, { status: 202 });
      const offline = JSON.parse(this.ctx.storage.kv.get<string>("offline") ?? "{}") as Record<string, unknown>;
      const named = computer !== undefined && why === OFFLINE ? turnedOff(computer) : why;
      return Response.json(offlineReply(rpc, version, offline, named, note), { headers });
    };

    if (refusal) return unavailable(REFUSED[refusal]);
    // Після останнього `await`: звідси до `#calls` і `#send` усе відбувається одразу, а далі відключення обриває виклик.
    if (request.signal.aborted) return unavailable(LOST);
    if (access && !access.live()) return unavailable(REVOKED);
    const socket = this.#socket();
    if (!socket) return unavailable(OFFLINE);
    const id = this.#id();
    const started = Date.now();
    const call: Call = {
      link: socket.link,
      grant,
      notification,
      ack: new Signal(),
      head: new Signal(),
      early: [],
      bytes: 0,
      ended: false,
      lost: false,
      finish: () => {},
    };
    let cancelled = false;
    const release = () => {
      if (this.#calls.delete(id)) this.#took(started);
    };
    const cancel = () => {
      if (cancelled || call.ended) return;
      cancelled = true;
      this.#send(call.link, { t: "cancel", id });
      release();
    };
    this.#calls.set(id, call);
    request.signal.addEventListener("abort", () => {
      call.sink = undefined;
      call.finish();
      cancel();
    });
    const forwarded = [...request.headers].filter(([k]) => k.startsWith("mcp-") && k !== "mcp-session-id");
    const req: ToApp = {
      t: "req", id, session, headers: Object.fromEntries(forwarded), body, ...(grant && { grant }), ...(computer && { computer }),
    };
    if (!this.#send(call.link, req)) {
      release();
      return unavailable(OFFLINE);
    }
    const ack = await call.ack.within(TIMES.ackMs);
    if (ack !== true) {
      release();
      // Сокет відкритий, а застосунок мовчить: сон комп’ютера чи обрив без FIN.
      if (ack === null && this.#socket()?.link === call.link) this.#hangUp(socket.ws, call.link);
      return unavailable(OFFLINE);
    }
    const head = await call.head.within(TIMES.headMs);
    if (head === "lost") {
      release();
      return unavailable(LOST);
    }
    if (rpc.id === undefined) {
      release();
      return new Response(null, { status: head?.status ?? 202 });
    }
    const { status, type } = head ?? { status: 200, type: "text/event-stream" };
    const sse = type.startsWith("text/event-stream");
    const body$ = this.#stream(call, rpc, version, sse, release, cancel, note);
    return new Response(body$, { status, headers: { ...headers, "content-type": type } });
  }

  #stream(
    call: Call,
    rpc: Rpc,
    version: string | null,
    sse: boolean,
    release: () => void,
    cancel: () => void,
    note?: string,
  ): ReadableStream<Uint8Array> {
    let ping: ReturnType<typeof setInterval> | null = null;
    let deadline: ReturnType<typeof setTimeout> | null = null;
    const stop = () => {
      clearInterval(ping);
      clearTimeout(deadline);
    };
    return new ReadableStream<Uint8Array>({
      start: (sink) => {
        call.sink = sink;
        call.finish = (why) => {
          stop();
          release();
          if (call.sink !== sink) return;
          call.sink = undefined;
          try {
            if (why !== undefined && sse) {
              sink.enqueue(encoder.encode(event(offlineReply(rpc, version, {}, why, note))));
            }
            sink.close();
          } catch {
            // Клієнт уже закрив потік: відповідати нікому.
          }
        };
        for (const text of call.early.splice(0)) this.#push(call, text);
        if (call.ended) return call.finish();
        if (call.lost) return call.finish(LOST);
        if (sse) {
          ping = setInterval(() => {
            if (this.#write(call, encoder.encode(": ping\n\n"))) return;
            stop();
            cancel();
          }, TIMES.pingMs);
        }
        deadline = setTimeout(() => {
          cancel();
          call.finish(TIMEOUT);
        }, TIMES.requestMs);
      },
      cancel: () => {
        // Claude скасував виклик або закрив з’єднання.
        call.sink = undefined;
        stop();
        cancel();
      },
    });
  }

  /** `false` — потік уже закрито: клієнт пішов, а подія про це ще не дійшла. */
  #write(call: Call, bytes: Uint8Array): boolean {
    try {
      call.sink?.enqueue(bytes);
      return call.sink !== undefined;
    } catch {
      call.sink = undefined;
      return false;
    }
  }

  #push(call: Call, text: string): void {
    const bytes = encoder.encode(text);
    call.bytes += bytes.byteLength;
    if (call.bytes > LIMITS.responseBytes) call.finish(TIMEOUT);
    else this.#write(call, bytes);
  }

  #onCall(frame: FromApp, call: Call): void {
    switch (frame.t) {
      case "ack":
        return call.ack.resolve(true);
      case "head":
        return call.head.resolve({ status: frame.status, type: frame.type });
      case "data":
        if (call.sink) this.#push(call, frame.text);
        else if (call.early.length < 64) call.early.push(frame.text);
        return;
      case "end":
        call.ended = true;
        call.finish();
        return;
    }
  }

  // ---------- файл моделі ----------

  async #upload(request: Request, key: string): Promise<Response> {
    if (request.method !== "PUT" && request.method !== "POST") return fail(405, "use PUT", { allow: "PUT, POST" });
    if (!/^[0-9a-f]{64}$/.test(key)) return fail(404, "not found");
    // Ідентифікатор пристрою не секрет. Вигаданий ключ не чіпає ні застосунку, ні меж справжніх передач.
    const client = this.ctx.storage.kv.get<Uint8Array>("client");
    if (!client || !(await sealed(key, client))) {
      return this.#badKeys.hit() ? fail(403, "bad upload address: call create_upload again") : fail(429, "too many failed attempts");
    }
    const size = declaredLength(request);
    if (size === undefined) return fail(400, "bad content-length");
    if (!this.#uploadRate.hit()) return fail(429, "too many uploads");
    const tooLarge = () => fail(413, `file is larger than ${LIMITS.uploadBytes / 1024 / 1024} MB`);
    if (size !== null && size > LIMITS.uploadBytes) return tooLarge();
    if (!request.body || size === 0) return fail(400, "empty body");

    const refusal = await this.#spend({ uploads: 1, mb: Math.ceil((size ?? LIMITS.uploadBytes) / MB) });
    if (refusal) return refuse(refusal);
    if (this.#uploads.size >= LIMITS.uploads) return fail(429, "another upload is running");
    const socket = this.#socket();
    if (!socket) return fail(OFFLINE_UPLOAD.status, OFFLINE_UPLOAD.error);
    const { link } = socket;
    const id = this.#id();
    const upload: Upload = { link, ready: new Signal(), done: new Signal(), acked: 0, moved: new Signal() };
    this.#uploads.set(id, upload);
    let finished = false;
    try {
      // Ключ перевіряє застосунок і лише раз; до його згоди з тіла нічого не читаємо.
      if (!this.#send(link, { t: "up_begin", id, key, size })) return fail(OFFLINE_UPLOAD.status, OFFLINE_UPLOAD.error);
      const ready = await upload.ready.within(TIMES.ackMs);
      if (ready === null) return fail(504, "Slicenv does not answer");
      if (ready !== true) return fail(ready.status, ready.error);

      const reader = request.body.getReader({ mode: "byob" });
      let sent = 0;
      for (;;) {
        const read = new Signal<ReadableStreamReadResult<Uint8Array> | "broken">();
        reader
          .readAtLeast(LIMITS.chunkBytes, new Uint8Array(LIMITS.chunkBytes))
          .then(read.resolve, () => read.resolve("broken"));
        const chunk = await read.within(TIMES.uploadIdleMs);
        if (chunk === null) return fail(408, "upload stalled");
        if (chunk === "broken") return fail(400, "upload was interrupted");
        const data = chunk.value;
        if (data && data.byteLength > 0) {
          sent += data.byteLength;
          if (sent > LIMITS.uploadBytes) return tooLarge();
          const frame = new Uint8Array(4 + data.byteLength);
          new DataView(frame.buffer).setUint32(0, id, true);
          frame.set(data, 4);
          if (!this.#send(link, frame)) return fail(OFFLINE_UPLOAD.status, OFFLINE_UPLOAD.error);
        }
        // Наступний шматок читаємо, лише коли він уміститься у вікно: далі протитиск іде в TCP до curl.
        while (!upload.failure && sent - upload.acked > LIMITS.windowBytes - LIMITS.chunkBytes) {
          upload.moved = new Signal();
          if ((await upload.moved.within(TIMES.uploadIdleMs)) === null) return fail(504, "Slicenv does not answer");
        }
        if (upload.failure) return fail(upload.failure.status, upload.failure.error);
        if (chunk.done) break;
      }
      this.#send(link, { t: "up_end", id });
      const done = await upload.done.within(TIMES.uploadFinishMs);
      if (done === null) return fail(504, "Slicenv does not answer");
      finished = true;
      if (done instanceof UploadFailure) return fail(done.status, done.error);
      return Response.json(done, { headers: { "cache-control": "no-store" } });
    } finally {
      this.#uploads.delete(id);
      if (!finished) this.#send(link, { t: "up_abort", id });
    }
  }

  #failUpload(upload: Upload, failure: UploadFailure): void {
    upload.failure = failure;
    upload.ready.resolve(failure);
    upload.done.resolve(failure);
    upload.moved.resolve();
  }

  #onUpload(frame: FromApp, upload: Upload): void {
    switch (frame.t) {
      case "up_ready":
        return upload.ready.resolve(true);
      case "up_ack":
        upload.acked = Math.max(upload.acked, frame.bytes);
        return upload.moved.resolve();
      case "up_done":
        return upload.done.resolve(frame.result);
      case "up_fail":
        return this.#failUpload(upload, new UploadFailure(frame.status, frame.error));
    }
  }
}
