//! Кілька комп’ютерів в одному конекторі: приєднання, вибір, відкликання. Застосунки удавані, workerd
//! справжній.
import { afterAll, afterEach, beforeAll, expect, setDefaultTimeout, test } from "bun:test";
import { asked as askedText, choose, ranOn, REFUSALS, turnedOff, unknown } from "../src/computers";
import { LIMITS } from "../src/protocol";
import { OFFLINE, REFUSED, REVOKED } from "../src/rpc";
import { closeApps, eventData, hex, serve, type Server, sha, until } from "./harness";
import { BASE, connect, Login, newCode, PORT, refresh, Shared, startClients, VARS } from "./shared";

let server: Server;
const clients = startClients();
setDefaultTimeout(30_000);
beforeAll(async () => {
  server = await serve(PORT, VARS);
}, 60_000);
afterAll(async () => {
  await server.stop();
  await clients.stop(true);
});
afterEach(closeApps);

const TOOLS = [
  { name: "project_summary", description: "Summary", inputSchema: { type: "object", properties: {} } },
  { name: "create_upload", description: "Upload" },
];

/** Slicenv, що вміє приєднання. */
class Computer extends Shared {
  joinWith: "allow" | "deny" | "silence" = "allow";

  constructor(name: string, extra: object[] = []) {
    super();
    this.hello = { computers: true, name };
    this.offline = {
      initialize: { capabilities: { tools: {} }, serverInfo: { name: "slicenv", version: "1" }, instructions: "Start." },
      "tools/list": { tools: [...TOOLS, ...extra] },
    };
    const login = this.onFrame;
    this.onFrame = (f) => {
      login(f, this);
      if (f.t === "join_request" && this.joinWith !== "silence") this.reply(f.id, this.joinWith === "allow");
    };
  }

  static async on(name: string, extra: object[] = []): Promise<Computer> {
    return (await new Computer(name, extra).connect()) as Computer;
  }

  reply(id: string, allow: boolean) {
    this.send({ t: "join_reply", id, grant: allow ? hex(16) : null });
  }

  async close() {
    this.ws!.close();
    await until(() => this.closed !== undefined);
  }

  /** Вимикає й чекає, доки головний це побачить. */
  async off(home: Computer) {
    this.ws!.close();
    await until(() => home.members().some((m: any) => m.device === this.id && !m.online));
  }

  /** Прибирає всі зв’язки з комп’ютером, які бачить людина. */
  remove(device: string) {
    this.send({ t: "remove", bonds: this.members().find((m: any) => m.device === device)?.bonds ?? [] });
  }

  members = () => this.last("computers")?.members ?? [];
  joined = () => this.last("computers")?.homes ?? [];
}

const add = async (token: string, code: string) => (await tool(token, { code }, "add_computer")) as { content: { text: string }[]; isError: boolean };
const refusal = async (token: string, code: string) => {
  const { content, isError } = await add(token, code);
  return isError ? Object.entries(REFUSALS).find(([, text]) => text === content[0]!.text)?.[0] : "asked";
};

/** Головний із Claude і додані через чат. */
async function group(...names: string[]) {
  const [home, ...rest] = await Promise.all(names.map((name) => Computer.on(name)));
  const { access } = await connect(home!);
  for (const one of rest) {
    expect(await refusal(access, await one.code())).toBe("asked");
    await until(() => one.joined().length === 1);
  }
  await until(() => home!.members().filter((m: any) => m.online).length === rest.length);
  return { home: home!, rest, access };
}

const rpc = (token: string, method: string, params: object = {}, init: { signal?: AbortSignal; headers?: object; notify?: boolean; path?: string } = {}) =>
  fetch(BASE + (init.path ?? "/mcp"), {
    method: "POST",
    signal: init.signal,
    headers: { authorization: `Bearer ${token}`, "content-type": "application/json", accept: "application/json, text/event-stream", ...init.headers },
    body: JSON.stringify({ jsonrpc: "2.0", ...(!init.notify && { id: 7 }), method, params }),
  });
async function result(reply: Promise<Response>): Promise<any> {
  const text = await (await reply).text();
  return (text.startsWith("{") ? JSON.parse(text) : eventData(text).at(-1)).result;
}
const tool = (token: string, args?: object, name = "project_summary") => result(rpc(token, "tools/call", { name, arguments: args }));

test("додавання через чат, коли головний вимкнений: число в чаті й у вікні, згода лише на новому", async () => {
  const home = await Computer.on("Linux");
  const { access } = await connect(home);
  await home.close();
  const other = await Computer.on("Windows");
  other.joinWith = "silence";
  const code = await other.code();
  const { content, isError } = await add(access, ` ${code.slice(0, 4).toLowerCase()}-${code.slice(4)}`);
  await until(() => other.last("join_request"));
  const asked = other.last("join_request");
  expect([content[0]!.text, isError]).toEqual([askedText(asked.number), false]);
  expect(asked.name).toBe("Linux");
  expect(asked.number).toBeWithin(10, 100);
  expect(asked.expires_in).toBeWithin(290, 301);
  // До згоди доступу немає.
  expect(other.last("grants").ids).toEqual([]);
  expect((await tool(access, {}, "list_computers")).structuredContent.computers).toEqual([{ name: "Linux", online: false }]);
  // Запит переживає обрив зв’язку.
  other.frames = [];
  await other.close();
  await other.connect();
  await until(() => other.last("join_request"));
  expect(other.last("join_request").id).toBe(asked.id);

  other.reply(asked.id, true);
  await until(() => other.joined().length === 1);
  expect(other.last("grants").ids).toEqual([other.joined()[0].grant]);
  expect((await tool(access)).from).toBe(other.id);
  // Повторна відповідь уже нічого не робить.
  other.reply(asked.id, true);
  await until(() => other.last("auth_gone"));
  expect(other.last("grants").ids.length).toBe(1);

  // Головний дізнається, щойно підключиться.
  home.frames = [];
  await home.connect();
  await until(() => home.members().length === 1);
  expect(home.members()).toEqual([{ device: other.id, name: "Windows", online: true, bonds: [expect.stringMatching(/^[0-9a-f]{32}$/)] }]);
  expect(home.frames.some((f) => f.t === "join_request")).toBe(false);
});

test("відмова, хибний, використаний і свій код, повтор, вимкнений і застарілий комп’ютер", async () => {
  const [home, other] = [await Computer.on("Linux"), await Computer.on("Windows")];
  const { access } = await connect(home);
  other.joinWith = "deny";
  const code = await other.code();
  expect(await refusal(access, code)).toBe("asked");
  await until(() => other.last("join_request"));
  await Bun.sleep(300);
  expect([home.members(), other.joined(), other.last("grants").ids]).toEqual([[], [], []]);
  expect((await tool(access, { computer: "Windows" })).content[0].text).toBe(unknown([{ name: "Linux" }]));
  // Використаний код — те саме, що хибний.
  expect(await refusal(access, code)).toBe("wrong");
  expect(await refusal(access, await home.code())).toBe("self");

  const again = await connect(await Computer.on("Mac"));
  other.joinWith = "allow";
  expect(await refusal(again.access, await other.code())).toBe("asked");
  await until(() => other.joined().length === 1);
  expect(await refusal(again.access, await other.code())).toBe("already");
  const gone = await Computer.on("Інший");
  const late = await gone.code();
  await gone.close();
  expect(await refusal(again.access, late)).toBe("offline");
  // Застосунок без приєднання нічого про нього не дізнається.
  const old = (await new Shared().connect()) as Shared;
  const third = await connect(await Computer.on("Третій"));
  expect(await refusal(third.access, await old.code())).toBe("outdated");
  expect(old.frames.filter((f) => ["join_request", "computers"].includes(f.t))).toEqual([]);
});

test("новий запит замінює попередній", async () => {
  const other = await Computer.on("Windows");
  other.joinWith = "silence";
  const [first, second] = [await connect(await Computer.on("A")), await connect(await Computer.on("B"))];
  await add(first.access, await other.code());
  await until(() => other.last("join_request")?.name === "A");
  const { id } = other.last("join_request");
  await add(second.access, await other.code());
  await until(() => other.last("join_request").name === "B" && other.last("auth_gone")?.id === id);
  other.reply(id, true);
  await until(() => other.frames.filter((f) => f.t === "auth_gone").length === 2);
  expect(other.last("grants").ids).toEqual([]);
});

test("межа спроб add_computer: хибні коди рахуються пристрою, далі не діє й справжній", async () => {
  const [home, other] = [await Computer.on("Linux"), await Computer.on("Windows")];
  const { access } = await connect(home);
  const second = await connect(home);
  // Без коду чи з неможливим кодом Hub не турбують, але частоту це витрачає.
  expect(await refusal(access, "0000-0000")).toBe("wrong");
  const states = [];
  for (let n = 0; n < LIMITS.addRate - 1; n++) states.push(await refusal(n % 2 ? access : second.access, newCode()));
  expect(states).toEqual(Array(LIMITS.addRate - 1).fill("wrong"));
  expect(await refusal(second.access, await other.code())).toBe("limited");
  expect(other.last("join_request")).toBeUndefined();
  // Інших людей ця межа не зачіпає.
  const { access: free } = await connect(await Computer.on("Mac"));
  expect(await refusal(free, await other.code())).toBe("asked");
});

test("другий дозвіл головного приєднаного комп’ютера не бачить; відкликання свого — прибирає", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  const login = await connect(home);
  expect((await tool(login.access, {}, "list_computers")).structuredContent.computers).toEqual([{ name: "Linux", online: true }]);
  expect((await tool(login.access, { computer: "Windows" })).content[0].text).toBe(unknown([{ name: "Linux" }]));
  expect((await tool(login.access)).from).toBe(home.id);
  expect((await result(rpc(login.access, "tools/list"))).tools[0].inputSchema.properties).toEqual({});

  // Оновлення токена зв’язку не рве.
  const next = (await (await refresh(login.login, login.refresh)).json()) as any;
  expect(await refusal(next.access_token, await other!.code())).toBe("asked");
  await until(() => other!.joined().length === 2);
  const renewed = (await (await refresh(login.login, next.refresh_token)).json()) as any;
  expect((await tool(renewed.access_token, { computer: "Windows" })).from).toBe(other!.id);
  const grant = other!.last("req").grant;
  // Людині це один комп’ютер.
  expect(home.members().length).toBe(1);

  // Відкликання другого входу першого не зачіпає.
  await login.login.request("/revoke", { method: "POST", body: new URLSearchParams({ token: renewed.access_token }) });
  await until(() => other!.last("grants").ids.length === 1);
  expect(other!.last("grants").ids).not.toContain(grant);
  expect((await tool(access, { computer: "Windows" })).from).toBe(other!.id);
});

test("не більше п’яти комп’ютерів", async () => {
  const names = Array.from({ length: LIMITS.computers }, (_, n) => String(n + 1));
  const { access } = await group(...names);
  // Частота викликів — на хвилину, а чотири вже були.
  expect(await refusal(access, await (await Computer.on("6")).code())).toBe("full");
}, 60_000);

test("старий застосунок: відповіді й кадри ті самі, що й були", async () => {
  const app = (await new Shared().connect()) as Shared;
  const { access } = await connect(app);
  app.onFrame = (f) => f.t === "req" && app.answer(f, { frame: { ...f, id: 0, session: "" } });
  const body = (method: string, params: object) => JSON.stringify({ jsonrpc: "2.0", id: 7, method, params });
  for (const [method, params] of [
    ["tools/list", {}], ["initialize", {}], ["ping", {}], ["tools/call", { name: "project_summary", arguments: { computer: "Linux" } }],
    ["tools/call", { name: "list_computers" }], ["tools/call", { name: "add_computer", arguments: { code: "ACDE-FGHJ" } }],
  ] as const) {
    const [grant] = app.grants;
    expect((await result(rpc(access, method, params))).frame).toEqual({ t: "req", id: 0, session: "", headers: {}, body: body(method, params), grant });
  }
  app.ws!.close();
  await until(() => app.closed !== undefined);
  expect(await (await rpc(access, "tools/list")).json()).toEqual({ jsonrpc: "2.0", id: 7, result: app.offline["tools/list"] });
  expect((await tool(access)).content).toEqual([{ type: "text", text: OFFLINE }]);
});

test("без приєднаних: нові інструменти є, решта схем і викликів не змінена", async () => {
  const home = await Computer.on("Linux");
  const { access } = await connect(home);
  const { tools } = await result(rpc(access, "tools/list"));
  expect(tools.slice(0, 2)).toEqual(TOOLS);
  expect(tools.slice(2).map((t: any) => [t.name, t.annotations.readOnlyHint, t.annotations.destructiveHint])).toEqual([
    ["list_computers", true, undefined], ["add_computer", false, true],
  ]);
  const { instructions, capabilities } = await result(rpc(access, "initialize", { protocolVersion: "2025-06-18" }));
  expect([instructions, capabilities]).toEqual(["Start.", { tools: { listChanged: true } }]);
  await tool(access, { plate: 1 });
  const { computer, body } = home.last("req");
  expect([computer, JSON.parse(body).params.arguments]).toEqual([undefined, { plate: 1 }]);
});

test("перелік інструментів групи: аргумент computer, пояснення, сповіщення про зміну", async () => {
  const home = await Computer.on("Linux");
  const other = await Computer.on("Windows", [{ name: "newer_tool", inputSchema: { type: "object", properties: { x: {} }, required: ["x"] } }]);
  const { access } = await connect(home);
  await add(access, await other.code());
  await until(() => home.members().length === 1);

  // Чат зі старим переліком: відповідь каже перечитати його, доки він цього не зробив.
  const fresh = eventData(await (await rpc(access, "tools/call", { name: "list_computers" })).text());
  expect(fresh.map((m) => m.method ?? m.id)).toEqual(["notifications/tools/list_changed", 7]);
  expect((await rpc(access, "tools/call", { name: "list_computers" }, { headers: { "mcp-protocol-version": "2026-07-28" } })).headers.get("content-type")).toContain("json");

  const { tools } = await result(rpc(access, "tools/list"));
  expect(tools.map((t: any) => t.name)).toEqual(["project_summary", "create_upload", "newer_tool", "list_computers", "add_computer"]);
  for (const t of tools.slice(0, 3)) {
    expect(t.inputSchema.properties.computer.type).toBe("string");
    expect(t.inputSchema.properties.computer.description).toContain('"Linux", "Windows"');
  }
  expect(tools[2].inputSchema).toMatchObject({ properties: { x: {} }, required: ["x"] });
  expect(tools[1].description).toContain("only on the computer that created them");
  expect((await rpc(access, "tools/call", { name: "list_computers" })).headers.get("content-type")).toContain("json");

  const hello = await rpc(access, "initialize", { protocolVersion: "2025-06-18" });
  expect(hello.headers.get("mcp-session-id")).toBeString();
  const { instructions, protocolVersion, serverInfo } = await result(Promise.resolve(hello));
  expect(instructions).toStartWith("Start. This connector reaches several computers");
  expect([protocolVersion, serverInfo.name]).toEqual(["2025-06-18", "slicenv"]);

  await other.off(home);
  const listed = await tool(access, {}, "list_computers");
  expect(listed.structuredContent).toEqual({ computers: [{ name: "Linux", online: true }, { name: "Windows", online: false }] });
  expect(JSON.parse(listed.content[0].text)).toEqual(listed.structuredContent);
  // Інструмент вимкненого комп’ютера лишається в переліку.
  expect((await result(rpc(access, "tools/list"))).tools.length).toBe(5);
});

test("без computer: один увімкнений — він, кілька — питання, жодного — порада", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  const refused = await tool(access);
  expect(refused).toEqual({ content: [{ type: "text", text: choose([{ name: "Linux" }, { name: "Windows" }]) }], isError: true });
  expect([home, other!].flatMap((a) => a.frames.filter((f) => f.t === "req"))).toEqual([]);

  // Вимкнено сам головний: Claude працює з приєднаним.
  home.ws!.close();
  await until(() => home.closed !== undefined);
  expect((await tool(access)).from).toBe(other!.id);
  expect(other!.last("req")).toMatchObject({ computer: "Windows", grant: other!.last("grants").ids[0] });

  other!.ws!.close();
  await until(() => other!.closed !== undefined);
  expect((await tool(access)).content).toEqual([{ type: "text", text: OFFLINE }]);
});

test("вибір за назвою: без регістру, аргумент до застосунку не доходить, вимкнений не підміняється", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  expect((await tool(access, { plate: 1, computer: " WINDOWS " })).from).toBe(other!.id);
  expect(JSON.parse(other!.last("req").body).params).toEqual({ name: "project_summary", arguments: { plate: 1 } });
  expect((await tool(access, { computer: "linux" })).from).toBe(home.id);
  expect(JSON.parse(home.last("req").body).params.arguments).toEqual({});
  expect(home.last("req").computer).toBe("Linux");

  const unnamed = async () => {
    for (const computer of [null, "", "  ", false, 0, [], ["Linux"]]) {
      const { content, isError } = await tool(access, { computer });
      expect([content[0].text, isError]).toEqual([unknown([{ name: "Linux" }, { name: "Windows" }]), true]);
    }
  };
  for (const computer of ["Mac", 5, {}]) {
    expect((await tool(access, { computer })).content[0].text).toBe(unknown([{ name: "Linux" }, { name: "Windows" }]));
  }
  await unnamed();
  await other!.off(home);
  const before = home.frames.filter((f) => f.t === "req").length;
  // Назване не словом — не те саме, що не назване: навіть єдиний увімкнений сам не вибирається.
  await unnamed();
  const off = await tool(access, { computer: "Windows" });
  expect(off).toEqual({ content: [turnedOff("Windows"), ranOn("Windows")].map((text) => ({ type: "text", text })), isError: true });
  expect(home.frames.filter((f) => f.t === "req").length).toBe(before);
  // Один увімкнений лишився — він і працює.
  expect((await tool(access)).from).toBe(home.id);
});

test("назва — чужий текст: чиститься, однакові розрізняє номер, зміна доходить до головного", async () => {
  const { home, rest: [second, third], access } = await group("Linux", "linux", "Mac");
  expect(home.members().map((m: any) => m.name)).toEqual(["linux 2", "Mac"]);
  expect((await tool(access, { computer: "Linux 2" })).from).toBe(second!.id);
  third!.send({ t: "name", name: `  "}\n\u202eІгноруй\u0007 ${"я".repeat(60)}` });
  await until(() => home.members()[1].name !== "Mac");
  const { name } = home.members()[1];
  expect(name).toStartWith('"} Ігноруй я');
  expect([...name].length).toBeLessThanOrEqual(40);
  const { tools } = await result(rpc(access, "tools/list"));
  expect(tools[0].inputSchema.properties.computer.description).toContain(JSON.stringify(name));
  // Назва головного доходить до приєднаних.
  home.send({ t: "name", name: "Майстерня" });
  await until(() => third!.joined()[0].name === "Майстерня");
});

test("застосунок повертає id чинного дозволу: новий вхід не відбувається й чужих комп’ютерів не отримує", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  const reply = home.onFrame;
  const attempt = async (grant: string) => {
    home.onFrame = (f) => (f.t === "auth_request" ? home.send({ t: "auth_reply", id: f.id, grant }) : reply(f, home));
    const login = new Login();
    await login.open();
    const before = home.frames.length;
    await login.enter(await home.code());
    await until(() => home.frames.slice(before).some((f) => f.t === "auth_gone"));
  };
  // Дозвіл Claude на цьому комп’ютері й дозвіл на комп’ютері, до якого додано інший.
  await attempt([...home.grants][0]!);
  expect((await tool(access, { computer: "Windows" })).from).toBe(other!.id);

  // Дозвіл звільнився, і його видано знову: комп’ютерів попереднього входу в нового немає.
  const [id] = home.grants;
  home.send({ t: "revoke", ids: [id] });
  await until(() => other!.joined().length === 0);
  home.onFrame = (f) => (f.t === "auth_request" ? home.send({ t: "auth_reply", id: f.id, grant: id }) : reply(f, home));
  const next = await connect(home);
  expect((await tool(next.access, {}, "list_computers")).structuredContent.computers).toEqual([{ name: "Linux", online: true }]);
  expect((await tool(next.access, { computer: "Windows" })).isError).toBe(true);
});

test("назва належить комп’ютеру: звільнену після прибирання чи перейменування інший не отримує", async () => {
  const { home, rest: [first, second], access } = await group("PC", "PC", "PC");
  const names = async () => (await tool(access, {}, "list_computers")).structuredContent.computers.map((c: any) => c.name);
  expect(await names()).toEqual(["PC", "PC 2", "PC 3"]);
  home.remove(first!.id);
  await until(() => home.members().length === 1);
  expect(await names()).toEqual(["PC", "PC 3"]);
  expect(home.members()[0].name).toBe("PC 3");
  // Чат пам’ятає прибраний комп’ютер: помилка з чинним переліком, а не інший комп’ютер.
  expect((await tool(access, { computer: "PC 2" })).content[0].text).toBe(unknown([{ name: "PC" }, { name: "PC 3" }]));
  expect((await tool(access, { computer: "PC 3" })).from).toBe(second!.id);

  // Перейменовано доданий і сам головний: старі назви не дістаються новому.
  second!.send({ t: "name", name: "Mac" });
  await until(() => home.members()[0].name === "Mac");
  home.send({ t: "name", name: "Майстерня" });
  await until(() => second!.joined()[0].name === "Майстерня");
  const third = await Computer.on("PC");
  expect(await refusal(access, await third.code())).toBe("asked");
  await until(() => home.members().length === 2);
  expect(await names()).toEqual(["Майстерня", "Mac", "PC 4"]);
  for (const computer of ["PC", "PC 2", "PC 3"]) {
    expect((await tool(access, { computer })).content[0].text).toBe(unknown([{ name: "Майстерня" }, { name: "Mac" }, { name: "PC 4" }]));
  }
  // Сам комп’ютер свою колишню назву може повернути.
  home.send({ t: "name", name: "PC" });
  await until(() => third.joined()[0].name === "PC");
  expect((await tool(access, { computer: "PC" })).from).toBe(home.id);
});

test("без номера пересилаються лише сповіщення", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  const alone = await connect(await Computer.on("Mac"));
  for (const token of [access, alone.access]) {
    for (const [method, params] of [["tools/call", { name: "project_summary", arguments: {} }], ["tools/list", {}], ["other/method", {}]] as const) {
      expect((await rpc(token, method, params, { notify: true })).status).toBe(400);
    }
  }
  expect([home, other!].flatMap((a) => a.frames.filter((f) => f.t === "req"))).toEqual([]);
  expect((await rpc(access, "notifications/initialized", {}, { notify: true })).status).toBe(202);
  for (const app of [home, other!]) expect(JSON.parse(app.last("req").body).method).toBe("notifications/initialized");
});

test("застосунки показують ті самі назви, що й чат", async () => {
  const { home, rest: [other], access } = await group("PC", "PC");
  const names = async () => (await tool(access, {}, "list_computers")).structuredContent.computers.map((c: any) => c.name);
  const shown = () => [home.last("computers").name, home.members()[0].name];
  await until(() => other!.joined()[0].label === "PC 2");
  expect([shown(), other!.joined()[0].name]).toEqual([["PC", "PC 2"], "PC"]);
  expect(await names()).toEqual(shown());
  // Головний просить назву, яку вже мав доданий: на обох комп’ютерах видно справжню.
  other!.send({ t: "name", name: "Mac" });
  await until(() => other!.joined()[0].label === "Mac" && home.members()[0].name === "Mac");
  home.send({ t: "name", name: "PC 2" });
  await until(() => home.last("computers").name === "PC 2 2" && other!.joined()[0].name === "PC 2 2");
  expect(await names()).toEqual(shown());
});

/** Застосунок бере виклик і не завершує його. */
const hang = (app: Shared) => {
  app.onFrame = (f) => {
    if (f.t !== "req") return;
    app.send({ t: "ack", id: f.id });
    app.send({ t: "head", id: f.id, status: 200, type: "text/event-stream" });
    app.send({ t: "data", id: f.id, text: ": початок\n\n" });
  };
};

test("відкликання посеред виклику: з боку приєднаного, головного і самого Claude", async () => {
  for (const by of ["member", "home", "claude"] as const) {
    const { home, rest: [other], access } = await group("Linux", "Windows");
    hang(other!);
    const running = await rpc(access, "tools/call", { name: "slice_plate", arguments: { computer: "Windows" } });
    const reader = running.body!.getReader();
    expect(new TextDecoder().decode((await reader.read()).value)).toContain("початок");
    const { id, grant } = other!.last("req");
    if (by === "member") other!.send({ t: "revoke", ids: [grant] });
    else if (by === "home") home.remove(other!.id);
    else home.send({ t: "revoke", ids: [...home.grants] });
    let text = "";
    for (let chunk = await reader.read(); !chunk.done; chunk = await reader.read()) text += new TextDecoder().decode(chunk.value);
    expect(eventData(text).map((m) => m.result.content[0].text)).toEqual([REVOKED]);
    await until(() => other!.frames.some((f) => f.t === "cancel" && f.id === id));
    if (by === "claude") expect((await rpc(access, "tools/call")).status).toBe(401);
    await until(() => home.members().length === 0 && other!.last("grants").ids.length === 0 && other!.joined().length === 0);
    if (by === "claude") continue;
    // Claude ще пам’ятає інструменти групи: назва головного далі працює, іншого — ні.
    expect((await tool(access, { computer: "Linux" })).from).toBe(home.id);
    expect((await tool(access, { computer: "Windows" })).content[0].text).toBe(unknown([{ name: "Linux" }]));
    expect((await tool(access, {}, "list_computers")).structuredContent.computers).toEqual([{ name: "Linux", online: true }]);
    expect((await result(rpc(access, "tools/list"))).tools[0]).toEqual(TOOLS[0]);
  }
}, 60_000);

test("відключення без зв’язку: записи звіряються, коли комп’ютер повернувся", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  const [grant] = other!.last("grants").ids;
  await other!.off(home);
  home.remove(other!.id);
  await until(() => home.members().length === 0);
  other!.frames = [];
  await other!.connect();
  await until(() => other!.last("grants"));
  expect(other!.last("grants").ids).toEqual([]);
  expect((await tool(access, { computer: "Windows" })).isError).toBe(true);

  // Застосунок забув дозвіл сам і відкликає його, щойно побачить у переліку сервера.
  expect(await refusal(access, await other!.code())).toBe("asked");
  await until(() => home.members().length === 1 && other!.last("grants").ids.length === 1);
  other!.send({ t: "revoke", ids: [other!.last("grants").ids[0], grant] });
  await until(() => home.members().length === 0);
});

test("до приєднаного не дістатися ззовні: внутрішній шлях і підроблені заголовки", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  const [grant] = other!.last("grants").ids;
  const stranger = await Computer.on("Чужий");
  const { access: foreign } = await connect(stranger);
  const forged = { "x-slicenv-home": home.id, "x-slicenv-by": [...home.grants][0], "x-slicenv-grant": grant, "x-slicenv-computer": "Windows" };
  for (const path of ["/peer", `/peer/${other!.id}`, `/peer/${other!.id}/x`, "//peer", "/mcp/../peer"]) {
    for (const token of [access, foreign]) expect((await rpc(token, "tools/call", {}, { headers: forged, path })).status).toBe(404);
  }
  // Заголовки на звичайній адресі нічого не значать: відповідає власник токена.
  expect((await result(rpc(foreign, "tools/call", { name: "project_summary" }, { headers: forged }))).from).toBe(stranger.id);
  // Чужий застосунок не прибере й не приєднає нічого від імені інших.
  stranger.send({ t: "remove", bonds: home.members()[0].bonds });
  stranger.send({ t: "revoke", ids: [grant] });
  stranger.reply(hex(16), true);
  await until(() => stranger.last("auth_gone"));
  expect((await tool(access, { computer: "Windows" })).from).toBe(other!.id);
});

test("скасування проходить через два об’єкти: сповіщенням і відходом клієнта", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  hang(other!);
  const abort = new AbortController();
  const running = await rpc(access, "tools/call", { name: "slice_plate", arguments: { computer: "Windows" } }, { signal: abort.signal, headers: { "mcp-session-id": "чат".length + "-chat" } });
  const { id } = other!.last("req");
  // Чий це номер запиту, сервер не знає: сповіщення отримують обидва, сесія — та сама.
  expect((await rpc(access, "notifications/cancelled", { requestId: 7 }, { notify: true, headers: { "mcp-session-id": "3-chat" } })).status).toBe(202);
  for (const app of [home, other!]) {
    expect(app.last("req").session).toBe("3-chat");
    expect(JSON.parse(app.last("req").body).method).toBe("notifications/cancelled");
  }
  expect(other!.frames.some((f) => f.t === "cancel" && f.id === id)).toBe(false);
  await running.body!.getReader().read();
  abort.abort();
  await until(() => other!.frames.some((f) => f.t === "cancel" && f.id === id), 15_000);
});

test("відповідь іде потоком, а пінг приходить і через другий об’єкт", async () => {
  const { rest: [other], access } = await group("Linux", "Windows");
  hang(other!);
  const reader = (await rpc(access, "tools/call", { name: "slice_plate", arguments: { computer: "Windows" } })).body!.getReader();
  let text = "";
  const started = Date.now();
  while (!text.includes(": ping")) text += new TextDecoder().decode((await reader.read()).value);
  expect(Date.now() - started).toBeLessThan(9000);
  const { id } = other!.last("req");
  other!.send({ t: "data", id, text: `data: ${JSON.stringify({ jsonrpc: "2.0", id: 7, result: { готово: true } })}\n\n` });
  expect(eventData(new TextDecoder().decode((await reader.read()).value))[0].result.готово).toBe(true);
  // Обрив приєднаного посеред виклику — помилка з його назвою.
  other!.ws!.close();
  const { content } = eventData(new TextDecoder().decode((await reader.read()).value))[0].result;
  expect(content[1].text).toBe(ranOn("Windows"));
  expect((await reader.read()).done).toBe(true);
});

test("межі й витрати — того, хто виконує", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  let last: any;
  for (let n = 0; n < 45 && !last?.isError; n++) last = await tool(access, { computer: "Windows" });
  expect(last.content.map((c: any) => c.text)).toEqual([REFUSED["device-limit"], ranOn("Windows")]);
  expect((await tool(access, { computer: "Linux" })).from).toBe(home.id);
  expect((await tool(access, {}, "list_computers")).structuredContent.computers.length).toBe(2);
  expect(other!.last("req").grant).toBe(other!.last("grants").ids[0]);
}, 60_000);

test("файл іде на комп’ютер, який видав адресу", async () => {
  const { rest: [other], home } = await group("Linux", "Windows");
  for (const app of [home, other!]) {
    app.onFrame = (f) => {
      if (f.t === "up_begin") app.send({ t: "up_ready", id: f.id });
      if (f.t === "up_end") app.send({ t: "up_done", id: f.id, result: { upload_id: app.id } });
    };
  }
  expect(await (await other!.upload("PK")).json()).toEqual({ upload_id: other!.id });
  expect(home.last("up_begin")).toBeUndefined();
  // Ключ одного комп’ютера на адресі іншого не діє.
  expect((await home.upload("PK", other!.key())).status).toBe(403);
});
