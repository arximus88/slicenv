import { Device } from "./device";
import { fail } from "./http";

export { Device };

const ID = /^[0-9a-f]{32}$/;

/**
 * Маршрути (`id` — не секрет, секрети лише в заголовку `Authorization`):
 *   GET  /device/<id>    WebSocket Slicenv, Bearer — секрет пристрою
 *   POST /mcp/<id>       MCP Streamable HTTP, Bearer — токен клієнта
 *   PUT  /u/<id>/<ключ>  файл моделі за одноразовим ключем
 */
export default {
  async fetch(request, env): Promise<Response> {
    const parts = new URL(request.url).pathname.split("/").slice(1);
    const [kind = "", id = ""] = parts;
    const known =
      ((kind === "device" || kind === "mcp") && parts.length === 2) || (kind === "u" && parts.length === 3);
    if (!known || !ID.test(id)) return fail(404, "not found");

    const ip = request.headers.get("cf-connecting-ip") ?? "local";
    const { success } = await env.IP_LIMIT.limit({ key: ip });
    if (!success) return fail(429, "too many requests");

    const allowed = env.ALLOWED_DEVICES.split(",").map((s: string) => s.trim()).filter(Boolean);
    if (allowed.length > 0 && !allowed.includes(id)) {
      return kind === "device" ? fail(403, "device is not allowed on this relay") : fail(401, "unauthorized");
    }
    try {
      return await env.DEVICE.getByName(id).fetch(request);
    } catch {
      // Без подробиць: у повідомленні могла б опинитися адреса з ключем.
      return fail(503, "relay is restarting, try again");
    }
  },
} satisfies ExportedHandler<Env>;
