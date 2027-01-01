//! Що може статися під час `await`: відключення, нове підключення, повторна відповідь. Годинник звичайний,
//! об’єкти в пам’яті — порядок подій задає тест.
import { expect, test } from "bun:test";
import { Computers, REFUSALS, unsure } from "../src/computers";
import { REVOKED } from "../src/rpc";
import { cloud, type Node, open } from "./cloud";
import { hex, sha } from "./harness";

const URL_MCP = "https://relay.example/mcp";
const TOOLS = { "tools/list": { tools: [{ name: "project_summary" }] } };
const hash = (text: string) => new Uint8Array(Buffer.from(sha(text), "hex"));

/** Дозвіл Claude просто в сховищі; `session` — як після обміну коду. */
function grant(node: Node, extra: object = { session: hex(16) }) {
  const [id, token] = [hex(16), `slicenv_at_${hex(16)}_${hex(32)}`];
  const made = {
    id, client: "", resource: URL_MCP, refreshed: Date.now(), refresh: hash("refresh"),
    access: [{ hash: hash(token), until: Date.now() + 60_000 }], ...extra,
  };
  node.kv.put("grants", [...(node.kv.get("grants") ?? []), made]);
  return { id, token, by: (made as { session?: string }).session! };
}

const message = (args: object = {}, name = "project_summary") => JSON.stringify({ jsonrpc: "2.0", id: 7, method: "tools/call", params: { name, arguments: args } });
const call = (node: Node, token: string, body: BodyInit = message(), signal?: AbortSignal): Promise<Response> =>
  node.device.fetch(new Request(URL_MCP, { method: "POST", signal, headers: { authorization: `Bearer ${token}` }, body, duplex: "half" } as RequestInit));
const text = async (reply: Response) => ((await reply.json()) as any).result.content[0].text;
const requests = (node: Node) => node.frames.filter((f) => f.t === "req");

/** Головний і доданий комп’ютер, обидва на зв’язку. `spend` — що стається, коли об’єкт рахує витрати. */
async function pair() {
  const on = { spend: () => {} };
  const get = cloud({ spend: async () => (on.spend(), true) });
  const [homeId, otherId, link, bond] = [hex(16), hex(16), hex(16), hex(16)];
  const [home, other] = [get(homeId), get(otherId)];
  const claude = grant(home);
  new Computers(home.kv).add({ device: otherId, by: claude.by, grant: link, bond, name: "Windows" });
  new Computers(other.kv).settle({ home: homeId, by: claude.by, grant: link, bond, name: "Linux", label: "Windows" });
  const [send, sendOther] = [open(home), open(other)];
  for (const [node, tell, name] of [[home, send, "Linux"], [other, sendOther, "Windows"]] as const) {
    node.kv.put("oauth", true);
    await tell({ t: "hello", offline: TOOLS, computers: true, name });
  }
  return { on, get, bond, home, other, homeId, otherId, link, claude, send, sendOther };
}

test("відключення, доки йде тіло запиту: застосунок виклику не отримує", async () => {
  const { home, other, claude, send } = await pair();
  for (const computer of ["Linux", "Windows"]) {
    const { id, token } = computer === "Linux" ? claude : grant(home);
    let body!: ReadableStreamDefaultController<Uint8Array>;
    const reply = call(home, token, new ReadableStream({ start: (c) => void (body = c) }));
    await Bun.sleep(5);
    await send({ t: "revoke", ids: [id] });
    body.enqueue(new TextEncoder().encode(message({ computer })));
    body.close();
    expect((await reply).status).toBe(401);
  }
  expect([...requests(home), ...requests(other)]).toEqual([]);
});

test("відключення, доки сервер рахує витрати: ні цей, ні доданий комп’ютер виклику не отримує", async () => {
  for (const [computer, by] of [["Linux", "home"], ["Windows", "other"], ["Windows", "home"]] as const) {
    const { on, home, other, link, claude, send, sendOther } = await pair();
    on.spend = () => {
      on.spend = () => {};
      void (by === "home" ? send({ t: "revoke", ids: [claude.id] }) : sendOther({ t: "revoke", ids: [link] }));
    };
    // Витрати питають у спільного об’єкта раз на 20 запитів.
    for (const node of [home, other]) node.kv.delete("day");
    expect(await text(await call(home, claude.token, message({ computer })))).toBe(REVOKED);
    expect([...requests(home), ...requests(other)]).toEqual([]);
  }
});

test("відключення, доки головний питає стан доданого: нічого не пересилається", async () => {
  const { home, other, claude } = await pair();
  home.sockets.length = 0;
  other.stub["status"] = async (...args) => {
    delete other.stub["status"];
    const status = other.device.status(...args);
    home.device.ctx.storage.kv.put("grants", []);
    return status;
  };
  expect(await text(await call(home, claude.token))).toBe(REVOKED);
  expect(requests(other)).toEqual([]);
});

test("відключення, доки перевіряється код: людину на тому комп’ютері не питають", async () => {
  const found = { device: "" };
  const at = { redeem: () => {} };
  const get = cloud({ redeem: async () => (at.redeem(), { device: found.device }) });
  const [home, other] = [get(hex(16)), get((found.device = hex(16)))];
  const claude = grant(home);
  const [send, sendOther] = [open(home), open(other)];
  for (const [node, tell] of [[home, send], [other, sendOther]] as const) {
    node.kv.put("oauth", true);
    await tell({ t: "hello", offline: TOOLS, computers: true, name: "A" });
  }
  at.redeem = () => void send({ t: "revoke", ids: [claude.id] });
  expect(await text(await call(home, claude.token, message({ code: "ACDE-FGHJ" }, "add_computer")))).toBe(REVOKED);
  expect(other.frames.some((f) => f.t === "join_request")).toBe(false);
});

test("запит скасовано, доки сервер рахує витрати: застосунок його не отримує", async () => {
  for (const [computer, by] of [["Linux", "client"], ["Windows", "client"], ["Windows", "home"]] as const) {
    const { on, home, other, claude, send } = await pair();
    // Звістка про відключення ще в дорозі: той комп’ютер знає лише про обрив самого запиту.
    other.stub["evicted"] = () => new Promise(() => {});
    const client = new AbortController();
    on.spend = () => {
      on.spend = () => {};
      if (by === "client") client.abort();
      else void send({ t: "revoke", ids: [claude.id] });
    };
    for (const node of [home, other]) node.kv.delete("day");
    await call(home, claude.token, message({ computer }), client.signal).catch(() => {});
    await Bun.sleep(5);
    expect([...requests(home), ...requests(other)]).toEqual([]);
  }

  // Власний воркер: той самий шлях без дозволів.
  let spend = () => {};
  const own = cloud({ spend: async () => (spend(), true) })(hex(16));
  own.kv.put("client", hash("token"));
  open(own);
  const client = new AbortController();
  spend = () => client.abort();
  const request = new Request(`https://relay.example/mcp/${own.device.ctx.id.name}`, {
    method: "POST", signal: client.signal, headers: { authorization: "Bearer token" }, body: message(),
  });
  await own.device.fetch(request).catch(() => {});
  expect(requests(own)).toEqual([]);
});

test("стан доданого невідомий: вибору за людину немає, перелік каже «невідомо»", async () => {
  for (const broken of [() => Promise.reject(new Error("обрив")), () => new Promise(() => {})]) {
    const { home, other, claude } = await pair();
    other.stub["status"] = broken;
    const unknown = [{ name: "Linux", online: true }, { name: "Windows", online: null }];
    expect(await text(await call(home, claude.token))).toBe(unsure(unknown));
    const listed = (await (await call(home, claude.token, message({}, "list_computers"))).json()) as any;
    expect(listed.result.structuredContent.computers).toEqual([{ name: "Linux", online: true }, { name: "Windows", online: "unknown" }]);
    // Сам головний вимкнений: «нікого немає» — теж припущення.
    const [ws] = home.sockets.splice(0);
    expect(await text(await call(home, claude.token))).toBe(unsure([{ name: "Linux", online: false }, { name: "Windows", online: null }]));
    home.sockets.push(ws);
    expect([...requests(home), ...requests(other)]).toEqual([]);
    // Людина бачить те саме, і комп’ютер з переліку не зникає.
    await home.device.webSocketMessage(ws, JSON.stringify({ t: "name", name: "Майстерня" }));
    expect(home.frames.findLast((f) => f.t === "computers").members).toMatchObject([{ name: "Windows", online: null }]);
  }
}, 30_000);

test("обрив під час додавання: помилка, а не мовчазна згода", async () => {
  const found = { device: hex(16) };
  const get = cloud({ redeem: async () => found });
  const [home, other] = [get(hex(16)), get(found.device)];
  const claude = grant(home);
  const [send, sendOther] = [open(home), open(other)];
  for (const [node, tell] of [[home, send], [other, sendOther]] as const) {
    node.kv.put("oauth", true);
    await tell({ t: "hello", offline: TOOLS, computers: true, name: "A" });
  }
  const add = () => call(home, claude.token, message({ code: "ACDE-FGHJ" }, "add_computer"));
  other.stub["joinAsked"] = () => Promise.reject(new Error("обрив"));
  expect(await text(await add())).toBe(REFUSALS.failed);
  delete other.stub["joinAsked"];
  await add();
  home.stub["memberAdded"] = () => Promise.reject(new Error("обрив"));
  await sendOther({ t: "join_reply", id: other.frames.findLast((f) => f.t === "join_request").id, grant: hex(16) });
  expect([new Computers(home.kv).members(), new Computers(other.kv).homes()]).toEqual([[], []]);
});

test("давня команда «Прибрати» не чіпає комп’ютера, доданого знову, але підтверджується", async () => {
  const { home, other, homeId, claude, bond, send, sendOther } = await pair();
  const shown = () => home.frames.findLast((f) => f.t === "computers").members;
  await send({ t: "remove", bonds: [bond] });
  await Bun.sleep(5);
  expect([shown(), new Computers(other.kv).homes()]).toEqual([[], []]);
  other.device.joinAsked(homeId, claude.by, "Linux", null);
  await sendOther({ t: "join_reply", id: other.frames.findLast((f) => f.t === "join_request").id, grant: hex(16) });
  await Bun.sleep(5);
  const [fresh] = shown();
  expect(fresh.bonds).not.toContain(bond);
  // Підтвердження загубилося, і застосунок повторив команду.
  home.frames.length = 0;
  await send({ t: "remove", bonds: [bond] });
  expect(shown()).toEqual([fresh]);
  expect(await text(await call(home, claude.token, message({ computer: "Windows" }, "list_computers")))).toContain("Windows");
  expect(new Computers(other.kv).homes()).toHaveLength(1);
});

test("покинутий пристрій підключився саме під час прибирання: його дані лишаються", async () => {
  const get = cloud();
  const [home, member] = [get(hex(16)), get(hex(16))];
  const by = hex(16);
  new Computers(member.kv).settle({ home: home.device.ctx.id.name, by, grant: hex(16), bond: hex(16), name: "Linux", label: "Mac" });
  // Застосунок з’являється, доки пристрій прощається з головним.
  let present = false;
  home.stub["memberLeft"] = () => void (open(member), (present = true));
  const wipe = member.device.ctx.storage.deleteAll;
  const wiped: boolean[] = [];
  member.device.ctx.storage.deleteAll = () => (wiped.push(present), wipe());
  await member.device.alarm();
  expect(wiped).toEqual([false]);

  // Підключення, яке ще чекає на дозвіл сервера, — теж не покинутий пристрій.
  let admit!: (ok: boolean) => void;
  const slow = cloud({ spend: () => new Promise((done) => (admit = done)) });
  const secret = hex(32);
  const node = slow(sha(`slicenv-device:${secret}`).slice(0, 32));
  node.kv.put("name", "Linux");
  const connecting = node.device.fetch(new Request(`https://relay.example/device/${node.device.ctx.id.name}`, {
    headers: {
      authorization: `Bearer ${secret}`, upgrade: "websocket", "x-slicenv-protocol": "1", "x-slicenv-mode": "oauth",
      "x-slicenv-client-hash": hex(32),
    },
  }));
  await Bun.sleep(5);
  await node.device.alarm();
  expect([node.wiped, node.kv.get("name")]).toEqual([false, "Linux"]);
  admit(false);
  await connecting;
});

test("згода й звірка водночас: дозвіл не губиться; відключений до відповіді головного — прибирається", async () => {
  for (const revoked of [false, true]) {
    const { get, home, homeId, claude } = await pair();
    const id = hex(16);
    const node = get(id);
    const send = open(node);
    node.kv.put("oauth", true);
    const hello = { t: "hello", offline: TOOLS, computers: true, name: "Mac" };
    await send(hello);
    node.device.joinAsked(homeId, claude.by, "Linux", null);
    const link = hex(16);
    home.stub["memberAdded"] = async (member) => {
      delete home.stub["memberAdded"];
      // Поки згода в дорозі, застосунок перепідключився або людина передумала.
      if (revoked) await send({ t: "revoke", ids: [link] });
      else await send(hello);
      return home.device.memberAdded(member);
    };
    await send({ t: "join_reply", id: node.frames.findLast((f) => f.t === "join_request").id, grant: link });
    await Bun.sleep(5);
    const known = new Computers(home.kv).members().some((m) => m.grant === link);
    expect([known, new Computers(node.kv).grants().includes(link)]).toEqual([!revoked, !revoked]);
  }
});

test("дозвіл, виданий до 0.3.0: без `session` він працює, додає комп’ютери й оновлюється", async () => {
  const found = { device: hex(16) };
  const get = cloud({ redeem: async () => found });
  const [home, other] = [get(hex(16)), get(found.device)];
  const old = grant(home, {});
  const [send, sendOther] = [open(home), open(other)];
  for (const [node, tell, name] of [[home, send, "Linux"], [other, sendOther, "Windows"]] as const) {
    node.kv.put("oauth", true);
    await tell({ t: "hello", offline: TOOLS, computers: true, name });
  }
  expect((await call(home, old.token, message({ code: "ACDE-FGHJ" }, "add_computer"))).status).toBe(200);
  await sendOther({ t: "join_reply", id: other.frames.findLast((f) => f.t === "join_request").id, grant: hex(16) });
  const [member] = new Computers(home.kv).members();
  expect(member!.by).toMatch(/^[0-9a-f]{32}$/);
  expect(member!.by).not.toBe(old.id);
  expect(home.kv.get("grants")[0]).toMatchObject({ id: old.id, session: member!.by });
  const list = await (await call(home, old.token, message({}, "list_computers"))).text();
  expect(list).toContain("Windows");
});

test("головний записав згоду, а його відповідь загубилася: виклик, що тривав, обірвано, зв’язку немає на обох", async () => {
  const { home, homeId, claude, get } = await pair();
  const id = hex(16);
  const node = get(id);
  const send = open(node);
  node.kv.put("oauth", true);
  await send({ t: "hello", offline: TOOLS, computers: true, name: "Mac" });
  node.device.joinAsked(homeId, claude.by, "Linux", null);
  const link = hex(16);
  let reply!: Promise<Response>;
  home.stub["memberAdded"] = async (member) => {
    home.device.memberAdded(member);
    // Claude встиг звернутися до комп’ютера, доки той чекає на відповідь головного.
    reply = call(home, claude.token, message({ computer: "Mac" }));
    await Bun.sleep(5);
    const { id } = requests(node)[0];
    await send({ t: "ack", id });
    await send({ t: "head", id, status: 200, type: "text/event-stream" });
    return new Promise(() => {});
  };
  await send({ t: "join_reply", id: node.frames.findLast((f) => f.t === "join_request").id, grant: link });
  expect(await (await reply).text()).toContain(JSON.stringify(REVOKED));
  const [request] = requests(node);
  expect(node.frames).toContainEqual({ t: "cancel", id: request.id });
  await Bun.sleep(5);
  expect(new Computers(node.kv).grants()).toEqual([]);
  expect(new Computers(home.kv).members().some((m) => m.grant === link)).toBe(false);
});

test("вікно згоди називає головний так само, як чат, навіть коли назва найдовша", () => {
  const get = cloud();
  const { kv } = get(hex(16));
  const label = `${"a".repeat(40)} 2`;
  const computers = new Computers(kv);
  expect(computers.ask("home", "by", label).name).toBe(label);
  computers.settle({ home: "home", by: "by", grant: "grant", bond: "bond", name: label, label });
  expect(computers.homes()[0]!.name).toBe(label);
});
