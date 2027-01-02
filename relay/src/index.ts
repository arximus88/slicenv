import { tier } from "./access";
import { Account } from "./account";
import { Device } from "./device";
import { deviceOf, isAccess } from "./grants";
import { fail } from "./http";
import { Hub } from "./hub";
import { authorize, metadata, revoke, tokens, unauthorized, wait } from "./oauth";
import { signIn } from "./signin";

export { Account, Device, Hub };

const ID = /^[0-9a-f]{32}$/;

/**
 * Маршрути (`id` — не секрет, секрети лише в заголовку `Authorization`):
 *   GET  /device/<id>    WebSocket Slicenv, Bearer — секрет пристрою
 *   POST /mcp            MCP Streamable HTTP, Bearer — токен OAuth; пристрій названо в токені
 *   POST /mcp/<id>       те саме для власного воркера, Bearer — токен клієнта
 *   PUT  /u/<id>/<ключ>  файл моделі за одноразовим ключем
 *   /.well-known/…, /authorize, /authorize/wait, /token, /revoke — вхід за OAuth (`oauth.ts`)
 *   /account/start, /account/callback — вхід через Google (`signin.ts`); без його налаштувань — 404
 */
export default {
  async fetch(request, env): Promise<Response> {
    try {
      return await route(request, env);
    } catch {
      // Без подробиць: у повідомленні могла б опинитися адреса з ключем.
      return fail(503, "relay is restarting, try again");
    }
  },
} satisfies ExportedHandler<Env>;

async function route(request: Request, env: Env): Promise<Response> {
  const url = new URL(request.url);
  const parts = url.pathname.split("/").slice(1);
  const [kind = "", id = ""] = parts;
  const ip = request.headers.get("cf-connecting-ip") ?? "local";
  const over = async (limit: RateLimit, key: string) => !(await limit.limit({ key })).success;
  // Запити Claude від усіх людей ідуть із кількох спільних адрес: межа — на пристрій, а на адресу
  // лише груба, від потоку вигаданих пристроїв.
  const busy = async (device: string) =>
    (await over(env.FLOOD_LIMIT, ip)) || (await over(env.DEVICE_LIMIT, `${ip}|${device}`));
  const tooMany = () => fail(429, "too many requests");

  if (parts.length === 1 || kind === ".well-known" || url.pathname === "/authorize/wait") {
    const found = metadata(url);
    if (found) return found;
    switch (url.pathname) {
      case "/mcp": {
        const token = /^Bearer (\S+)$/i.exec(request.headers.get("authorization") ?? "")?.[1];
        const device = token && isAccess(token) ? deviceOf(token) : undefined;
        if (!device) return unauthorized(url, token !== undefined);
        return (await busy(device)) ? tooMany() : env.DEVICE.getByName(device).fetch(request);
      }
      case "/token":
        return tokens(request, env, busy);
      case "/revoke":
        return revoke(request, env, busy);
      case "/authorize":
        return (await over(env.IP_LIMIT, ip)) ? tooMany() : authorize(request, env, url);
      case "/authorize/wait":
        return (await over(env.IP_LIMIT, ip)) ? tooMany() : wait(request, env, url);
    }
    return fail(404, "not found");
  }

  if (kind === "account") {
    if (await over(env.IP_LIMIT, ip)) return tooMany();
    return (await signIn(request, env, url)) ?? fail(404, "not found");
  }

  const known =
    ((kind === "device" || kind === "mcp") && parts.length === 2) || (kind === "u" && parts.length === 3);
  if (!known || !ID.test(id)) return fail(404, "not found");
  if (kind === "u" ? await busy(id) : await over(env.IP_LIMIT, ip)) return tooMany();
  if (tier(env, id) === "denied") {
    return kind === "device" ? fail(403, "device is not allowed on this relay") : fail(401, "unauthorized");
  }
  return env.DEVICE.getByName(id).fetch(request);
}
