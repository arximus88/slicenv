//! Спільний сервер: вхід за OAuth, коди, дозволи, межі. Клієнт і застосунок удавані, workerd справжній.
import { afterAll, afterEach, beforeAll, expect, setDefaultTimeout, test } from "bun:test";
import { HUB } from "../src/access";
import { ALPHABET } from "../src/oauth";
import { REFUSED } from "../src/rpc";
import { App, closeApps, eventData, hex, serve, type Server, sha, until } from "./harness";

const PORT = 18788;
const BASE = `http://127.0.0.1:${PORT}`;
const CLIENT_PORT = 18789;
const CLIENT = `http://127.0.0.1:${CLIENT_PORT}/claude.json`;
const REDIRECT = `http://127.0.0.1:${CLIENT_PORT}/callback`;
const OWNER = hex(16);
const VARS = {
  SHARED: "on",
  ALLOWED_DEVICES: OWNER,
  OAUTH_CLIENT_HOSTS: `127.0.0.1:${CLIENT_PORT}`,
  DEVICE_DAILY: "requests=40 uploads=2 mb=40",
  SHARED_DAILY: "requests=100000",
};
let server: Server;
/** Домен клієнта: справжній документ і кілька поганих. */
const clients = Bun.serve({
  hostname: "127.0.0.1",
  port: CLIENT_PORT,
  fetch(request) {
    const { pathname } = new URL(request.url);
    const doc = { client_id: `http://127.0.0.1:${CLIENT_PORT}${pathname}`, client_name: "Claude <b>", redirect_uris: [REDIRECT, "http://localhost/callback", "https://evil.example/cb"] };
    switch (pathname) {
      case "/claude.json":
        return Response.json(doc);
      case "/other-id.json":
        return Response.json({ ...doc, client_id: CLIENT });
      case "/redirect.json":
        return Response.redirect(CLIENT);
      case "/huge.json":
        return Response.json({ ...doc, pad: "x".repeat(20_000) });
      case "/slow.json":
        return Bun.sleep(8000).then(() => Response.json(doc));
      case "/text.json":
        return new Response("<html>");
    }
    return new Response("", { status: 404 });
  },
});

// Запити йдуть у справжній workerd: на зайнятій машині типових п’яти секунд замало.
setDefaultTimeout(30_000);
beforeAll(async () => {
  server = await serve(PORT, VARS);
}, 60_000);
afterAll(async () => {
  await server.stop();
  await clients.stop(true);
});
afterEach(closeApps);

const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString("base64url");
const newCode = () => Array.from(crypto.getRandomValues(new Uint8Array(8)), (b) => ALPHABET[b % ALPHABET.length]).join("");
/** Окрема адреса на кожен тест: ліміти спроб — на IP. */
let nextIp = 1;
const freshIp = () => `198.51.100.${nextIp++}`;

/** Slicenv, підключений до спільного сервера. */
class Shared extends App {
  answerWith: "allow" | "deny" | "silence" = "allow";
  grants = new Set<string>();

  constructor() {
    super(PORT);
    this.id = sha(`slicenv-device:${this.secret}`).slice(0, 32);
    this.extra = { "x-slicenv-mode": "oauth", "cf-connecting-ip": freshIp() };
    this.onFrame = (f) => {
      if (f.t === "req") this.answer(f, { from: this.id, grant: f.grant });
      if (f.t !== "auth_request" || this.answerWith === "silence") return;
      const grant = this.answerWith === "allow" ? hex(16) : null;
      if (grant) this.grants.add(grant);
      this.send({ t: "auth_reply", id: f.id, grant });
    };
  }

  last(t: string) {
    return this.frames.findLast((f) => f.t === t);
  }

  async code(): Promise<string> {
    const code = newCode();
    const hash = sha(`slicenv-code:${code}`);
    this.send({ t: "code", hash });
    await until(() => this.frames.some((f) => f.t === "code" && f.hash === hash));
    expect(this.last("code").expires_in).toBe(300);
    return code;
  }
}

/** Браузер і Claude в одній особі. */
class Login {
  verifier = b64(crypto.getRandomValues(new Uint8Array(32)));
  ip = freshIp();
  cookie = "";
  state = "s t&=%";
  params: Record<string, string> = {
    response_type: "code",
    client_id: CLIENT,
    redirect_uri: REDIRECT,
    code_challenge: b64(new Bun.CryptoHasher("sha256").update(this.verifier).digest()),
    code_challenge_method: "S256",
    state: this.state,
    resource: `${BASE}/mcp`,
    scope: "slicenv offline_access",
  };
  fields: Record<string, string> = {};
  html = "";

  request(path: string, init: RequestInit = {}) {
    return fetch(path.startsWith("/") ? BASE + path : path, {
      redirect: "manual",
      ...init,
      headers: { "cf-connecting-ip": this.ip, cookie: this.cookie, ...(init.headers as object) },
    });
  }

  async open(): Promise<Response> {
    const reply = await this.request(`/authorize?${new URLSearchParams(this.params)}`);
    this.cookie = reply.headers.get("set-cookie")?.split(";")[0] ?? this.cookie;
    this.html = await reply.clone().text();
    for (const [, name, value] of this.html.matchAll(/<input type="hidden" name="(\w+)" value="([^"]*)"/g)) {
      this.fields[name!] = value!.replace(/&#(\d+);/g, (_, n) => String.fromCharCode(n));
    }
    return reply;
  }

  enter(code: string, headers: Record<string, string> = {}) {
    return this.request("/authorize", { method: "POST", body: new URLSearchParams({ ...this.fields, code }), headers });
  }

  /** Сторінка чекання, доки вона не поверне браузер до клієнта. */
  async finish(reply: Response): Promise<URL> {
    expect(reply.status).toBe(303);
    const at = reply.headers.get("location")!;
    for (let i = 0; i < 50; i++) {
      const page = await this.request(at);
      if (page.status === 302) return new URL(page.headers.get("location")!);
      expect(page.status).toBe(200);
      await Bun.sleep(50);
    }
    throw new Error("вхід не завершився");
  }

  token(fields: Record<string, string>) {
    return this.request("/token", { method: "POST", body: new URLSearchParams(fields) });
  }

  exchange(code: string, over: Record<string, string> = {}) {
    return this.token({
      grant_type: "authorization_code", code, redirect_uri: REDIRECT, client_id: CLIENT,
      code_verifier: this.verifier, resource: `${BASE}/mcp`, ...over,
    });
  }
}

const call = (token: string, method = "tools/call") =>
  fetch(`${BASE}/mcp`, {
    method: "POST",
    headers: { authorization: `Bearer ${token}`, "content-type": "application/json", accept: "application/json, text/event-stream" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 7, method, params: { name: "project_summary" } }),
  });

async function connect(app: Shared) {
  const login = new Login();
  await login.open();
  const back = await login.finish(await login.enter(await app.code()));
  const code = back.searchParams.get("code")!;
  const reply = await login.exchange(code);
  expect(reply.status).toBe(200);
  const tokens = (await reply.json()) as Record<string, any>;
  return { login, code, back, access: tokens["access_token"] as string, refresh: tokens["refresh_token"] as string, tokens };
}
const refresh = (login: Login, token: string, over: Record<string, string> = {}) =>
  login.token({ grant_type: "refresh_token", refresh_token: token, client_id: CLIENT, ...over });

test("без токена — 401, з якого клієнт знаходить вхід", async () => {
  const reply = await fetch(`${BASE}/mcp`, { method: "POST", body: "{}" });
  expect(reply.status).toBe(401);
  const pointer = /resource_metadata="([^"]+)"/.exec(reply.headers.get("www-authenticate")!)![1]!;
  const resource = (await (await fetch(pointer)).json()) as any;
  expect(resource.resource).toBe(`${BASE}/mcp`);
  const [issuer] = resource.authorization_servers;
  const meta = (await (await fetch(`${issuer}/.well-known/oauth-authorization-server`)).json()) as any;
  expect(meta).toMatchObject({
    issuer, code_challenge_methods_supported: ["S256"], client_id_metadata_document_supported: true,
    token_endpoint_auth_methods_supported: ["none"], authorization_response_iss_parameter_supported: true,
  });
  expect(meta.registration_endpoint).toBeUndefined();
  expect((await call("вигаданий".length + "x")).status).toBe(401);
  expect((await call(`slicenv_at_${hex(16)}_${hex(32)}`)).status).toBe(401);
});

test("повний вхід: код, підтвердження, токен, виклик, оновлення", async () => {
  const app = (await new Shared().connect()) as Shared;
  const { login, back, access, refresh: first, tokens } = await connect(app);
  expect(back.origin + back.pathname).toBe(REDIRECT);
  expect(back.searchParams.get("state")).toBe(login.state);
  expect(back.searchParams.get("iss")).toBe(BASE);
  expect(tokens).toMatchObject({ token_type: "Bearer", expires_in: 3600, scope: "slicenv" });
  const asked = app.last("auth_request");
  expect(asked).toMatchObject({ client: "Claude b", host: `127.0.0.1:${CLIENT_PORT}`, redirect: "127.0.0.1" });
  expect(asked.number).toBeGreaterThan(9);

  const [event] = eventData(await (await call(access)).text());
  expect(event.result.from).toBe(app.id);
  // Застосунок бачить, який саме дозвіл звертається, але не токен.
  expect(app.grants.has(event.result.grant)).toBe(true);
  expect(JSON.stringify(app.frames)).not.toContain(access);
  await until(() => app.last("grants")?.ids.length === 1);

  const next = (await (await refresh(login, first)).json()) as any;
  expect(next.refresh_token).not.toBe(first);
  expect((await call(next.access_token)).status).toBe(200);
  expect((await fetch(`${BASE}/mcp`, { headers: { authorization: `Bearer ${next.access_token}` } })).status).toBe(405);
});

test("сторінка входу: без скриптів і вбудовування, назва клієнта екранована, мова за заголовком", async () => {
  const login = new Login();
  const reply = await login.open();
  const csp = reply.headers.get("content-security-policy")!;
  for (const rule of ["default-src 'none'", "frame-ancestors 'none'", "form-action 'self'"]) expect(csp).toContain(rule);
  expect(login.html).not.toMatch(/<script|<b>|style=/);
  expect(login.html).toContain("127.0.0.1");
  expect(reply.headers.get("set-cookie")).toMatch(/^__Host-.*Secure; HttpOnly; SameSite=Strict/);
  expect(login.html).toContain('lang="en"');
  const uk = await login.request(`/authorize?${new URLSearchParams(login.params)}`, { headers: { "accept-language": "uk-UA,uk;q=0.9,en;q=0.8" } });
  expect(await uk.text()).toContain("Код зі Slicenv");
});

test("чужа адреса повернення, чужий клієнт і поганий документ — відмова без перенаправлення", async () => {
  const bad = async (over: Record<string, string>) => {
    const login = new Login();
    Object.assign(login.params, over);
    const reply = await login.open();
    expect(reply.headers.get("location")).toBeNull();
    expect(login.html).not.toContain("<form");
    return reply.status;
  };
  const at = (path: string) => `http://127.0.0.1:${CLIENT_PORT}${path}`;
  const codes = await Promise.all([
    bad({ redirect_uri: "https://attacker.example/cb" }),
    // Клієнт сам назвав цю адресу, але її домену немає в переліку.
    bad({ redirect_uri: "https://evil.example/cb" }),
    bad({ redirect_uri: `${REDIRECT}/more` }),
    bad({ redirect_uri: `${REDIRECT}?x=1` }),
    bad({ redirect_uri: "http://localhost:3118/other" }),
    bad({ redirect_uri: "http://localhost@attacker.example/callback" }),
    bad({ client_id: "https://attacker.example/client.json" }),
    bad({ client_id: "http://169.254.169.254/latest" }),
    bad({ client_id: at("/other-id.json") }),
    bad({ client_id: at("/huge.json") }),
    bad({ client_id: at("/text.json") }),
  ]);
  expect(new Set(codes)).toEqual(new Set([400]));
  // Перенаправлення документа й мовчазний домен.
  expect(await Promise.all([bad({ client_id: at("/redirect.json") }), bad({ client_id: at("/slow.json") })])).toEqual([503, 503]);
  // Двічі той самий параметр.
  const login = new Login();
  expect((await login.request(`/authorize?${new URLSearchParams(login.params)}&redirect_uri=https://attacker.example`)).status).toBe(400);
  // Програма на цьому комп’ютері: порт будь-який.
  login.params["redirect_uri"] = "http://localhost:3118/callback";
  expect((await login.open()).status).toBe(200);
}, 15_000);

test("без PKCE S256 або з чужим resource — помилка повертається клієнтові", async () => {
  for (const [over, error] of [
    [{ code_challenge: "" }, "invalid_request"],
    [{ code_challenge_method: "plain" }, "invalid_request"],
    [{ response_type: "token" }, "unsupported_response_type"],
    [{ resource: "https://other.example/mcp" }, "invalid_target"],
  ] as const) {
    const login = new Login();
    Object.assign(login.params, over);
    const reply = await login.open();
    expect(reply.status).toBe(302);
    const to = new URL(reply.headers.get("location")!);
    expect(to.origin + to.pathname).toBe(REDIRECT);
    expect([to.searchParams.get("error"), to.searchParams.get("state")]).toEqual([error, login.state]);
  }
});

test("хибний перевірник, клієнт чи адреса гасять код", async () => {
  const app = (await new Shared().connect()) as Shared;
  for (const over of [
    { code_verifier: b64(crypto.getRandomValues(new Uint8Array(32))) },
    { code_verifier: "" },
    { client_id: "https://claude.ai/other" },
    { redirect_uri: "http://localhost/callback" },
    { resource: "https://other.example/mcp" },
  ] as Record<string, string>[]) {
    const login = new Login();
    await login.open();
    const code = (await login.finish(await login.enter(await app.code()))).searchParams.get("code")!;
    const reply = await login.exchange(code, over);
    expect([reply.status, ((await reply.json()) as any).error]).toEqual([400, "invalid_grant"]);
    // І правильний запит після цього вже не діє.
    expect((await login.exchange(code)).status).toBe(400);
  }
  expect(app.last("grants").ids).toEqual([]);
});

test("код входу й код OAuth діють раз; повтор останнього відкликає дозвіл", async () => {
  const app = (await new Shared().connect()) as Shared;
  const typed = await app.code();
  const login = new Login();
  await login.open();
  // Дефіс, пробіл і малі літери людина може ввести.
  const back = await login.finish(await login.enter(` ${typed.slice(0, 4).toLowerCase()}-${typed.slice(4)} `));
  const second = new Login();
  await second.open();
  const again = await second.enter(typed);
  expect(again.status).toBe(400);
  expect(await again.text()).toContain("wrong or has expired");
  const code = back.searchParams.get("code")!;
  const tokens = (await (await login.exchange(code)).json()) as any;
  expect((await call(tokens.access_token)).status).toBe(200);
  expect((await login.exchange(code)).status).toBe(400);
  expect((await call(tokens.access_token)).status).toBe(401);
  await until(() => app.last("grants").ids.length === 0);
});

test("новий код скасовує попередній, скасований не діє", async () => {
  const app = (await new Shared().connect()) as Shared;
  const old = await app.code();
  const current = await app.code();
  app.send({ t: "code", hash: null });
  const login = new Login();
  await login.open();
  for (const code of [old, current]) {
    await Bun.sleep(100);
    expect((await login.enter(code)).status).toBe(400);
  }
});

test("відмова в Slicenv повертає access_denied, мовчання доступу не дає", async () => {
  const app = (await new Shared().connect()) as Shared;
  app.answerWith = "deny";
  const login = new Login();
  await login.open();
  const back = await login.finish(await login.enter(await app.code()));
  expect([back.searchParams.get("error"), back.searchParams.get("code")]).toEqual(["access_denied", null]);

  app.answerWith = "silence";
  const silent = new Login();
  await silent.open();
  const at = (await silent.enter(await app.code())).headers.get("location")!;
  const page = await (await silent.request(at)).text();
  expect(page).toContain(String(app.last("auth_request").number));
  expect(page).toContain('http-equiv="refresh"');
  // Інший браузер із тією самою адресою нічого не дізнається й не забере.
  const thief = new Login();
  await thief.open();
  app.send({ t: "auth_reply", id: app.last("auth_request").id, grant: hex(16) });
  await Bun.sleep(100);
  expect((await thief.request(at)).status).toBe(400);
  expect((await silent.request(at)).status).toBe(302);
  expect((await silent.request(at)).status).toBe(400);
  // Відповідь на неіснуючий вхід.
  app.send({ t: "auth_reply", id: hex(16), grant: hex(16) });
  await until(() => app.last("auth_gone"));
});

test("запит повторюється після перепідключення; без зв’язку входу немає", async () => {
  const app = (await new Shared().connect()) as Shared;
  app.answerWith = "silence";
  const login = new Login();
  await login.open();
  const code = await app.code();
  expect((await login.enter(code)).status).toBe(303);
  const { id } = app.last("auth_request");
  app.frames = [];
  await app.connect();
  await until(() => app.last("auth_request")?.id === id);
  const next = await app.code();
  app.ws!.close();
  await until(() => app.closed);
  await Bun.sleep(100);
  const reply = await login.enter(next);
  expect(reply.status).toBe(400);
  expect(await reply.text()).toContain("not connected");
});

test("форму не надіслати з чужого сайту чи без cookie", async () => {
  const app = (await new Shared().connect()) as Shared;
  const code = await app.code();
  const login = new Login();
  await login.open();
  expect((await login.enter(code, { origin: "https://attacker.example" })).status).toBe(400);
  expect((await login.enter(code, { "sec-fetch-site": "cross-site" })).status).toBe(400);
  expect((await login.enter(code, { cookie: "" })).status).toBe(400);
  expect((await login.enter(code, { cookie: `__Host-slicenv-login=${hex(32)}` })).status).toBe(400);
  // Підмінений запит: печатка форми інша.
  const query = login.fields["request"]!;
  login.fields["request"] = query.replace("slicenv", "other");
  expect((await login.enter(code)).status).toBe(400);
  login.fields["request"] = query;
  // Жодна з цих спроб коду не зачепила.
  expect((await login.enter(code)).status).toBe(303);
});

test("повтор токена оновлення відкликає дозвіл; загублена відповідь — ні", async () => {
  const app = (await new Shared().connect()) as Shared;
  const { login, refresh: r1 } = await connect(app);
  const r2 = ((await (await refresh(login, r1)).json()) as any).refresh_token;
  // Відповідь із r2 загубилася: клієнт повторює r1.
  const lost = (await (await refresh(login, r1)).json()) as any;
  expect(lost.refresh_token).toBeString();
  expect((await call(lost.access_token)).status).toBe(200);
  // r2 замінено: хтось інший його таки має.
  const replay = await refresh(login, r2);
  expect([replay.status, ((await replay.json()) as any).error]).toEqual([400, "invalid_grant"]);
  expect((await call(lost.access_token)).status).toBe(401);
  expect((await refresh(login, lost.refresh_token)).status).toBe(400);
  await until(() => app.last("grants").ids.length === 0);
  // Чужий клієнт токена не оновить, але й дозволу не зламає.
  const { refresh: own } = await connect(app);
  expect((await refresh(login, own, { client_id: "https://claude.ai/other" })).status).toBe(400);
  expect((await refresh(login, own)).status).toBe(200);
});

test("«Відключити» діє негайно, і на виклик, що триває", async () => {
  const app = (await new Shared().connect()) as Shared;
  const { access, refresh: token, login } = await connect(app);
  const other = await connect(app);
  app.onFrame = (f) => {
    if (f.t !== "req") return;
    app.send({ t: "ack", id: f.id });
    app.send({ t: "head", id: f.id, status: 200, type: "text/event-stream" });
  };
  const running = await call(access);
  const { grant, id } = app.last("req");
  app.send({ t: "revoke", ids: [grant] });
  expect(eventData(await running.text())[0].result.isError).toBe(true);
  await until(() => app.frames.some((f) => f.t === "cancel" && f.id === id));
  expect((await call(access)).status).toBe(401);
  expect((await refresh(login, token)).status).toBe(400);
  // Другий дозвіл не зачеплено; його відкликає сам клієнт через /revoke.
  app.onFrame = (f) => f.t === "req" && app.answer(f, {});
  expect((await call(other.access)).status).toBe(200);
  for (const t of [other.refresh, `slicenv_at_${hex(16)}_${hex(32)}`]) {
    expect((await login.request("/revoke", { method: "POST", body: new URLSearchParams({ token: t }) })).status).toBe(200);
  }
  expect((await call(other.access)).status).toBe(401);
});

test("токен одного пристрою ніколи не веде до іншого", async () => {
  const a = (await new Shared().connect()) as Shared;
  const b = (await new Shared().connect()) as Shared;
  const [ofA, ofB] = [await connect(a), await connect(b)];
  const from = async (token: string) => eventData(await (await call(token)).text())[0].result.from;
  expect(await Promise.all([from(ofA.access), from(ofB.access), from(ofA.access)])).toEqual([a.id, b.id, a.id]);
  // Секрет A з ідентифікатором B, і навпаки.
  const swap = (token: string, id: string) => token.replace(/^(slicenv_.t_)[0-9a-f]{32}/, `$1${id}`);
  const seen = b.frames.length;
  expect((await call(swap(ofA.access, b.id))).status).toBe(401);
  expect((await refresh(ofA.login, swap(ofA.refresh, b.id))).status).toBe(400);
  // Токен оновлення замість токена доступу й токен OAuth на старому шляху.
  expect((await call(ofB.refresh)).status).toBe(401);
  expect((await fetch(`${BASE}/mcp/${b.id}`, { method: "POST", headers: { authorization: `Bearer ${ofB.access}` }, body: "{}" })).status).toBe(401);
  expect(b.frames.length).toBe(seen);
  expect(await from(ofB.access)).toBe(b.id);
});

test("токен не діє на іншій адресі того самого воркера", async () => {
  const app = (await new Shared().connect()) as Shared;
  const { access } = await connect(app);
  const at = (origin: string) =>
    fetch(`${origin}/mcp`, {
      method: "POST",
      headers: { authorization: `Bearer ${access}`, "content-type": "application/json", accept: "application/json, text/event-stream" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 7, method: "tools/call", params: { name: "project_summary" } }),
    });
  const seen = app.frames.length;
  expect((await at(BASE.replace("127.0.0.1", "localhost"))).status).toBe(401);
  expect(app.frames.length).toBe(seen);
  expect((await at(BASE)).status).toBe(200);
});

test("ідентифікатор — хеш секрету: чужий не зайняти, а зайнятий без доказу повертається", async () => {
  const app = new Shared();
  const squatter = new App(PORT);
  squatter.id = app.id;
  await squatter.connect();
  await app.connect();
  await until(() => squatter.closed === 4001);
  expect(squatter.connect()).rejects.toThrow();
  const liar = new Shared();
  liar.id = app.id;
  expect(liar.connect()).rejects.toThrow();
});

test("перебір кодів: межа на спробу входу й на адресу", async () => {
  const login = new Login();
  await login.open();
  const statuses: string[] = [];
  const guess = async (l: Login) => {
    const text = await (await l.enter(newCode())).text();
    return ["wrong or has expired", "connect again.</p>\n<p id=\"where", "in 10 minutes"].findIndex((t) => text.includes(t));
  };
  for (let i = 0; i < HUB.perAttempt; i++) statuses.push(String(await guess(login)));
  expect(statuses).toEqual(["0", "0", "0", "0", "1"]);
  const app = (await new Shared().connect()) as Shared;
  const good = await app.code();
  // Вичерпана спроба не приймає й правильного коду, і він лишається чинним.
  expect((await login.enter(good)).status).toBe(400);
  const next = new Login();
  next.ip = login.ip;
  await next.open();
  for (let i = HUB.perAttempt; i < HUB.perIp; i++) await guess(next);
  const third = new Login();
  third.ip = login.ip;
  await third.open();
  expect(await guess(third)).toBe(2);
  const elsewhere = new Login();
  await elsewhere.open();
  expect((await elsewhere.enter(good)).status).toBe(303);
});

test("перебір з багатьох адрес не закриває входу іншим; мережа /48 має свою межу", async () => {
  const app = (await new Shared().connect()) as Shared;
  const good = await app.code();
  const from = async (ip: string) => {
    const login = new Login();
    login.ip = ip;
    await login.open();
    return login;
  };
  // Більше за колишню спільну межу: 126 адрес по 5 хибних кодів.
  await Promise.all(Array.from({ length: 126 }, async (_, i) => {
    const login = await from(`203.0.113.${i}`);
    for (let n = 0; n < HUB.perAttempt; n++) await login.enter(newCode());
  }));
  for (let i = 0; i < HUB.perNet / HUB.perAttempt; i++) {
    const login = await from(`2001:db8:7:${i.toString(16)}::1`);
    for (let n = 0; n < HUB.perAttempt; n++) await login.enter(newCode());
  }
  expect(await (await (await from("2001:db8:7:ffff::1")).enter(newCode())).text()).toContain("in 10 minutes");
  expect((await (await from("2001:db8:8::1")).enter(good)).status).toBe(303);
}, 60_000);

test("запит без рукостискання WebSocket не займає місця нового пристрою", async () => {
  const ip = "192.0.2.77";
  const visit = (over: Record<string, string>) => {
    const app = new Shared();
    return fetch(`${BASE}/device/${app.id}`, {
      headers: { authorization: `Bearer ${app.secret}`, "x-slicenv-mode": "oauth", "cf-connecting-ip": ip, ...over },
    });
  };
  for (let i = 0; i <= HUB.newPerIp; i++) expect((await visit({})).status).toBe(426);
  const app = new Shared();
  app.extra = { ...app.extra, "cf-connecting-ip": ip };
  await app.connect();
});

test("добова межа пристрою: зрозуміла відмова в чаті, перелік інструментів лишається", async () => {
  const app = (await new Shared().connect()) as Shared;
  const { access } = await connect(app);
  const answer = app.onFrame;
  app.onFrame = (f) => {
    if (f.t === "up_begin") app.send({ t: "up_fail", id: f.id, status: 404, error: "" });
    else answer(f, app);
  };
  for (let i = 0; i < 2; i++) expect((await app.upload("PK")).status).toBe(404);
  expect((await app.upload("PK")).headers.get("x-slicenv-reason")).toBe("device-limit");
  let last: any;
  for (let i = 0; i < 40; i++) {
    const reply = await call(access);
    const text = await reply.text();
    if (text.startsWith("{")) {
      last = JSON.parse(text);
      break;
    }
  }
  expect(last.result).toEqual({ content: [{ type: "text", text: REFUSED["device-limit"] }], isError: true });
  expect(((await (await call(access, "tools/list")).json()) as any).result.tools).toEqual([{ name: "project_summary" }]);
  // Межа одного пристрою іншого не зачіпає.
  const other = (await new Shared().connect()) as Shared;
  expect((await call((await connect(other)).access)).status).toBe(200);
  // До сорока викликів поспіль.
}, 60_000);

test("вимикач: нових не пускає, у чаті пояснює, пристрій власника працює", async () => {
  const app = (await new Shared().connect()) as Shared;
  const { access } = await connect(app);
  const owner = new App(PORT);
  owner.id = OWNER;
  await owner.connect();
  await server.stop();
  server = await serve(PORT, { ...VARS, SHARED: "off" }, true);

  const reply = (await (await call(access)).json()) as any;
  expect(reply.result.content[0].text).toBe(REFUSED.paused);
  expect(((await (await call(access, "tools/list")).json()) as any).result.tools.length).toBe(1);
  const refused = await fetch(`${BASE}/device/${app.id}`, {
    headers: {
      upgrade: "websocket", authorization: `Bearer ${app.secret}`, "x-slicenv-mode": "oauth",
      "x-slicenv-protocol": "1", "x-slicenv-client-hash": sha(app.token),
    },
  });
  expect([refused.status, refused.headers.get("x-slicenv-reason")]).toEqual([503, "paused"]);
  // Сторінка входу каже про це ще до коду, якого програма не видасть.
  const login = new Login();
  const page = await login.request(`/authorize?${new URLSearchParams(login.params)}`, { headers: { "accept-language": "uk" } });
  expect(await page.text()).toContain("тимчасово не приймає нових підключень");
  // Старий шлях із ключем — без змін.
  owner.onFrame = (f) => f.t === "req" && owner.answer(f, { ok: true });
  await owner.connect();
  expect((await owner.rpc("ping")).status).toBe(200);

  // Загальна добова межа: пристрій, на який запасу вже немає, чує іншу причину.
  await server.stop();
  server = await serve(PORT, { ...VARS, SHARED_DAILY: "requests=1" }, true);
  const late = new Shared();
  const busy = await fetch(`${BASE}/device/${late.id}`, {
    headers: {
      upgrade: "websocket", authorization: `Bearer ${late.secret}`, "x-slicenv-mode": "oauth",
      "x-slicenv-protocol": "1", "x-slicenv-client-hash": sha(late.token),
    },
  });
  expect([busy.status, busy.headers.get("x-slicenv-reason")]).toEqual([503, "busy"]);
  // Дозвіл переживає перезапуски сервера.
  await server.stop();
  server = await serve(PORT, VARS, true);
  await app.connect();
  expect((await call(access)).status).toBe(200);
}, 60_000);
