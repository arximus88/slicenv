//! Кілька комп’ютерів в одному конекторі: приєднання, вибір, відкликання. Застосунки удавані, workerd
//! справжній.
import { afterAll, afterEach, beforeAll, expect, setDefaultTimeout, test } from "bun:test";
import { HUB } from "../src/access";
import { choose, ranOn, turnedOff, unknown } from "../src/computers";
import { LIMITS } from "../src/protocol";
import { OFFLINE, REFUSED, REVOKED } from "../src/rpc";
import { closeApps, eventData, hex, serve, type Server, sha, until } from "./harness";
import { BASE, connect, freshIp, newCode, PORT, Shared, startClients, VARS } from "./shared";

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
      if (f.t === "join_request" && this.joinWith !== "silence") this.send({ t: "join_reply", id: f.id, allow: this.joinWith === "allow" });
    };
  }

  static async on(name: string, extra: object[] = []): Promise<Computer> {
    return (await new Computer(name, extra).connect()) as Computer;
  }

  /** Вводить код іншого комп’ютера й чекає остаточної відповіді. */
  async enter(code: string): Promise<any> {
    const grant = hex(16);
    this.send({ t: "join", hash: sha(`slicenv-code:${code}`), grant });
    await until(() => this.frames.some((f) => f.t === "join" && f.grant === grant && f.state !== "waiting"));
    return this.frames.findLast((f) => f.t === "join" && f.grant === grant);
  }

  /** Вимикає й чекає, доки головний це побачить. */
  async off(home: Computer) {
    this.ws!.close();
    await until(() => home.last("computers")?.members.some((m: any) => m.device === this.id && !m.online));
  }

  members = () => this.last("computers")?.members ?? [];
}

/** Головний із Claude і приєднані до нього. */
async function group(...names: string[]) {
  const [home, ...rest] = await Promise.all(names.map((name) => Computer.on(name)));
  const { access } = await connect(home!);
  for (const one of rest) expect((await one.enter(await home!.code())).state).toBe("joined");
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
  return (text.startsWith("{") ? JSON.parse(text) : eventData(text)[0]).result;
}
const tool = (token: string, args?: object, name = "project_summary") => result(rpc(token, "tools/call", { name, arguments: args }));

test("приєднання: те саме число з обох боків, дозвіл і назви знають обидва", async () => {
  const home = await Computer.on("Linux");
  home.joinWith = "silence";
  const other = await Computer.on("Windows");
  const grant = hex(16);
  other.send({ t: "join", hash: sha(`slicenv-code:${await home.code()}`), grant });
  await until(() => other.last("join") && home.last("join_request"));
  const [waiting, asked] = [other.last("join"), home.last("join_request")];
  expect(waiting).toMatchObject({ grant, state: "waiting", number: asked.number });
  expect(asked).toMatchObject({ name: "Windows" });
  expect(asked.number).toBeWithin(10, 100);
  expect(asked.expires_in).toBeWithin(290, 301);
  // До згоди — жодних записів.
  expect(home.members()).toEqual([]);
  expect(other.last("grants").ids).toEqual([]);

  // Обидва перепідключилися: запит і чекання повертаються.
  for (const app of [home, other]) {
    app.frames = [];
    app.ws!.close();
    await app.connect();
  }
  await until(() => home.last("join_request") && other.last("join"));
  expect([home.last("join_request").id, other.last("join").number]).toEqual([asked.id, asked.number]);

  home.send({ t: "join_reply", id: asked.id, allow: true });
  await until(() => other.last("join").state === "joined" && home.members().length === 1);
  expect(other.last("join").name).toBe("Linux");
  expect(other.last("grants").ids).toEqual([grant]);
  await until(() => other.last("computers").homes.length === 1);
  expect(other.last("computers").homes).toEqual([{ grant, name: "Linux" }]);
  expect(home.members()).toEqual([{ device: other.id, name: "Windows", online: true }]);
  // Повторна відповідь уже нічого не робить.
  home.send({ t: "join_reply", id: asked.id, allow: true });
  await until(() => home.last("auth_gone"));
});

test("відмова, хибний код, свій код, повторне приєднання, вимкнений і застарілий головний", async () => {
  const home = await Computer.on("Linux");
  const other = await Computer.on("Windows");
  home.joinWith = "deny";
  expect((await other.enter(await home.code())).state).toBe("denied");
  expect([home.members(), other.last("grants").ids]).toEqual([[], []]);

  expect((await other.enter(newCode())).state).toBe("wrong");
  expect((await other.enter(await other.code())).state).toBe("self");

  home.joinWith = "allow";
  const code = await home.code();
  expect((await other.enter(code)).state).toBe("joined");
  expect((await other.enter(code)).state).toBe("wrong");
  expect((await other.enter(await home.code())).state).toBe("already");

  const gone = await Computer.on("Mac");
  const late = await gone.code();
  gone.ws!.close();
  await until(() => gone.closed !== undefined);
  expect((await other.enter(late)).state).toBe("offline");

  // Застосунок без приєднання нічого про нього не дізнається.
  const old = (await new Shared().connect()) as Shared;
  expect((await other.enter(await old.code())).state).toBe("outdated");
  expect(old.frames.filter((f) => ["join_request", "computers"].includes(f.t))).toEqual([]);
});

test("хибні коди рахуються тими самими лічильниками", async () => {
  const other = await Computer.on("Windows");
  const states = [];
  for (let n = 0; n < HUB.perAttempt; n++) states.push((await other.enter(newCode())).state);
  expect(states).toEqual([...Array(HUB.perAttempt - 1).fill("wrong"), "limited"]);
  // І справжній код уже не допоможе: межа — на комп’ютер і на адресу.
  const home = await Computer.on("Linux");
  expect((await other.enter(await home.code())).state).toBe("limited");
});

test("людина передумала: вікно на головному зникає, пізня згода нічого не дає", async () => {
  const [home, other] = [await Computer.on("Linux"), await Computer.on("Windows")];
  home.joinWith = "silence";
  other.send({ t: "join", hash: sha(`slicenv-code:${await home.code()}`), grant: hex(16) });
  await until(() => other.last("join")?.state === "waiting");
  const { id } = home.last("join_request");
  other.send({ t: "join", hash: null });
  await until(() => home.last("auth_gone")?.id === id);
  home.frames = [];
  home.send({ t: "join_reply", id, allow: true });
  await until(() => home.last("auth_gone"));
  expect(other.last("grants").ids).toEqual([]);
});

test("не більше п’яти комп’ютерів", async () => {
  const home = await Computer.on("1");
  for (let n = 2; n <= LIMITS.computers; n++) expect((await (await Computer.on(String(n))).enter(await home.code())).state).toBe("joined");
  expect((await (await Computer.on("6")).enter(await home.code())).state).toBe("full");
}, 60_000);

test("без приєднаних — ті самі відповіді й кадри, що й без цієї можливості", async () => {
  const plain = (await new Shared().connect()) as Shared;
  const able = await Computer.on("Linux");
  able.offline = plain.offline;
  able.send({ t: "hello", offline: plain.offline, computers: true, name: "Linux" });
  const answers = [];
  for (const app of [plain, able]) {
    const { access } = await connect(app);
    app.onFrame = (f) => f.t === "req" && app.answer(f, { body: f.body, keys: Object.keys(f) });
    const online = [];
    for (const [method, params] of [
      ["tools/list", {}], ["initialize", {}], ["ping", {}],
      ["tools/call", { name: "project_summary", arguments: { computer: "Linux" } }], ["tools/call", { name: "list_computers" }],
    ] as const) online.push(await (await rpc(access, method, params)).text());
    app.ws!.close();
    await until(() => app.closed !== undefined);
    const off = [];
    for (const method of ["tools/list", "initialize", "tools/call"]) off.push(await (await rpc(access, method)).text());
    answers.push({ online, off });
  }
  expect(answers[1]).toEqual(answers[0]!);
  expect(JSON.parse(answers[0]!.off[2]!).result.content).toEqual([{ type: "text", text: OFFLINE }]);
});

test("перелік інструментів групи: аргумент computer, list_computers, пояснення", async () => {
  const home = await Computer.on("Linux");
  const other = await Computer.on("Windows", [{ name: "newer_tool", inputSchema: { type: "object", properties: { x: {} }, required: ["x"] } }]);
  const { access } = await connect(home);
  await other.enter(await home.code());
  await until(() => home.members().length === 1);
  const { tools } = await result(rpc(access, "tools/list"));
  expect(tools.map((t: any) => t.name)).toEqual(["project_summary", "create_upload", "newer_tool", "list_computers"]);
  for (const t of tools.slice(0, 3)) {
    expect(t.inputSchema.properties.computer.type).toBe("string");
    expect(t.inputSchema.properties.computer.description).toContain('"Linux", "Windows"');
  }
  expect(tools[2].inputSchema).toMatchObject({ properties: { x: {} }, required: ["x"] });
  expect(tools[1].description).toContain("only on the computer that created them");
  expect(tools[3].annotations.readOnlyHint).toBe(true);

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
  expect((await result(rpc(access, "tools/list"))).tools.length).toBe(4);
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

  for (const computer of ["Mac", 5, {}]) {
    expect((await tool(access, { computer })).content[0].text).toBe(unknown([{ name: "Linux" }, { name: "Windows" }]));
  }
  await other!.off(home);
  const before = home.frames.length;
  const off = await tool(access, { computer: "Windows" });
  expect(off).toEqual({ content: [turnedOff("Windows"), ranOn("Windows")].map((text) => ({ type: "text", text })), isError: true });
  expect(home.frames.length).toBe(before);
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
  await until(() => third!.last("computers").homes[0].name === "Майстерня");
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
    else if (by === "home") home.send({ t: "remove", device: other!.id });
    else home.send({ t: "revoke", ids: [...home.grants] });
    let text = "";
    for (let chunk = await reader.read(); !chunk.done; chunk = await reader.read()) text += new TextDecoder().decode(chunk.value);
    expect(eventData(text).map((m) => m.result.content[0].text)).toEqual([REVOKED]);
    await until(() => other!.frames.some((f) => f.t === "cancel" && f.id === id));
    if (by === "claude") {
      expect((await rpc(access, "tools/call")).status).toBe(401);
      expect(home.members().length).toBe(1);
      continue;
    }
    await until(() => home.members().length === 0 && other!.last("grants").ids.length === 0 && other!.last("computers").homes.length === 0);
    // Claude ще пам’ятає інструменти групи: назва головного далі працює, іншого — ні.
    expect((await tool(access, { computer: "Linux" })).from).toBe(home.id);
    expect((await tool(access, { computer: "Windows" })).content[0].text).toBe(unknown([{ name: "Linux" }]));
    expect((await tool(access, {}, "list_computers")).structuredContent.computers).toEqual([{ name: "Linux", online: true }]);
    expect((await result(rpc(access, "tools/list"))).from).toBe(home.id);
  }
}, 60_000);

test("відключення без зв’язку: записи звіряються, коли комп’ютер повернувся", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  const [grant] = other!.last("grants").ids;
  await other!.off(home);
  home.send({ t: "remove", device: other!.id });
  await until(() => home.members().length === 0);
  other!.frames = [];
  await other!.connect();
  await until(() => other!.last("grants"));
  expect(other!.last("grants").ids).toEqual([]);
  expect((await tool(access, { computer: "Windows" })).isError).toBe(true);

  // Застосунок забув дозвіл сам і відкликає його, щойно побачить у переліку сервера.
  expect((await other!.enter(await home.code())).state).toBe("joined");
  await until(() => home.members().length === 1);
  other!.send({ t: "revoke", ids: [other!.last("grants").ids[0], grant] });
  await until(() => home.members().length === 0);
});

test("до приєднаного не дістатися ззовні: внутрішній шлях і підроблені заголовки", async () => {
  const { home, rest: [other], access } = await group("Linux", "Windows");
  const [grant] = other!.last("grants").ids;
  const stranger = await Computer.on("Чужий");
  const { access: foreign } = await connect(stranger);
  const forged = { "x-slicenv-home": home.id, "x-slicenv-grant": grant, "x-slicenv-computer": "Windows" };
  for (const path of ["/peer", `/peer/${other!.id}`, `/peer/${other!.id}/x`, "//peer", "/mcp/../peer"]) {
    for (const token of [access, foreign]) expect((await rpc(token, "tools/call", {}, { headers: forged, path })).status).toBe(404);
  }
  // Заголовки на звичайній адресі нічого не значать: відповідає власник токена.
  expect((await result(rpc(foreign, "tools/call", { name: "project_summary" }, { headers: forged }))).from).toBe(stranger.id);
  // Чужий застосунок не прибере й не приєднає нічого від імені інших.
  stranger.send({ t: "remove", device: other!.id });
  stranger.send({ t: "revoke", ids: [grant] });
  stranger.send({ t: "join_reply", id: hex(16), allow: true });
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
