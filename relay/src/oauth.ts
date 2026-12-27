//! Вхід за OAuth 2.1 для єдиної адреси `/mcp`: метадані, сторінка з кодом, токени.
//! Стан — у Durable Object пристрою (`grants.ts`), коди — у `hub.ts`; тут лише HTTP.
import { type Tier, tier } from "./access";
import { findClient, isLoopback, redirectAllowed } from "./client";
import type { Device } from "./device";
import { callback, deviceOf, type LoginRequest, SCOPE } from "./grants";
import { randomHex, readText, sha256, toHex } from "./http";
import type { Source } from "./hub";
import { form, type FormError, type Lang, language, notice, waiting } from "./page";

const NO_STORE = { "cache-control": "no-store" };
const COOKIE = "__Host-slicenv-login";
/** Без схожих на вигляд: 0/O, 1/I/L, 2/Z, 5/S, 8/B, U/V. Той самий набір — у crates/mcp/src/relay.rs. */
export const ALPHABET = "34679ACDEFGHJKMNPQRTVWXY";
const CODE = new RegExp(`^[${ALPHABET}]{8}$`);

export const resourceOf = (url: URL) => `${url.origin}/mcp`;

export function unauthorized(url: URL, invalid: boolean): Response {
  const error = invalid ? 'error="invalid_token", ' : "";
  return Response.json(
    { error: invalid ? "invalid_token" : "unauthorized" },
    {
      status: 401,
      headers: {
        ...NO_STORE,
        "www-authenticate": `Bearer ${error}resource_metadata="${url.origin}/.well-known/oauth-protected-resource/mcp", scope="${SCOPE}"`,
      },
    },
  );
}

export function metadata(url: URL): Response | null {
  const { origin, pathname } = url;
  const json = (body: object) => Response.json(body, { headers: { "cache-control": "public, max-age=300", "access-control-allow-origin": "*" } });
  switch (pathname) {
    case "/.well-known/oauth-protected-resource":
    case "/.well-known/oauth-protected-resource/mcp":
      return json({
        resource: resourceOf(url),
        authorization_servers: [origin],
        scopes_supported: [SCOPE],
        bearer_methods_supported: ["header"],
        resource_name: "Slicenv",
      });
    case "/.well-known/oauth-authorization-server":
      return json({
        issuer: origin,
        authorization_endpoint: `${origin}/authorize`,
        token_endpoint: `${origin}/token`,
        revocation_endpoint: `${origin}/revoke`,
        scopes_supported: [SCOPE, "offline_access"],
        response_types_supported: ["code"],
        response_modes_supported: ["query"],
        grant_types_supported: ["authorization_code", "refresh_token"],
        token_endpoint_auth_methods_supported: ["none"],
        revocation_endpoint_auth_methods_supported: ["none"],
        code_challenge_methods_supported: ["S256"],
        client_id_metadata_document_supported: true,
        authorization_response_iss_parameter_supported: true,
      });
  }
  return null;
}

// ---------- сторінка входу ----------

/** Запит, який уже можна показувати людині; `Response` — відмова. */
async function check(query: string, url: URL, env: Env, lang: Lang): Promise<LoginRequest | Response> {
  const params = new URLSearchParams(query);
  // Повторений параметр (`redirect_uri` двічі) різні програми читають по-різному.
  if (query.length > 8192 || new Set(params.keys()).size !== [...params.keys()].length) return notice(lang, "broken", 400);
  const found = await findClient(params.get("client_id") ?? "", env.OAUTH_CLIENT_HOSTS);
  if (found === "unavailable") return notice(lang, "unavailable", 503);
  const redirect = params.get("redirect_uri") ?? "";
  // Доки адресу повернення не перевірено, туди не надсилаємо нічого, навіть помилки.
  if (!found || !redirectAllowed(redirect, found.redirects)) return notice(lang, "broken", 400);
  const request: LoginRequest = {
    client: found.client,
    redirect,
    challenge: params.get("code_challenge") ?? "",
    state: params.get("state"),
    resource: resourceOf(url),
    issuer: url.origin,
  };
  const refuse = (error: string, error_description: string) =>
    redirectTo(callback(request, { error, error_description }));
  if (params.get("response_type") !== "code") return refuse("unsupported_response_type", "use response_type=code");
  if (params.get("code_challenge_method") !== "S256" || !/^[A-Za-z0-9_-]{43}$/.test(request.challenge)) {
    return refuse("invalid_request", "PKCE with S256 is required");
  }
  const resource = params.get("resource");
  if (resource !== null && resource !== request.resource) return refuse("invalid_target", `resource must be ${request.resource}`);
  return request;
}

const redirectTo = (location: string, headers: Record<string, string> = {}) =>
  new Response(null, { status: 302, headers: { ...NO_STORE, "referrer-policy": "no-referrer", location, ...headers } });

const browserOf = (request: Request) =>
  new RegExp(`(?:^|; )${COOKIE}=([0-9a-f]{64})(?:;|$)`).exec(request.headers.get("cookie") ?? "")?.[1];

/** Форму міг показати лише цей сервер, цьому браузеру й саме з цим запитом. */
const formToken = async (browser: string, attempt: string, query: string) =>
  toHex(await sha256(`slicenv-form\n${browser}\n${attempt}\n${query}`));

async function show(login: LoginRequest, query: string, browser: string, attempt: string, lang: Lang, env: Env, error?: FormError): Promise<Response> {
  const redirect = new URL(login.redirect);
  return form(lang, {
    client: login.client,
    redirect,
    loopback: isLoopback(redirect),
    cancel: callback(login, { error: "access_denied" }),
    hidden: { request: query, attempt, token: await formToken(browser, attempt, query) },
    error,
    // Без пристрою: чи пустив би сервер будь-кого.
    closed: tier(env, "") === "paused",
    headers: { "set-cookie": `${COOKIE}=${browser}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=1800` },
  });
}

export async function authorize(request: Request, env: Env, url: URL): Promise<Response> {
  const lang = language(request);
  if (request.method === "GET") {
    const query = url.search.slice(1);
    const login = await check(query, url, env, lang);
    if (login instanceof Response) return login;
    // Друга вкладка не скасовує першої: cookie браузера лишається.
    return show(login, query, browserOf(request) ?? randomHex(32), randomHex(16), lang, env);
  }
  if (request.method !== "POST") return new Response(null, { status: 405, headers: { allow: "GET, POST" } });

  const fields = await readForm(request);
  const browser = browserOf(request);
  const site = request.headers.get("sec-fetch-site");
  const origin = request.headers.get("origin");
  const { request: query = "", attempt = "", token = "", code = "" } = fields ?? {};
  if (
    !browser || !/^[0-9a-f]{32}$/.test(attempt) || (site !== null && site !== "same-origin") ||
    // `Referrer-Policy: no-referrer` перетворює Origin форми на `null`: тоді вирішують cookie й печатка.
    (origin !== null && origin !== "null" && origin !== url.origin) ||
    token !== (await formToken(browser, attempt, query))
  ) return notice(lang, "broken", 400);
  const login = await check(query, url, env, lang);
  if (login instanceof Response) return login;

  const again = (error: FormError) => show(login, query, browser, attempt, lang, env, error);
  const typed = code.toUpperCase().replace(/[\s-]/g, "");
  if (!CODE.test(typed)) return again("wrong");
  const hash = toHex(await sha256(`slicenv-code:${typed}`));
  const found = await env.HUB.getByName("hub").redeem(hash, attempt, await sourceOf(request));
  if ("error" in found) return again(found.error);
  if (closed(tier(env, found.device))) return notice(lang, "paused", 503);
  const id = await env.DEVICE.getByName(found.device).begin(login, browser, String(request.cf?.country ?? ""));
  if (!id) return again("offline");
  return new Response(null, { status: 303, headers: { ...NO_STORE, location: `/authorize/wait?device=${found.device}&login=${id}` } });
}

/** Чекання на відповідь у Slicenv; браузер перечитує сторінку сам. */
export async function wait(request: Request, env: Env, url: URL): Promise<Response> {
  const lang = language(request);
  const device = url.searchParams.get("device") ?? "";
  const browser = browserOf(request);
  if (!/^[0-9a-f]{32}$/.test(device) || !browser) return notice(lang, "gone", 400);
  const state = await env.DEVICE.getByName(device).poll(url.searchParams.get("login") ?? "", browser);
  switch (state.status) {
    case "waiting":
      return waiting(lang, state.number);
    case "redirect":
      return redirectTo(state.url);
    case "gone":
      return notice(lang, "gone", 400);
  }
}

// ---------- токени ----------

const oauthError = (status: number, error: string, error_description: string) =>
  Response.json({ error, error_description }, { status, headers: NO_STORE });

export async function tokens(request: Request, env: Env, limited: (device: string) => Promise<boolean>): Promise<Response> {
  const fields = await readForm(request);
  if (!fields) return oauthError(400, "invalid_request", "send application/x-www-form-urlencoded without repeated fields");
  const { grant_type: type } = fields;
  if (type !== "authorization_code" && type !== "refresh_token") {
    return oauthError(400, "unsupported_grant_type", "use authorization_code or refresh_token");
  }
  const secret = fields[type === "refresh_token" ? "refresh_token" : "code"] ?? "";
  const stub = await deviceStub(secret, env, limited);
  if (stub instanceof Response) return stub;
  const reply = await stub?.token(fields);
  return reply
    ? Response.json(reply, { headers: { ...NO_STORE, pragma: "no-cache" } })
    : oauthError(400, "invalid_grant", "the code or token is wrong, used or expired: connect Slicenv again");
}

/** Відповідь однакова для чинного й вигаданого токена (RFC 7009). */
export async function revoke(request: Request, env: Env, limited: (device: string) => Promise<boolean>): Promise<Response> {
  const fields = await readForm(request);
  if (!fields?.["token"]) return oauthError(400, "invalid_request", "token is required");
  const stub = await deviceStub(fields["token"], env, limited);
  if (stub instanceof Response) return stub;
  await stub?.revokeToken(fields["token"]);
  return new Response(null, { status: 200, headers: NO_STORE });
}

async function deviceStub(secret: string, env: Env, limited: (device: string) => Promise<boolean>): Promise<DurableObjectStub<Device> | Response | null> {
  const device = deviceOf(secret);
  if (!device) return null;
  if (await limited(device)) return oauthError(429, "temporarily_unavailable", "too many requests");
  return env.DEVICE.getByName(device);
}

const closed = (tier: Tier) => tier === "paused" || tier === "denied";

// ---------- дрібниці ----------

async function readForm(request: Request): Promise<Record<string, string> | null> {
  if (request.method !== "POST") return null;
  if (!request.headers.get("content-type")?.toLowerCase().startsWith("application/x-www-form-urlencoded")) return null;
  const text = await readText(request, 16 * 1024);
  if (text === null) return null;
  const params = [...new URLSearchParams(text)];
  const fields = Object.fromEntries(params);
  return Object.keys(fields).length === params.length ? fields : null;
}

/** Адреса — лише для лічильників, хешем. IPv6 — мережами: /64 має одна людина, /48 легко отримати одному. */
export async function sourceOf(request: Request): Promise<Source> {
  const ip = request.headers.get("cf-connecting-ip") ?? "local";
  const parts = ip.includes(":") ? expand(ip) : null;
  const key = async (net: string) => toHex(await sha256(`slicenv-ip:${net}`)).slice(0, 32);
  return { ip: await key(parts?.slice(0, 4).join(":") ?? ip), net: await key(parts?.slice(0, 3).join(":") ?? ip) };
}

function expand(ip: string): string[] {
  const [head = "", tail] = ip.split("::");
  const left = head.split(":").filter(Boolean);
  if (tail === undefined) return left;
  const right = tail.split(":").filter(Boolean);
  return [...left, ...Array<string>(Math.max(0, 8 - left.length - right.length)).fill("0"), ...right];
}
