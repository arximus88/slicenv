//! Сторінки входу через Google (docs/ACCOUNT.md): `/account/start` веде до Google, `/account/callback` приймає відповідь
//! і повертає браузер до Slicenv на тому самому комп’ютері. Стан — в об’єкті пристрою (`account.ts`).
import { accountName, google, googlePage, subject } from "./google";
import { fail, randomHex } from "./http";
import { sourceOf } from "./oauth";
import { language, notice } from "./page";

/**
 * Окрема від cookie сторінки з кодом: повернення з Google — перехід з іншого сайту, а `SameSite=Strict` браузер
 * тоді не надсилає. `Lax` шле його лише з таким переходом, а не з прихованими запитами.
 */
const COOKIE = "__Host-slicenv-google";
const cookie = (value: string, seconds: number) => `${COOKIE}=${value}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=${seconds}`;
const browserOf = (request: Request) =>
  new RegExp(`(?:^|; )${COOKIE}=([0-9a-f]{64})(?:;|$)`).exec(request.headers.get("cookie") ?? "")?.[1];

const redirect = (location: string, cookie: string) =>
  new Response(null, { status: 302, headers: { "cache-control": "no-store", "referrer-policy": "no-referrer", location, "set-cookie": cookie } });

/** `null` — такого шляху немає: вхід не налаштовано або адреса інша. */
export async function signIn(request: Request, env: Env, url: URL): Promise<Response | null> {
  const settings = google(env);
  if (!settings || (url.pathname !== "/account/start" && url.pathname !== "/account/callback")) return null;
  if (request.method !== "GET") return fail(405, "use GET", { allow: "GET" });
  const lang = language(request);
  const gone = () => notice(lang, "signin", 400);
  const params = url.searchParams;
  // Повторений параметр різні програми читають по-різному.
  if (new Set(params.keys()).size !== [...params.keys()].length) return gone();

  if (url.pathname === "/account/start") {
    const [, device, id] = /^([0-9a-f]{32})_([0-9a-f]{32})$/.exec(params.get("login") ?? "") ?? [];
    if (!device || !id) return gone();
    if (!(await env.HUB.getByName("hub").enter(await sourceOf(request)))) return notice(lang, "crowded", 429);
    const browser = randomHex(32);
    const ask = await env.DEVICE.getByName(device).signInStart(id, browser);
    if (ask === "busy" || ask === "device-limit") return notice(lang, "busy", 503);
    if (ask === "paused") return notice(lang, "paused", 503);
    return ask ? redirect(googlePage(settings, url.origin, ask), cookie(browser, 600)) : gone();
  }

  const state = params.get("state") ?? "";
  const [, device] = /^([0-9a-f]{32})_[0-9a-f]{64}$/.exec(state) ?? [];
  const browser = browserOf(request);
  if (!device || !browser) return gone();
  const stub = env.DEVICE.getByName(device);
  const login = await stub.signInBack(state, browser);
  if (!login) return gone();
  const code = params.get("code");
  const sub = code && code.length <= 2048 && !params.has("error") ? await subject(settings, url.origin, { code, ...login }) : null;
  const result = sub
    ? { account: await accountName(settings, sub) }
    : { error: params.get("error") === "access_denied" ? ("denied" as const) : ("failed" as const) };
  const back = await stub.signInAnswer(login.id, result);
  return back ? redirect(back, cookie("", 0)) : gone();
}
