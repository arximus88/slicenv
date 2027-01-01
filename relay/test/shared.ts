//! Спільний сервер для тестів: домен клієнта, удаваний Slicenv з OAuth, браузер і Claude.
import { expect } from "bun:test";
import { ALPHABET } from "../src/oauth";
import { App, hex, sha, until } from "./harness";

/** Інший порт — щоб запускати файли тестів одночасно: `RELAY_TEST_PORT=18790 bun test computers`. */
export const PORT = Number(process.env["RELAY_TEST_PORT"] ?? 18788);
export const BASE = `http://127.0.0.1:${PORT}`;
export const CLIENT_PORT = PORT + 1;
export const CLIENT = `http://127.0.0.1:${CLIENT_PORT}/claude.json`;
export const REDIRECT = `http://127.0.0.1:${CLIENT_PORT}/callback`;
export const OWNER = hex(16);
export const VARS = {
  SHARED: "on",
  ALLOWED_DEVICES: OWNER,
  OAUTH_CLIENT_HOSTS: `127.0.0.1:${CLIENT_PORT}`,
  DEVICE_DAILY: "requests=40 uploads=2 mb=40",
  SHARED_DAILY: "requests=100000",
};
/** Домен клієнта: справжній документ і кілька поганих. */
export const startClients = () => Bun.serve({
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

export const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString("base64url");
export const newCode = () => Array.from(crypto.getRandomValues(new Uint8Array(8)), (b) => ALPHABET[b % ALPHABET.length]).join("");
/** Окрема адреса на кожен тест: ліміти спроб — на IP. */
let nextIp = 1;
export const freshIp = () => `198.51.100.${nextIp++}`;

/** Slicenv, підключений до спільного сервера. */
export class Shared extends App {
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
export class Login {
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

export const call = (token: string, method = "tools/call") =>
  fetch(`${BASE}/mcp`, {
    method: "POST",
    headers: { authorization: `Bearer ${token}`, "content-type": "application/json", accept: "application/json, text/event-stream" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 7, method, params: { name: "project_summary" } }),
  });

export async function connect(app: Shared) {
  const login = new Login();
  await login.open();
  const back = await login.finish(await login.enter(await app.code()));
  const code = back.searchParams.get("code")!;
  const reply = await login.exchange(code);
  expect(reply.status).toBe(200);
  const tokens = (await reply.json()) as Record<string, any>;
  return { login, code, back, access: tokens["access_token"] as string, refresh: tokens["refresh_token"] as string, tokens };
}
export const refresh = (login: Login, token: string, over: Record<string, string> = {}) =>
  login.token({ grant_type: "refresh_token", refresh_token: token, client_id: CLIENT, ...over });
