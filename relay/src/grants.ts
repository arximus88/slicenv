//! OAuth одного пристрою: вхід, що триває, і видані дозволи. Живе в сховищі його Durable Object,
//! тож токен одного пристрою фізично не має де збігтися з іншим.
//!
//! Токени й код містять ідентифікатор пристрою (за ним воркер знаходить об’єкт) і 256 випадкових
//! бітів; зберігаються лише хеші. Хеш рахується до читання стану, а далі `await` немає: дві
//! одночасні спроби використати той самий код чи токен не пройдуть обидві.
import { base64url, randomHex, sameHash, sha256 } from "./http";

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
export const TTL = {
  /** Скільки чекає підтвердження в Slicenv. */
  loginMs: 5 * MINUTE,
  codeMs: 2 * MINUTE,
  accessMs: 60 * MINUTE,
  /** Без жодного оновлення — дозвіл покинуто. */
  grantMs: 90 * DAY,
  /** Відповідь з новим токеном могла загубитися: стільки попередній ще можна обміняти. */
  graceMs: 60_000,
} as const;
const MAX_GRANTS = 10;

export interface Client {
  id: string;
  /** Домен `client_id`: лише йому й можна вірити. */
  host: string;
  name: string;
}

export interface LoginRequest {
  client: Client;
  redirect: string;
  challenge: string;
  state: string | null;
  resource: string;
  issuer: string;
}

interface Login extends LoginRequest {
  id: string;
  /** Хеш cookie браузера, що почав вхід: чужий не забере відповідь. */
  browser: Uint8Array;
  country: string;
  number: number;
  expires: number;
  /** Дозвіл, який створив застосунок; `null` — відмовлено. */
  grant?: string | null;
  code?: { hash: Uint8Array; expires: number; spent: boolean };
}

interface Grant {
  /** Вигадав застосунок. */
  id: string;
  /**
   * Вигадав сервер під час обміну коду; оновлення токена його не змінює. До нього прив’язано додані комп’ютери:
   * `id` підміняє той, хто керує застосунком. Немає в дозволах, виданих до 0.3.0, — див. `session`.
   */
  session?: string;
  client: string;
  /** Як назвався застосунок; немає в дозволах, виданих до 0.3.0. */
  name?: string;
  resource: string;
  refreshed: number;
  refresh: Uint8Array;
  previous?: Uint8Array;
  access: { hash: Uint8Array; until: number }[];
}

export type Poll =
  | { status: "waiting"; number: number; client: Client }
  | { status: "redirect"; url: string }
  | { status: "gone" };

export interface Tokens {
  access_token: string;
  token_type: "Bearer";
  expires_in: number;
  refresh_token: string;
  scope: string;
}

export const SCOPE = "slicenv";
const HEX = "[0-9a-f]";
const ACCESS = new RegExp(`^slicenv_at_(${HEX}{32})_${HEX}{64}$`);
const REFRESH = new RegExp(`^slicenv_rt_(${HEX}{32})_(${HEX}{32})_${HEX}{64}$`);
const CODE = new RegExp(`^(${HEX}{32})_${HEX}{64}$`);
export const deviceOf = (token: string) => (ACCESS.exec(token) ?? REFRESH.exec(token) ?? CODE.exec(token))?.[1];
export const isAccess = (token: string) => ACCESS.test(token);

/** Адреса повернення з відповіддю; `iss` — захист від підміни сервера (RFC 9207). */
export function callback(login: Pick<LoginRequest, "redirect" | "state" | "issuer">, answer: Record<string, string>): string {
  const url = new URL(login.redirect);
  for (const [key, value] of Object.entries(answer)) url.searchParams.set(key, value);
  if (login.state !== null) url.searchParams.set("state", login.state);
  url.searchParams.set("iss", login.issuer);
  return url.href;
}

export class Grants {
  constructor(
    readonly kv: SyncKvStorage,
    readonly device: string,
    /** Ідентифікатори, зайняті поза цим переліком: дозволи комп’ютерів, до яких приєднано цей. */
    readonly taken: () => string[] = () => [],
  ) {}

  #grants(): Grant[] {
    const now = Date.now();
    return (this.kv.get<Grant[]>("grants") ?? []).filter((g) => now - g.refreshed < TTL.grantMs);
  }

  #save(grants: Grant[]): void {
    this.kv.put("grants", grants);
  }

  #login(): Login | null {
    const login = this.kv.get<Login>("login");
    const until = Math.max(login?.expires ?? 0, login?.code?.expires ?? 0);
    return login && until > Date.now() ? login : null;
  }

  ids(): string[] {
    return this.#grants().map((g) => g.id);
  }

  /** Вхід, якому належить дозвіл; `undefined` — дозволу вже немає. Давнім дозволам дає його тут. */
  session(id: string): string | undefined {
    const grants = this.#grants();
    const grant = grants.find((g) => g.id === id);
    if (grant && grant.session === undefined) {
      grant.session = randomHex(16);
      this.#save(grants);
    }
    return grant?.session;
  }

  /** Чинні входи: який застосунок і з якого домену. */
  logins(): { session: string; name: string; host: string }[] {
    return this.#grants().map(({ id, client, name }) => {
      const host = URL.parse(client)?.host ?? "";
      return { session: this.session(id)!, name: name ?? host, host };
    });
  }

  /** Чи чинний ще вхід із таким `session`. */
  lives(session: string): boolean {
    return this.#grants().some((g) => g.session === session);
  }

  /** Чинний дозвіл удруге не видається: новий вхід успадкував би все, що дозволено старому. */
  #isTaken(id: string): boolean {
    return this.ids().includes(id) || this.taken().includes(id);
  }

  // ---------- вхід ----------

  async begin(request: LoginRequest, browser: string, country: string): Promise<string> {
    const hash = await sha256(browser);
    const id = randomHex(16);
    const number = 10 + (crypto.getRandomValues(new Uint32Array(1))[0]! % 90);
    const login: Login = { ...request, id, browser: hash, country, number, expires: Date.now() + TTL.loginMs };
    this.kv.put("login", login);
    return id;
  }

  /** Кадр для застосунку, доки людина не відповіла. */
  question() {
    const login = this.#login();
    if (!login || login.grant !== undefined) return null;
    const { id, client, country, number, expires } = login;
    return {
      t: "auth_request" as const, id, client: client.name, host: client.host,
      redirect: new URL(login.redirect).hostname, country, number,
      expires_in: Math.max(0, Math.round((expires - Date.now()) / 1000)),
    };
  }

  /** `false` — такого входу вже немає або ідентифікатор дозволу зайнято. */
  decide(id: string, grant: string | null): boolean {
    const login = this.#login();
    if (!login || login.id !== id || login.grant !== undefined || (grant !== null && this.#isTaken(grant))) return false;
    this.kv.put("login", { ...login, grant });
    return true;
  }

  async poll(id: string, browser: string): Promise<Poll> {
    const hash = await sha256(browser);
    const code = `${this.device}_${randomHex(32)}`;
    const codeHash = await sha256(code);
    const login = this.#login();
    if (!login || login.id !== id || !sameHash(login.browser, hash) || login.code) return { status: "gone" };
    if (login.grant === undefined) return { status: "waiting", number: login.number, client: login.client };
    if (login.grant === null) {
      this.kv.delete("login");
      return { status: "redirect", url: callback(login, { error: "access_denied" }) };
    }
    this.kv.put("login", { ...login, code: { hash: codeHash, expires: Date.now() + TTL.codeMs, spent: false } });
    return { status: "redirect", url: callback(login, { code }) };
  }

  // ---------- токени ----------

  async #mint(grant: string) {
    const access = `slicenv_at_${this.device}_${randomHex(32)}`;
    const refresh = `slicenv_rt_${this.device}_${grant}_${randomHex(32)}`;
    const reply: Tokens = {
      access_token: access, token_type: "Bearer", expires_in: TTL.accessMs / 1000, refresh_token: refresh, scope: SCOPE,
    };
    return { reply, access: { hash: await sha256(access), until: Date.now() + TTL.accessMs }, refresh: await sha256(refresh) };
  }

  /** Обмін коду. Будь-яка невдала спроба гасить код, повторна — ще й уже виданий дозвіл. */
  async exchange(form: Record<string, string>): Promise<Tokens | null> {
    const hash = await sha256(form["code"] ?? "");
    const verifier = form["code_verifier"] ?? "";
    const challenge = /^[A-Za-z0-9._~-]{43,128}$/.test(verifier) ? base64url(await sha256(verifier)) : null;
    const minted = await this.#mint(this.#login()?.grant ?? "");
    const login = this.#login();
    if (!login?.grant || !login.code || !sameHash(login.code.hash, hash)) return null;
    if (login.code.spent) {
      this.revoke([login.grant]);
      return null;
    }
    // Схвалили вільний ідентифікатор, а зайняли його вже потім.
    if (this.#isTaken(login.grant)) {
      this.kv.delete("login");
      return null;
    }
    this.kv.put("login", { ...login, code: { ...login.code, spent: true } });
    const same = (key: string, value: string) => form[key] === undefined || form[key] === value;
    if (
      challenge !== login.challenge || form["client_id"] !== login.client.id ||
      !same("redirect_uri", login.redirect) || !same("resource", login.resource) ||
      !minted.reply.refresh_token.includes(`_${login.grant}_`)
    ) return null;
    const { reply, access, refresh } = minted;
    const now = Date.now();
    const grant: Grant = {
      id: login.grant, session: randomHex(16), client: login.client.id, name: login.client.name,
      resource: login.resource, refreshed: now, refresh, access: [access],
    };
    // Понад межу зникає дозвіл, яким найдовше не користувались.
    const rest = this.#grants().sort((a, b) => b.refreshed - a.refreshed);
    this.#save([grant, ...rest.slice(0, MAX_GRANTS - 1)]);
    return reply;
  }

  /**
   * Новий токен замість старого. Ідентифікатор дозволу в токені знає лише той, хто мав один із його
   * токенів, тож відомий дозвіл із нечинним секретом — повтор: дозвіл відкликається цілком.
   */
  async refresh(form: Record<string, string>): Promise<Tokens | null> {
    const token = form["refresh_token"] ?? "";
    const id = REFRESH.exec(token)?.[2] ?? "";
    const hash = await sha256(token);
    const { reply, access, refresh } = await this.#mint(id);
    const grants = this.#grants();
    const grant = grants.find((g) => g.id === id);
    if (!grant) return null;
    const now = Date.now();
    const current = sameHash(grant.refresh, hash);
    const retried = !current && grant.previous !== undefined && sameHash(grant.previous, hash) && now - grant.refreshed < TTL.graceMs;
    if (!current && !retried) {
      this.revoke([id]);
      return null;
    }
    const { client_id: client, resource } = form;
    if ((client !== undefined && client !== grant.client) || (resource !== undefined && resource !== grant.resource)) return null;
    grant.previous = hash;
    grant.refresh = refresh;
    // Повтор не продовжує пільгового часу.
    if (current) grant.refreshed = now;
    // Запити, що вже в дорозі, доживають зі старим токеном.
    grant.access = [access, ...grant.access.filter((a) => a.until > now)].slice(0, 2);
    this.#save(grants);
    return reply;
  }

  /** Чий це токен доступу; `resource` — адреса, на яку він прийшов. */
  async authenticate(token: string, resource: string): Promise<string | null> {
    const hash = await sha256(token);
    const now = Date.now();
    const grant = this.#grants().find((g) => g.access.some((a) => a.until > now && sameHash(a.hash, hash)));
    return grant && grant.resource === resource ? grant.id : null;
  }

  /**
   * Дозвіл, якому належить токен: відкликати може лише той, хто його має. Замінений токен оновлення — теж: його
   * ще можна обміняти, а ідентифікатор дозволу знає лише той, хто мав один із токенів (як у `refresh`).
   */
  async owner(token: string): Promise<string | null> {
    const hash = await sha256(token);
    const id = REFRESH.exec(token)?.[2];
    const mine = (g: Grant) => g.id === id || g.access.some((a) => sameHash(a.hash, hash));
    return this.#grants().find(mine)?.id ?? null;
  }

  revoke(ids: string[]): void {
    this.#save(this.#grants().filter((g) => !ids.includes(g.id)));
    // Схвалений, але ще не завершений вхід — теж дозвіл.
    const grant = this.#login()?.grant;
    if (grant && ids.includes(grant)) this.kv.delete("login");
  }
}
