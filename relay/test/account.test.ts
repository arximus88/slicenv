//! Вхід через Google: повний шлях із підставним Google і кожна відмова. Справжнього Google тут немає.
import { afterAll, afterEach, beforeAll, expect, setDefaultTimeout, test } from "bun:test";
import { verified } from "../src/google";
import { closeApps, hex, serve, type Server, until } from "./harness";
import { b64, BASE, call, connect, freshIp, PORT, Shared, startClients, VARS } from "./shared";

const GOOGLE_PORT = PORT + 2;
const CLIENT_ID = "test.apps.googleusercontent.com";
const SECRET = "google-secret";
const SETTINGS = {
  GOOGLE_CLIENT_ID: CLIENT_ID,
  GOOGLE_CLIENT_SECRET: SECRET,
  ACCOUNT_KEY: hex(32),
  GOOGLE_TEST_ORIGIN: `http://127.0.0.1:${GOOGLE_PORT}`,
};

/** Що підставний Google зробить із наступним `id_token`. */
let forge: (claims: Record<string, unknown>) => object | string = (claims) => claims;
const asked: URLSearchParams[] = [];
const fake = Bun.serve({
  hostname: "127.0.0.1",
  port: GOOGLE_PORT,
  async fetch(request) {
    const form = new URLSearchParams(await request.text());
    asked.push(form);
    // Код підставного Google — те, що він «запам’ятав»: хто ввійшов, nonce і PKCE.
    const { sub, nonce, challenge } = JSON.parse(Buffer.from(form.get("code")!, "base64url").toString());
    const proof = b64(new Bun.CryptoHasher("sha256").update(form.get("code_verifier")!).digest());
    if (proof !== challenge || form.get("client_secret") !== SECRET || form.get("redirect_uri") !== `${BASE}/account/callback`) {
      return Response.json({ error: "invalid_grant" }, { status: 400 });
    }
    const claims = forge({ iss: "https://accounts.google.com", aud: CLIENT_ID, sub, nonce, exp: Math.floor(Date.now() / 1000) + 3600 });
    const token = typeof claims === "string" ? claims : idToken(claims);
    return Response.json({ access_token: "не-потрібен", id_token: token });
  },
});
const part = (value: object) => Buffer.from(JSON.stringify(value)).toString("base64url");
const idToken = (claims: object) => `${part({ alg: "RS256" })}.${part(claims)}.c2ln`;

let server: Server;
const clients = startClients();
setDefaultTimeout(30_000);
beforeAll(async () => {
  server = await serve(PORT, { ...VARS, DEVICE_DAILY: "requests=200", ...SETTINGS });
}, 60_000);
afterAll(async () => {
  await server.stop();
  await clients.stop(true);
  await fake.stop(true);
});
afterEach(() => {
  closeApps();
  forge = (claims) => claims;
});

/** Slicenv, що вміє вхід. */
class Person extends Shared {
  ip = freshIp();
  verifier = b64(crypto.getRandomValues(new Uint8Array(32)));
  state = hex(32);
  localPort = 40_000;

  constructor(name: string) {
    super();
    this.hello = { computers: true, account: true, name };
  }
  static async on(name: string): Promise<Person> {
    const one = (await new Person(name).connect()) as Person;
    await until(() => one.last("account"));
    return one;
  }

  /** Наступний кадр `t` після дії. */
  async next(t: string, act: () => unknown): Promise<any> {
    const from = this.frames.length;
    await act();
    await until(() => this.frames.slice(from).some((f) => f.t === t));
    return this.frames.slice(from).find((f) => f.t === t);
  }

  get(url: string, cookie = "") {
    return fetch(url, { redirect: "manual", headers: { "cf-connecting-ip": this.ip, cookie, "accept-language": "uk" } });
  }

  async begin(over: object = {}): Promise<any> {
    const challenge = b64(new Bun.CryptoHasher("sha256").update(this.verifier).digest());
    const from = this.frames.length;
    this.send({ t: "account_begin", challenge, state: this.state, port: this.localPort, ...over });
    await until(() => this.frames.slice(from).some((f) => f.t === "account_login" || f.t === "account_failed"));
    return this.frames.slice(from).find((f) => f.t === "account_login" || f.t === "account_failed");
  }

  /** Браузер доходить до Google. */
  async start(): Promise<{ page: URL; cookie: string }> {
    const { login } = await this.begin();
    const reply = await this.get(`${BASE}/account/start?login=${login}`);
    expect(reply.status).toBe(302);
    return { page: new URL(reply.headers.get("location")!), cookie: reply.headers.get("set-cookie")! };
  }

  /** Людина вибрала акаунт `sub`; `over` псує те, що Google поверне. */
  back({ page, cookie }: { page: URL; cookie: string }, sub: string, over: Record<string, string | undefined> = {}) {
    const ask = page.searchParams;
    const code = Buffer.from(JSON.stringify({ sub, nonce: ask.get("nonce"), challenge: ask.get("code_challenge") })).toString("base64url");
    const params = Object.entries({ state: ask.get("state")!, code, ...over }).filter(([, v]) => v !== undefined) as [string, string][];
    return this.get(`${BASE}/account/callback?${new URLSearchParams(params)}`, cookie.split(";")[0]);
  }

  /** Адреса, на яку сервер повернув браузер: лише 127.0.0.1. */
  async codeFor(sub: string): Promise<any> {
    const reply = await this.back(await this.start(), sub);
    expect(reply.status).toBe(302);
    return new URL(reply.headers.get("location")!);
  }

  finish(code: string, verifier = this.verifier) {
    this.send({ t: "account_finish", code, verifier });
  }

  async signIn(sub: string): Promise<any> {
    const at = await this.codeFor(sub);
    expect([at.origin, at.pathname, at.searchParams.get("state")]).toEqual([`http://127.0.0.1:${this.localPort}`, "/account", this.state]);
    return this.next("account", () => this.finish(at.searchParams.get("code")!));
  }

  async list(): Promise<any[]> {
    return (await this.next("account", () => this.send({ t: "account_list" }))).computers;
  }

  async add(device: string, login: string, grant = hex(16)): Promise<string | null> {
    return (await this.next("account_added", () => this.send({ t: "account_add", device, login, grant }))).why;
  }
}

/** Вхід має закінчитися нічим: код недійсний, і комп’ютер ні до чого не приєднано. */
async function refused(one: Person, code: string, verifier?: string) {
  const reply = await one.next("account_failed", () => one.finish(code, verifier));
  expect([reply.act, reply.why]).toEqual(["login", "expired"]);
}

test("повний вхід: Google отримує code, PKCE, nonce і лише openid, а комп’ютер — акаунт", async () => {
  const one = await Person.on("Linux");
  expect(one.last("account")).toEqual({ t: "account", signed_in: false, computers: null });
  const { page, cookie } = await one.start();
  const ask = Object.fromEntries(page.searchParams);
  expect(ask).toMatchObject({
    response_type: "code", client_id: CLIENT_ID, scope: "openid", code_challenge_method: "S256",
    redirect_uri: `${BASE}/account/callback`, prompt: "select_account",
  });
  // PKCE з Google — власний, а не той, що між застосунком і сервером.
  expect(ask["code_challenge"]).not.toBe(b64(new Bun.CryptoHasher("sha256").update(one.verifier).digest()));
  expect(cookie).toMatch(/^__Host-slicenv-google=[0-9a-f]{64}; Path=\/; Secure; HttpOnly; SameSite=Lax; Max-Age=600$/);
  const reply = await one.back({ page, cookie }, "sub-full");
  const at = new URL(reply.headers.get("location")!);
  expect(reply.headers.get("cache-control")).toBe("no-store");
  expect(reply.headers.get("referrer-policy")).toBe("no-referrer");
  expect([...at.searchParams.keys()].sort()).toEqual(["code", "state"]);
  expect(asked.at(-1)!.get("code_verifier")).toMatch(/^[0-9a-f]{64}$/);
  expect(await one.next("account", () => one.finish(at.searchParams.get("code")!))).toEqual({ t: "account", signed_in: true, computers: null });
  expect(await one.list()).toEqual([]);
  // Після нового підключення сервер пам’ятає.
  one.frames = [];
  await one.connect();
  await until(() => one.last("account"));
  expect(one.last("account").signed_in).toBe(true);
});

test("код: лише один раз, лише своєму пристрою й лише з verifier", async () => {
  const [one, other] = [await Person.on("Linux"), await Person.on("Windows")];
  const code = (await one.codeFor("sub-code")).searchParams.get("code")!;
  await refused(other, code, one.verifier);
  // Інший пристрій має й власний розпочатий вхід: чужий код до нього не підходить.
  await other.codeFor("sub-code");
  await refused(other, code, one.verifier);
  expect((await one.next("account", () => one.finish(code))).signed_in).toBe(true);
  await refused(one, code);

  const second = (await one.codeFor("sub-code")).searchParams.get("code")!;
  await refused(one, second, b64(crypto.getRandomValues(new Uint8Array(32))));
  // Хибна спроба погасила код.
  await refused(one, second);
  expect(await other.list()).toBeNull();
});

test("чужий state, чужий браузер і повторена відповідь Google далі не йдуть", async () => {
  const [one, other] = [await Person.on("Linux"), await Person.on("Windows")];
  const [mine, foreign] = [await one.start(), await other.start()];
  const gone = async (reply: Promise<Response>) => {
    const page = await reply;
    expect([page.status, page.headers.get("location")]).toEqual([400, null]);
    expect(page.headers.get("content-security-policy")).toContain("default-src 'none'");
    const html = await page.text();
    expect(html).toContain("Вхід через Google завершено");
    expect(html).not.toContain("<script");
  };
  await gone(one.back(mine, "s", { state: `${one.id}_${hex(32)}` }));
  await gone(one.back(mine, "s", { state: undefined }));
  // Посилання іншого пристрою, відкрите в цьому браузері, і навпаки.
  await gone(one.back({ page: foreign.page, cookie: mine.cookie }, "s"));
  await gone(one.back({ page: mine.page, cookie: "" }, "s"));
  await gone(one.get(`${BASE}/account/callback?state=a&state=b&code=c`, mine.cookie));
  const before = asked.length;
  expect((await one.back(mine, "s")).status).toBe(302);
  await gone(one.back(mine, "s"));
  // Повтор до Google навіть не дійшов.
  expect(asked.length).toBe(before + 1);
  // Посилання входу після відповіді теж більше не веде до Google.
  await gone(one.get(`${BASE}/account/start?login=${one.last("account_login").login}`));
  await gone(one.get(`${BASE}/account/start?login=${one.id}_${hex(16)}`));
});

test("id_token: чужі nonce, aud, iss, прострочений і нерозбірливий дають помилку замість коду", async () => {
  const one = await Person.on("Linux");
  const cases: [string, (claims: Record<string, unknown>) => object | string][] = [
    ["nonce", (c) => ({ ...c, nonce: hex(32) })],
    ["aud", (c) => ({ ...c, aud: "other.apps.googleusercontent.com" })],
    ["iss", (c) => ({ ...c, iss: "https://accounts.google.com.evil.example" })],
    ["exp", (c) => ({ ...c, exp: Math.floor(Date.now() / 1000) - 1 })],
    ["текст", () => "a.b"],
  ];
  for (const [name, change] of cases) {
    forge = change;
    const at = await one.codeFor("sub-bad");
    expect([name, at.searchParams.get("error"), at.searchParams.get("code")]).toEqual([name, "failed", null]);
  }
  // Решта — без сервера.
  const now = 1_000_000_000_000;
  const good = { iss: "accounts.google.com", aud: "c", nonce: "n", exp: now / 1000 + 1, sub: "1" };
  const check = (over: object) => verified(idToken({ ...good, ...over }), "c", "n", now);
  expect(check({})).toBe("1");
  for (const over of [{ aud: ["c"] }, { exp: now / 1000 }, { exp: "9999999999" }, { nonce: undefined }, { sub: "" }, { sub: 1 }, { iss: undefined }]) {
    expect(check(over)).toBeNull();
  }
  expect(verified(`a.${btoa("null")}.b`, "c", "n")).toBeNull();
});

test("відмова в Google повертає браузер до Slicenv без коду", async () => {
  const one = await Person.on("Linux");
  const reply = await one.back(await one.start(), "s", { error: "access_denied", code: undefined });
  const at = new URL(reply.headers.get("location")!);
  expect([at.searchParams.get("error"), at.searchParams.get("code"), at.searchParams.get("state")]).toEqual(["denied", null, one.state]);
});

test("повернутися можна лише на 127.0.0.1 і звичайний порт", async () => {
  for (const port of [80, 1023, 65536, 40000.5, -1, "40000", "1@evil.example:80", null]) {
    expect(await (await Person.on("Linux")).begin({ port })).toMatchObject({ act: "login", why: "failed" });
  }
  const one = await Person.on("Linux");
  // Адреси повернення застосунок не називає: зайві поля нічого не міняють.
  const { login } = await one.begin({ redirect: "https://evil.example/", host: "evil.example" });
  const start = await one.get(`${BASE}/account/start?login=${login}&redirect_uri=https://evil.example/`);
  const reply = await one.back({ page: new URL(start.headers.get("location")!), cookie: start.headers.get("set-cookie")! }, "s");
  expect(new URL(reply.headers.get("location")!).origin).toBe("http://127.0.0.1:40000");
});

test("додавання: той самий зв’язок, що й після коду в чаті, і лише для комп’ютерів свого акаунта", async () => {
  const [home, other, stranger] = [await Person.on("Linux"), await Person.on("Windows"), await Person.on("Чужий")];
  const { access } = await connect(home);
  await home.signIn("sub-a");
  await stranger.signIn("sub-b");
  const signed = await home.next("account_changed", () => other.signIn("sub-a"));
  expect(signed).toEqual({ t: "account_changed" });
  const [listed] = await other.list();
  expect(listed).toMatchObject({ device: home.id, name: "Linux", logins: [{ client: "Claude b", state: "free" }] });
  expect(await home.list()).toEqual([{ device: other.id, name: "Windows", logins: [] }]);
  const login = listed.logins[0].id;

  // Чужий акаунт: ні переліку, ні додавання, навіть коли id відомі. Сам себе — теж ні.
  expect(await stranger.list()).toEqual([]);
  expect(await stranger.add(home.id, login)).toBe("gone");
  expect(await home.add(home.id, login)).toBe("gone");
  expect(await other.add(home.id, hex(16))).toBe("gone");
  expect(home.last("computers").members).toEqual([]);
  // «Додати» — завжди про себе: назвати інший комп’ютер замість свого нема як.
  const grant = hex(16);
  expect(await other.add(home.id, login, grant)).toBeNull();
  expect(other.last("grants").ids).toEqual([grant]);
  expect(other.last("computers").homes).toEqual([{ grant, name: "Linux", label: "Windows" }]);
  await until(() => home.last("computers").members.length === 1);
  expect(home.last("computers").members[0]).toMatchObject({ device: other.id, name: "Windows", online: true });
  const reply = await fetch(`${BASE}/mcp`, {
    method: "POST",
    headers: { authorization: `Bearer ${access}`, "content-type": "application/json", accept: "application/json, text/event-stream" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "project_summary", arguments: { computer: "Windows" } } }),
  });
  const text = await reply.text();
  expect(text).toContain(other.id);
  expect(text).toContain(grant);

  expect((await other.list())[0].logins[0].state).toBe("added");
  expect(await other.add(home.id, login)).toBe("already");
  // «Вийти» акаунт забуває, а доданий комп’ютер лишається доданим.
  await home.next("account_changed", async () => {
    expect((await other.next("account", () => other.send({ t: "account_leave" }))).signed_in).toBe(false);
  });
  expect(other.last("grants").ids).toEqual([grant]);
  expect(await home.list()).toEqual([]);
  // Відключення з боку доданого діє як завжди.
  other.send({ t: "revoke", ids: [grant] });
  await until(() => home.last("computers").members.length === 0);

  // «Прибрати» на першому: другий дізнається, що місце знову вільне.
  expect(await other.signIn("sub-a")).toMatchObject({ signed_in: true });
  expect(await other.add(home.id, login)).toBeNull();
  await until(() => home.last("computers").members.length === 1);
  expect((await other.list())[0].logins[0].state).toBe("added");
  await other.next("account_changed", () => home.send({ t: "remove", bonds: home.last("computers").members[0].bonds }));
  await until(() => other.last("grants").ids.length === 0);
  expect((await other.list())[0].logins[0].state).toBe("free");
});

test("видалення акаунта стирає запис для всіх, а новий вхід починає з порожнього", async () => {
  const [one, two, off] = [await Person.on("Linux"), await Person.on("Windows"), await Person.on("Mac")];
  const { access } = await connect(one);
  for (const person of [one, two, off]) await person.signIn("sub-delete");
  expect((await two.list()).map((c) => c.name)).toEqual(["Linux", "Mac"]);
  const login = (await two.list())[0].logins[0].id;
  off.ws!.close();
  const told = await two.next("account", () => one.send({ t: "account_delete" }));
  expect(told).toEqual({ t: "account", signed_in: false, computers: null });
  await until(() => one.last("account").signed_in === false);
  expect(await two.add(one.id, login)).toBe("gone");
  // Вимкнений дізнається, коли підключиться.
  off.frames = [];
  await off.connect();
  await until(() => off.last("account"));
  expect(off.last("account").signed_in).toBe(false);
  // Claude на першому комп’ютері це не зачепило.
  expect((await call(access)).status).toBe(200);
  await two.signIn("sub-delete");
  expect(await two.list()).toEqual([]);
});

test("межі: місця в акаунті, місця в Claude, входи за хвилину", async () => {
  const home = await Person.on("Дім");
  await connect(home);
  await home.signIn("sub-full-account");
  const rest: Person[] = [];
  for (let i = 1; i < 10; i++) {
    const one = await Person.on(`ПК ${i}`);
    await one.signIn("sub-full-account");
    rest.push(one);
  }
  const extra = await Person.on("Зайвий");
  const at = await extra.codeFor("sub-full-account");
  const failed = await extra.next("account_failed", () => extra.finish(at.searchParams.get("code")));
  expect([failed.act, failed.why]).toEqual(["login", "full"]);
  // П’ятий комп’ютер в одному підключенні Claude зайвий.
  const login = (await rest[0]!.list()).find((c: any) => c.device === home.id).logins[0].id;
  for (const one of rest.slice(0, 4)) expect(await one.add(home.id, login)).toBeNull();
  expect((await rest[4]!.list()).find((c: any) => c.device === home.id).logins[0].state).toBe("full");
  expect(await rest[4]!.add(home.id, login)).toBe("full");

  const eager = await Person.on("Швидкий");
  for (let i = 0; i < 5; i++) expect((await eager.begin()).t).toBe("account_login");
  expect(await eager.begin()).toMatchObject({ act: "login", why: "limited" });
  // З однієї адреси — 20 сторінок входу за 10 хвилин.
  eager.ip = freshIp();
  const pages = [];
  for (let i = 0; i < 21; i++) pages.push((await eager.get(`${BASE}/account/start?login=${hex(16)}_${hex(16)}`)).status);
  expect(pages).toEqual([...Array(20).fill(400), 429]);
}, 60_000);

test("старий застосунок про вхід не чує нічого, а його кадрів сервер не виконує", async () => {
  const old = new Person("Старий");
  old.hello = { computers: true, name: "Старий" };
  await old.connect();
  await until(() => old.last("computers"));
  old.send({ t: "account_list" });
  old.send({ t: "account_begin", challenge: b64(new Uint8Array(32)), state: hex(32), port: 40000 });
  old.send({ t: "name", name: "Інший" });
  await until(() => old.last("computers").name === "Інший");
  expect(old.frames.filter((f) => f.t.startsWith("account"))).toEqual([]);
});

// Останній: перезапускає сервер із тими самими даними, але без налаштувань Google.
test("без будь-якого з налаштувань входу немає: 404 і жодного кадру", async () => {
  const one = await Person.on("Linux");
  await one.signIn("sub-off");
  for (const missing of ["GOOGLE_CLIENT_ID", "GOOGLE_CLIENT_SECRET", "ACCOUNT_KEY"]) {
    await server.stop();
    server = await serve(PORT, { ...VARS, ...SETTINGS, [missing]: "" }, true);
    for (const path of ["start", `start?login=${one.id}_${hex(16)}`, "callback", "", "інше"]) {
      expect((await one.get(`${BASE}/account/${path}`)).status).toBe(404);
    }
    one.frames = [];
    await one.connect();
    await until(() => one.last("computers"));
    one.send({ t: "account_list" });
    one.send({ t: "name", name: `ПК без ${missing}` });
    await until(() => one.last("computers").name.startsWith("ПК"));
    expect(one.frames.filter((f) => f.t.startsWith("account"))).toEqual([]);
  }
  // Налаштування повернули — акаунт на місці.
  await server.stop();
  server = await serve(PORT, { ...VARS, ...SETTINGS }, true);
  one.frames = [];
  await one.connect();
  await until(() => one.last("account"));
  expect(one.last("account").signed_in).toBe(true);
}, 120_000);
