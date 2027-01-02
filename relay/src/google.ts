//! Вхід через Google (docs/ACCOUNT.md): authorization code + PKCE + state + nonce, область лише `openid`.
//! Адреси й перевірки — за https://developers.google.com/identity/openid-connect/openid-connect.
import { readText, toHex } from "./http";

declare global {
  /** Секрети й тестова адреса: у `wrangler.jsonc` їх немає. */
  interface Env {
    GOOGLE_CLIENT_SECRET?: string;
    ACCOUNT_KEY?: string;
    GOOGLE_TEST_ORIGIN?: string;
  }
}

export interface Google {
  client: string;
  secret: string;
  /** Ключ, без якого з назви об’єкта `Account` не дізнатися, чий це акаунт, навіть перебором. */
  key: string;
  authorize: string;
  token: string;
}

const ANSWER_MS = 8_000;
const encoder = new TextEncoder();

/** `null` — вхід не налаштовано: сервер поводиться так, ніби його не існує. */
export function google(env: Env): Google | null {
  const [client, secret, key] = [env.GOOGLE_CLIENT_ID, env.GOOGLE_CLIENT_SECRET, env.ACCOUNT_KEY].map((text) => String(text ?? "").trim());
  if (!client || !secret || !key || key.length < 32) return null;
  // Підставний Google тестів — лише на цьому самому комп’ютері: описка не відправить коду кудись іще.
  const test = /^http:\/\/127\.0\.0\.1:\d{1,5}$/.test(env.GOOGLE_TEST_ORIGIN ?? "") ? env.GOOGLE_TEST_ORIGIN : undefined;
  return {
    client, secret, key,
    authorize: test ? `${test}/auth` : "https://accounts.google.com/o/oauth2/v2/auth",
    token: test ? `${test}/token` : "https://oauth2.googleapis.com/token",
  };
}

export const callbackOf = (origin: string) => `${origin}/account/callback`;

/** Сторінка вибору акаунта Google. */
export function googlePage(google: Google, origin: string, ask: { state: string; nonce: string; challenge: string }): string {
  const url = new URL(google.authorize);
  url.search = new URLSearchParams({
    response_type: "code",
    client_id: google.client,
    redirect_uri: callbackOf(origin),
    scope: "openid",
    state: ask.state,
    nonce: ask.nonce,
    code_challenge: ask.challenge,
    code_challenge_method: "S256",
    // Без цього Google мовчки взяв би той акаунт, у який браузер уже ввійшов.
    prompt: "select_account",
  }).toString();
  return url.href;
}

/**
 * Обмінює код Google на `sub`. `null` — Google відмовив або `id_token` не наш. Підпису не перевіряємо: токен прийшов
 * просто з `token_endpoint` за TLS (OpenID Connect Core, 3.1.3.7). Токени далі цієї функції не йдуть.
 */
export async function subject(google: Google, origin: string, answer: { code: string; verifier: string; nonce: string }): Promise<string | null> {
  const body = new URLSearchParams({
    grant_type: "authorization_code",
    code: answer.code,
    client_id: google.client,
    client_secret: google.secret,
    redirect_uri: callbackOf(origin),
    code_verifier: answer.verifier,
  });
  try {
    const reply = await fetch(google.token, { method: "POST", body, redirect: "manual", signal: AbortSignal.timeout(ANSWER_MS) });
    if (reply.status !== 200) return null;
    const token = (JSON.parse((await readText(reply, 16 * 1024)) ?? "null") as { id_token?: unknown } | null)?.id_token;
    return typeof token === "string" ? verified(token, google.client, answer.nonce) : null;
  } catch {
    return null;
  }
}

/** `sub` з `id_token`, виданого саме цьому серверу й саме для цього входу. */
export function verified(token: string, client: string, nonce: string, now = Date.now()): string | null {
  const parts = token.split(".");
  if (parts.length !== 3) return null;
  let claims: Record<string, unknown>;
  try {
    const bytes = Uint8Array.from(atob(parts[1]!.replaceAll("-", "+").replaceAll("_", "/")), (c) => c.charCodeAt(0));
    claims = JSON.parse(new TextDecoder().decode(bytes)) as Record<string, unknown>;
  } catch {
    return null;
  }
  if (typeof claims !== "object" || claims === null) return null;
  const { iss, aud, exp, sub } = claims;
  if (iss !== "https://accounts.google.com" && iss !== "accounts.google.com") return null;
  if (aud !== client || claims["nonce"] !== nonce) return null;
  if (typeof exp !== "number" || exp * 1000 <= now) return null;
  return typeof sub === "string" && /^[\x21-\x7e]{1,255}$/.test(sub) ? sub : null;
}

/** Назва об’єкта `Account`: сам `sub` ніде не зберігається. */
export async function accountName(google: Google, sub: string): Promise<string> {
  const key = await crypto.subtle.importKey("raw", encoder.encode(google.key), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return toHex(new Uint8Array(await crypto.subtle.sign("HMAC", key, encoder.encode(`google:${sub}`))));
}
