//! Воркер у справжньому workerd (`wrangler dev`, без входу в Cloudflare) з удаваним застосунком.
import { afterAll, afterEach, beforeAll, expect, setDefaultTimeout, test } from "bun:test";
import { declaredLength, sealed, Signal } from "../src/http";
import { OFFLINE } from "../src/rpc";
import { App, closeApps, eventData, hex, MB, serve, type Server, until } from "./harness";

const PORT = 18787;
const BASE = `http://127.0.0.1:${PORT}`;
let server: Server;
// Запити йдуть у справжній workerd: на зайнятій машині типових п’яти секунд замало.
setDefaultTimeout(30_000);
beforeAll(async () => {
  server = await serve(PORT);
}, 60_000);
afterAll(() => server.stop());
afterEach(closeApps);

test("без секрету — 401, і невідомий пристрій не відрізнити від чужого токена", async () => {
  const app = await new App().connect();
  const stranger = new App();
  const wrong = await app.rpc("ping", {}, { token: hex(32) });
  const unknown = await stranger.rpc("ping");
  expect([wrong.status, unknown.status]).toEqual([401, 401]);
  expect(await wrong.text()).toBe(await unknown.text());
  expect((await fetch(`${BASE}/mcp/${app.id}?token=${app.token}`, { method: "POST" })).status).toBe(401);
  expect((await fetch(`${BASE}/mcp/нема`)).status).toBe(404);
});

test("іконка й сторінка віддаються без токена, решта шляхів іде у воркер", async () => {
  for (const [path, type] of [["/", "text/html"], ["/favicon.ico", "image/"], ["/favicon.svg", "image/svg+xml"]]) {
    const reply = await fetch(BASE + path);
    expect(reply.status).toBe(200);
    expect(reply.headers.get("content-type")).toStartWith(type!);
  }
  expect((await fetch(`${BASE}/other`)).status).toBe(404);
});

test("ідентифікатор закріплено за першим секретом пристрою", async () => {
  const app = await new App().connect();
  expect(app.connect({ secret: hex(32) })).rejects.toThrow();
  expect((await app.rpc("ping", {}, { token: app.secret })).status).toBe(401);
});

test("запит доходить до застосунку, відповідь — до клієнта", async () => {
  const app = new App();
  app.onFrame = (f) => f.t === "req" && app.answer(f, { ok: true });
  await app.connect();
  const init = await app.rpc("initialize", { protocolVersion: "2025-11-25" }, { headers: { "mcp-protocol-version": "2025-11-25", cookie: "c=1" } });
  expect(init.status).toBe(200);
  expect(init.headers.get("mcp-session-id")).toMatch(/^[0-9a-f-]{36}$/);
  expect(eventData(await init.text())).toEqual([{ jsonrpc: "2.0", id: 7, result: { ok: true } }]);
  const [frame] = app.frames;
  // Ні токена, ні сторонніх заголовків застосунок не отримує.
  expect(frame.headers).toEqual({ "mcp-protocol-version": "2025-11-25" });
  expect(frame.session).toBe(init.headers.get("mcp-session-id"));
  expect((await fetch(`${BASE}/mcp/${app.id}`, { headers: { authorization: `Bearer ${app.token}` } })).status).toBe(405);
});

test("прогрес приходить одразу, а не разом із результатом", async () => {
  const app = new App();
  app.onFrame = (f) => {
    if (f.t !== "req") return;
    app.send({ t: "ack", id: f.id });
    app.send({ t: "head", id: f.id, status: 200, type: "text/event-stream" });
    app.send({ t: "data", id: f.id, text: "data: {\"progress\":1}\n\n" });
  };
  await app.connect();
  const gone = new AbortController();
  const response = await app.rpc("tools/call", { name: "slice_plate" }, { signal: gone.signal });
  const reader = response.body!.getReader();
  expect(new TextDecoder().decode((await reader.read()).value)).toContain("progress");
  // Застосунок ще не закінчив; клієнт пішов — застосунок має про це дізнатись.
  gone.abort();
  await until(() => app.frames.some((f) => f.t === "cancel" && f.id === app.frames[0].id), 20_000);
}, 25_000);

test("офлайн — помилка інструмента, а перелік інструментів лишається", async () => {
  const app = await new App().connect();
  await Bun.sleep(100); // hello не має відповіді
  app.ws!.close();
  await until(() => app.closed);
  const call = await (await app.rpc("tools/call", { name: "project_summary" })).json();
  expect(call).toEqual({ jsonrpc: "2.0", id: 7, result: { content: [{ type: "text", text: OFFLINE }], isError: true } });
  const list = await (await app.rpc("tools/list")).json();
  expect(list.result.tools).toEqual([{ name: "project_summary" }]);
  const init = await (await app.rpc("initialize", { protocolVersion: "2025-06-18" })).json();
  expect(init.result.protocolVersion).toBe("2025-06-18");
  expect((await app.upload("x")).status).toBe(503);
});

test("обрив посеред виклику завершує його помилкою, нове підключення працює", async () => {
  const app = new App();
  app.onFrame = (f) => {
    app.send({ t: "ack", id: f.id });
    app.send({ t: "head", id: f.id, status: 200, type: "text/event-stream" });
  };
  await app.connect();
  const response = await app.rpc("tools/call", { name: "slice_plate" });
  app.ws!.close();
  const [event] = eventData(await response.text());
  expect(event.result.isError).toBe(true);
  expect(event.id).toBe(7);
  app.onFrame = (f) => f.t === "req" && app.answer(f, { back: true });
  await app.connect();
  expect(await (await app.rpc("ping")).text()).toContain("back");
});

test("застосунок мовчить — помилка за 10 с, а не зависання", async () => {
  const app = await new App().connect();
  const started = Date.now();
  const reply = await (await app.rpc("tools/call", { name: "pick" })).json();
  expect(reply.result.isError).toBe(true);
  expect(Date.now() - started).toBeLessThan(13_000);
  await until(() => app.closed === 4002);
}, 20_000);

test("новий токен одразу відкликає старий, старе підключення закрито", async () => {
  const app = await new App().connect();
  const old = app.token;
  const first = app.ws!;
  let code = 0;
  first.onclose = (e) => (code = e.code);
  app.token = hex(32);
  app.onFrame = (f) => f.t === "req" && app.answer(f, {});
  await app.connect();
  await until(() => code === 4001);
  expect((await app.rpc("ping", {}, { token: old })).status).toBe(401);
  expect((await app.rpc("ping")).status).toBe(200);
});

test("не більше 8 одночасних запитів, завелике тіло — 413, не JSON-RPC — 400", async () => {
  const app = new App();
  app.onFrame = (f) => f.t === "req" && app.send({ t: "ack", id: f.id });
  await app.connect();
  const stop = new AbortController();
  const busy = Array.from({ length: 8 }, () => app.rpc("tools/call", {}, { signal: stop.signal }).catch(() => null));
  await until(() => app.frames.length === 8);
  expect((await app.rpc("tools/call")).status).toBe(429);
  stop.abort();
  await Promise.all(busy);
  expect((await app.rpc("tools/call", { data: "x".repeat(300_000) })).status).toBe(413);
  const batch = await fetch(`${BASE}/mcp/${app.id}`, { method: "POST", headers: { authorization: `Bearer ${app.token}` }, body: "[]" });
  expect(batch.status).toBe(400);
});

const accept = (app: App) => (f: any) => {
  if (f.t === "up_begin") app.send({ t: "up_ready", id: f.id });
  if (f.t === "up_end") app.send({ t: "up_done", id: f.id, result: { upload_id: "u1", size_bytes: app.received } });
};

test("30 МБ проходить, понад 30 МБ — 413 і скасування", async () => {
  const app = new App();
  app.onFrame = accept(app);
  await app.connect();
  const ok = await app.upload(new Uint8Array(30 * MB));
  expect(await ok.json()).toEqual({ upload_id: "u1", size_bytes: 30 * MB });
  expect((await app.upload(new Uint8Array(30 * MB + 1))).status).toBe(413);
  // Без Content-Length: межу видно лише на льоту.
  app.received = 0;
  const chunks = new ReadableStream({
    async pull(c) {
      c.enqueue(new Uint8Array(MB));
    },
  });
  const big = await app.upload(chunks).then((r) => r.status, () => 413);
  expect(big).toBe(413);
  expect(app.received).toBeLessThanOrEqual(30 * MB);
  await until(() => app.frames.at(-1).t === "up_abort");
}, 30_000);

test("протитиск: без підтверджень у дорозі не більше 1 МБ", async () => {
  const app = new App();
  app.onFrame = accept(app);
  app.acking = false;
  await app.connect();
  const upload = app.upload(new Uint8Array(8 * MB));
  await until(() => app.received >= MB);
  await Bun.sleep(300);
  expect(app.received).toBe(MB);
  app.acking = true;
  app.send({ t: "up_ack", id: app.frames[0].id, bytes: app.received });
  expect((await upload).status).toBe(200);
  expect(app.received).toBe(8 * MB);
});

test("ключ перевіряє застосунок: відмова доходить до curl", async () => {
  const app = new App();
  app.onFrame = (f) => f.t === "up_begin" && app.send({ t: "up_fail", id: f.id, status: 404, error: "адреса недійсна" });
  await app.connect();
  const reply = await app.upload("PK");
  expect(reply.status).toBe(404);
  expect(await reply.json()).toEqual({ error: "адреса недійсна" });
  expect((await fetch(`${BASE}/u/${app.id}/short`, { method: "PUT", body: "x" })).status).toBe(404);
});

/** Запит дослівно: `fetch` сам не надішле некоректного заголовка. Повертає статус або 0. */
async function raw(path: string, headers: string[], body: string) {
  let reply = "";
  const done = new Signal<void>();
  const socket = await Bun.connect({
    hostname: "127.0.0.1",
    port: PORT,
    socket: { data: (_, d) => { reply += d.toString(); done.resolve(); }, close: () => done.resolve() },
  });
  socket.write([`POST ${path} HTTP/1.1`, "host: x", ...headers, "", body].join("\r\n"));
  await done.within(5000);
  socket.end();
  return Number(/^HTTP\/1.1 (\d+)/.exec(reply)?.[1] ?? 0);
}

test("печатка ключа — та сама, що в застосунку", async () => {
  // Порівняння за сталий час є лише у workerd; тут — для виклику функції напряму.
  Object.assign(crypto.subtle, { timingSafeEqual: (a: Uint8Array, b: Uint8Array) => Buffer.from(a).equals(Buffer.from(b)) });
  const client = new Uint8Array(32).fill(7);
  // Рядок SEAL з crates/mcp/src/uploads.rs.
  const key = "01".repeat(16) + "eec244620e887576f5379844a6ffdff4";
  expect(await sealed(key, client)).toBe(true);
  expect(await sealed(key.replace(/.$/, "x"), client)).toBe(false);
  expect(await sealed(key, new Uint8Array(32))).toBe(false);
});

test("вигадані ключі не доходять до застосунку й не займають меж справжніх", async () => {
  const app = new App();
  app.onFrame = accept(app);
  await app.connect();
  const codes = await Promise.all(Array.from({ length: 40 }, () => app.upload("PK", hex(32)).then((r) => r.status)));
  expect(new Set(codes)).toEqual(new Set([403, 429]));
  expect(codes.filter((c) => c === 403).length).toBe(30);
  expect(app.frames).toEqual([]);
  // Ключ, виданий за старим токеном, — теж вигаданий.
  expect((await app.upload("PK", app.key(hex(32)))).status).toBe(429);
  expect((await app.upload("PK")).status).toBe(200);
});

test("некоректний Content-Length — відмова", async () => {
  const app = new App();
  app.onFrame = accept(app);
  await app.connect();
  for (const length of ["-1", "1.5", "1e3", "0x10"]) {
    const headers = [`content-length: ${length}`];
    expect(await raw(`/u/${app.id}/${app.key()}`, headers, "PK")).toBe(400);
    expect(await raw(`/mcp/${app.id}`, [...headers, `authorization: Bearer ${app.token}`], "{}")).toBe(400);
    expect(declaredLength(new Request("http://x", { headers: { "content-length": length } }))).toBeUndefined();
  }
  expect(app.frames).toEqual([]);
});

test("сповіщення теж мають межу, але скасування проходить і за зайнятих місць", async () => {
  const app = new App();
  await app.connect();
  const stop = new AbortController();
  const notify = () =>
    fetch(`${BASE}/mcp/${app.id}`, {
      method: "POST",
      signal: stop.signal,
      headers: { authorization: `Bearer ${app.token}` },
      body: JSON.stringify({ jsonrpc: "2.0", method: "notifications/cancelled", params: { requestId: 1 } }),
    }).then((r) => r.status, () => 0);
  // Застосунок підтверджує отримання, але не відповідає: усі місця зайняті.
  app.onFrame = (f) => f.t === "req" && app.send({ t: "ack", id: f.id });
  const calls = Array.from({ length: 8 }, () => app.rpc("tools/call", {}, { signal: stop.signal }).catch(() => null));
  await until(() => app.frames.length === 8);
  const notes = Array.from({ length: 8 }, notify);
  await until(() => app.frames.length === 16);
  expect(await notify()).toBe(429);
  stop.abort();
  await Promise.all([...calls, ...notes]);
});

test("обрив під час передачі файлу — помилка, а не очікування", async () => {
  const app = new App();
  app.acking = false;
  app.onFrame = accept(app);
  await app.connect();
  const upload = app.upload(new Uint8Array(4 * MB));
  await until(() => app.received >= MB);
  app.ws!.close();
  expect((await upload).status).toBe(503);
});

test("перебір токена впирається в ліміт", async () => {
  const app = await new App().connect();
  const codes = await Promise.all(Array.from({ length: 40 }, () => app.rpc("ping", {}, { token: hex(32) }).then((r) => r.status)));
  expect(codes.filter((c) => c === 401).length).toBe(30);
  expect(codes.filter((c) => c === 429).length).toBe(10);
});
