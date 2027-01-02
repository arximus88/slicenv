//! Акаунт: комп’ютери однієї людини (docs/ACCOUNT.md). Він лише знайомить їх між собою: доступу не дає, викликів
//! не передає, а зв’язок після «Додати» той самий, що й після коду з чату (`computers.ts`).
import { DurableObject } from "cloudflare:workers";
import { base64url, randomHex, sameHash, sha256 } from "./http";

const DAY = 24 * 3600_000;
/** Комп’ютерів в акаунті. */
export const MAX_ACCOUNT = 10;
/** Акаунт, жоден комп’ютер якого стільки не підключався, зникає. */
const FORGOTTEN_MS = 180 * DAY;
const LOGIN_MS = 5 * 60_000;
const CODE_MS = 2 * 60_000;
/** Стільки запис комп’ютера може випереджати його власну пам’ять про акаунт. */
const SETTLING_MS = 60_000;

interface Entry {
  device: string;
  name: string;
  /** Коли ввійшов. */
  since: number;
}

/**
 * Один акаунт Google. Назва об’єкта — HMAC від `sub`, тож чий він, із бази не видно. Тут лише id пристроїв, їхні назви
 * й час. Кличуть його тільки об’єкти пристроїв, і кожен — лише від свого імені: хто він, доводить секрет його WebSocket.
 */
export class Account extends DurableObject<Env> {
  #kv = this.ctx.storage.kv;

  #entries(): Entry[] {
    return this.#kv.get<Entry[]>("computers") ?? [];
  }

  /** `false` — місць немає. Решті про нього скаже сам комп’ютер (`poke`), коли теж запам’ятає акаунт. */
  async join(device: string, name: string): Promise<boolean> {
    const rest = this.#entries().filter((e) => e.device !== device);
    if (rest.length >= MAX_ACCOUNT) return false;
    this.#kv.put("computers", [...rest, { device, name, since: Date.now() }]);
    await this.#seen();
    return true;
  }

  /** Комп’ютер підключився чи змінив назву. `false` — його тут уже немає. */
  async touch(device: string, name: string): Promise<boolean> {
    const entries = this.#entries();
    const own = entries.find((e) => e.device === device);
    if (!own) return false;
    await this.#seen();
    if (own.name !== name) {
      this.#kv.put("computers", entries.map((e) => (e === own ? { ...e, name } : e)));
      this.poke(device);
    }
    return true;
  }

  /** Решта комп’ютерів; `null` — той, хто питає, тут не записаний. */
  others(device: string): { device: string; name: string }[] | null {
    const entries = this.#entries();
    if (!entries.some((e) => e.device === device)) return null;
    return entries.filter((e) => e.device !== device).map(({ device, name }) => ({ device, name }));
  }

  /** Комп’ютер вийшов. Останній забирає із собою й акаунт. */
  async leave(device: string): Promise<void> {
    const entries = this.#entries();
    const rest = entries.filter((e) => e.device !== device);
    if (rest.length === entries.length) return;
    if (rest.length === 0) return this.#forget();
    this.#kv.put("computers", rest);
    this.poke(device);
  }

  /** Комп’ютер свого запису не підтверджує. Щойно доданий лишається: він міг ще не встигнути. */
  async drop(device: string): Promise<void> {
    const own = this.#entries().find((e) => e.device === device);
    if (own && own.since <= Date.now() - SETTLING_MS) await this.leave(device);
  }

  /** «Видалити акаунт». `false` — його вже немає. */
  async erase(device: string): Promise<boolean> {
    const entries = this.#entries();
    if (!entries.some((e) => e.device === device)) return false;
    await this.#forget();
    // Не дійшло — той комп’ютер дізнається, щойно підключиться.
    this.#tell(entries, device, (stub) => stub.accountErased(this.#name));
    return true;
  }

  /** У комп’ютера змінилося те, що бачать інші: вони перечитають перелік. */
  poke(device: string): void {
    this.#tell(this.#entries(), device, (stub) => stub.accountChanged(this.#name));
  }

  override async alarm(): Promise<void> {
    await this.#forget();
  }

  get #name(): string {
    return this.ctx.id.name ?? "";
  }

  #tell(entries: Entry[], except: string, say: (stub: ReturnType<Env["DEVICE"]["getByName"]>) => Promise<void>): void {
    const others = entries.filter((e) => e.device !== except);
    this.ctx.waitUntil(Promise.allSettled(others.map(async (e) => say(this.env.DEVICE.getByName(e.device)))));
  }

  /** Відсуває строк забуття, але не частіше ніж раз на добу. */
  async #seen(): Promise<void> {
    const at = await this.ctx.storage.getAlarm();
    if (at === null || at - Date.now() < FORGOTTEN_MS - DAY) await this.ctx.storage.setAlarm(Date.now() + FORGOTTEN_MS);
  }

  async #forget(): Promise<void> {
    await this.ctx.storage.deleteAlarm();
    await this.ctx.storage.deleteAll();
  }
}

// ---------- вхід, що триває ----------

interface SignIn {
  id: string;
  /** PKCE між застосунком і цим сервером; з Google — окремий. */
  challenge: string;
  /** Ним застосунок упізнає свою відповідь. */
  state: string;
  port: number;
  expires: number;
  /** Людину надіслано до Google. */
  google?: { state: Uint8Array; browser: Uint8Array; nonce: string; verifier: string };
  /** Google уже відповів: друга відповідь не приймається. */
  returned?: true;
  code?: { hash: Uint8Array; account: string };
}

const HEX64 = /^[0-9a-f]{64}$/;

/**
 * Вхід живе в об’єкті пристрою, який його почав: код, виданий іншому, тут звірити ні з чим. Хеші рахуються до читання
 * стану, а далі `await` немає, тож дві одночасні спроби не пройдуть обидві.
 */
export class SignIns {
  constructor(
    readonly kv: SyncKvStorage,
    readonly device: string,
  ) {}

  #get(): SignIn | null {
    const login = this.kv.get<SignIn>("sign-in");
    if (!login) return null;
    if (login.expires > Date.now()) return login;
    this.kv.delete("sign-in");
    return null;
  }

  /**
   * Новий вхід замість попереднього; повертає те, що стоїть у посиланні для браузера. Адреси повернення застосунок не
   * каже: лише порт, а решта завжди `http://127.0.0.1/account`.
   */
  begin(challenge: unknown, state: unknown, port: unknown): { login: string; expires_in: number } | null {
    if (typeof challenge !== "string" || !/^[A-Za-z0-9_-]{43}$/.test(challenge)) return null;
    if (typeof state !== "string" || !HEX64.test(state)) return null;
    if (typeof port !== "number" || !Number.isInteger(port) || port < 1024 || port > 65535) return null;
    const id = randomHex(16);
    this.kv.put<SignIn>("sign-in", { id, challenge, state, port, expires: Date.now() + LOGIN_MS });
    return { login: `${this.device}_${id}`, expires_in: LOGIN_MS / 1000 };
  }

  /** Коли запис стане зайвим; `undefined` — його немає. */
  get expires(): number | undefined {
    return this.#get()?.expires;
  }

  stop(): void {
    this.kv.delete("sign-in");
  }

  has(id: string): boolean {
    return this.#get()?.id === id;
  }

  /** Браузер відкрив посилання. */
  async start(id: string, browser: string): Promise<{ state: string; nonce: string; challenge: string } | null> {
    const [state, nonce, verifier] = [`${this.device}_${randomHex(32)}`, randomHex(32), randomHex(32)];
    const hashes = { state: await sha256(state), browser: await sha256(browser) };
    const challenge = base64url(await sha256(verifier));
    const login = this.#get();
    if (!login || login.id !== id || login.returned) return null;
    this.kv.put<SignIn>("sign-in", { ...login, google: { ...hashes, nonce, verifier } });
    return { state, nonce, challenge };
  }

  /** Google повернув браузер. Приймається один раз і лише той браузер, що починав. */
  async back(state: string, browser: string): Promise<{ id: string; nonce: string; verifier: string } | null> {
    const [stateHash, browserHash] = [await sha256(state), await sha256(browser)];
    const login = this.#get();
    if (!login?.google || !sameHash(login.google.state, stateHash) || !sameHash(login.google.browser, browserHash)) return null;
    const { nonce, verifier } = login.google;
    const { google: _, ...rest } = login;
    this.kv.put<SignIn>("sign-in", { ...rest, returned: true });
    return { id: login.id, nonce, verifier };
  }

  /** Адреса застосунку з одноразовим кодом або з причиною, чому його немає. */
  async answer(id: string, result: { account: string } | { error: "denied" | "failed" }): Promise<string | null> {
    const code = randomHex(32);
    const hash = await sha256(code);
    const login = this.#get();
    if (!login || login.id !== id || !login.returned || login.code) return null;
    const url = new URL(`http://127.0.0.1:${login.port}/account`);
    url.searchParams.set("state", login.state);
    if ("error" in result) {
      this.stop();
      url.searchParams.set("error", result.error);
    } else {
      this.kv.put<SignIn>("sign-in", { ...login, expires: Date.now() + CODE_MS, code: { hash, account: result.account } });
      url.searchParams.set("code", code);
    }
    return url.href;
  }

  /** Акаунт за кодом. Будь-яка спроба, навіть хибна, — остання. */
  async finish(code: unknown, verifier: unknown): Promise<string | null> {
    if (typeof code !== "string" || typeof verifier !== "string") return null;
    const hash = await sha256(code.slice(0, 100));
    const challenge = /^[A-Za-z0-9._~-]{43,128}$/.test(verifier) ? base64url(await sha256(verifier)) : null;
    const login = this.#get();
    if (!login?.code) return null;
    this.stop();
    return sameHash(login.code.hash, hash) && challenge === login.challenge ? login.code.account : null;
  }
}
