//! Строки: токени, коди й дозволи зі справжнього коду воркера, але з підставним годинником — чекати
//! годину чи дев’яносто днів у workerd неможливо.
import { Database } from "bun:sqlite";
import { afterEach, beforeEach, expect, mock, setSystemTime, test } from "bun:test";
import { CODE_MS } from "../src/access";
import { Computers } from "../src/computers";
import { Grants, TTL } from "../src/grants";
import { TIMES } from "../src/protocol";
import { hex, sha } from "./harness";

// `timingSafeEqual` є лише в workerd.
(crypto.subtle as any).timingSafeEqual ??= (a: Uint8Array, b: Uint8Array) => Buffer.from(a).equals(Buffer.from(b));
mock.module("cloudflare:workers", () => ({
  DurableObject: class {
    constructor(readonly ctx: unknown, readonly env: unknown) {}
  },
}));
const { Hub } = await import("../src/hub");
const { Device } = await import("../src/device");

const RESOURCE = "https://relay.example/mcp";
const REDIRECT = "https://client.example/callback";
const CLIENT = { id: "https://client.example/client.json", host: "client.example", name: "Client" };
const START = Date.UTC(2026, 11, 30, 12);
let now = START;
const pass = (ms: number) => setSystemTime((now += ms));
beforeEach(() => void setSystemTime((now = START)));
afterEach(() => void setSystemTime());

/** Сховище одного пристрою: значення копіюються, як у справжньому. */
function store() {
  const data = new Map<string, unknown>();
  return {
    get: (key: string) => structuredClone(data.get(key)),
    put: (key: string, value: unknown) => void data.set(key, structuredClone(value)),
    delete: (key: string) => data.delete(key),
  } as any;
}

/** Вхід до коду OAuth включно. */
async function approved() {
  const grants = new Grants(store(), hex(16));
  const verifier = hex(32);
  const browser = hex(32);
  const login = {
    client: CLIENT, redirect: REDIRECT, state: null, resource: RESOURCE, issuer: "https://relay.example",
    challenge: new Bun.CryptoHasher("sha256").update(verifier).digest("base64url"),
  };
  const id = await grants.begin(login, browser, "UA");
  const redeem = async () => {
    const poll = await grants.poll(id, browser);
    if (poll.status !== "redirect") throw new Error(poll.status);
    const code = new URL(poll.url).searchParams.get("code")!;
    return () => grants.exchange({ code, client_id: CLIENT.id, code_verifier: verifier, redirect_uri: REDIRECT, resource: RESOURCE });
  };
  return { grants, redeem, decide: () => grants.decide(id, hex(16)) };
}

async function connected() {
  const { grants, redeem, decide } = await approved();
  expect(decide()).toBe(true);
  const tokens = (await (await redeem())())!;
  return { grants, access: tokens.access_token, refresh: (token = tokens.refresh_token) => grants.refresh({ refresh_token: token }) };
}

test("токен доступу діє годину, дозвіл лишається й дає новий", async () => {
  const { grants, access, refresh } = await connected();
  pass(TTL.accessMs - 1);
  expect(await grants.authenticate(access, RESOURCE)).toBeString();
  pass(1);
  expect(await grants.authenticate(access, RESOURCE)).toBeNull();
  const next = (await refresh())!;
  expect(await grants.authenticate(next.access_token, RESOURCE)).toBeString();
  expect(await grants.authenticate(access, RESOURCE)).toBeNull();
});

test("попередній токен оновлення діє хвилину після заміни, далі його повтор відкликає дозвіл", async () => {
  for (const [wait, works] of [[TTL.graceMs - 1, true], [TTL.graceMs, false]] as const) {
    const { grants, refresh } = await connected();
    const next = (await refresh())!;
    pass(wait);
    const again = await refresh();
    expect(again !== null).toBe(works);
    expect(await grants.authenticate(next.access_token, RESOURCE) !== null).toBe(works);
    expect(grants.ids().length).toBe(works ? 1 : 0);
  }
});

test("повтор попереднього токена не продовжує пільгової хвилини", async () => {
  const { grants, refresh } = await connected();
  await refresh();
  pass(TTL.graceMs / 2);
  expect(await refresh()).not.toBeNull();
  pass(TTL.graceMs / 2);
  expect(await refresh()).toBeNull();
  expect(grants.ids()).toEqual([]);
});

test("дозвіл без оновлень зникає через дев’яносто днів", async () => {
  const kept = await connected();
  pass(TTL.grantMs - 1);
  expect(await kept.refresh()).not.toBeNull();
  const left = await connected();
  pass(TTL.grantMs);
  expect(left.grants.ids()).toEqual([]);
  expect(await left.refresh()).toBeNull();
});

test("код OAuth діє дві хвилини, а вхід без відповіді — п’ять", async () => {
  // Код видано наприкінці входу: строк самого входу його не подовжує.
  for (const [wait, works] of [[TTL.codeMs - 1, true], [TTL.codeMs, false]] as const) {
    const { redeem, decide } = await approved();
    pass(TTL.loginMs - 1);
    expect(decide()).toBe(true);
    const exchange = await redeem();
    pass(wait);
    expect((await exchange()) !== null).toBe(works);
  }
  const late = await approved();
  pass(TTL.loginMs);
  expect(late.decide()).toBe(false);
});

test("токен діє лише на ту адресу, для якої виданий", async () => {
  const { grants, access } = await connected();
  expect(await grants.authenticate(access, "https://other.example/mcp")).toBeNull();
  expect(await grants.authenticate(access, RESOURCE)).toBeString();
});

/** Спільний об’єкт із SQLite у пам’яті замість сховища Durable Object. */
function hub() {
  const db = new Database(":memory:");
  const exec = (sql: string, ...args: any[]) => {
    if (args.length === 0 && sql.includes("CREATE TABLE")) return db.exec(sql);
    const rows = db.query(sql).all(...args);
    const { n } = db.query("SELECT changes() AS n").get() as { n: number };
    return { toArray: () => rows, one: () => rows[0], rowsWritten: n };
  };
  return new Hub({ storage: { sql: { exec }, setAlarm: async () => {} } } as any, {} as any);
}

test("код входу діє п’ять хвилин", async () => {
  const from = { ip: "198.51.100.1", net: "198.51.100.0" };
  for (const [wait, works] of [[CODE_MS - 1, true], [CODE_MS, false]] as const) {
    const shared = hub();
    const [code, device] = [sha(hex(8)), hex(16)];
    expect(shared.putCode(code, device)).toBe(true);
    pass(wait);
    expect(await shared.redeem(code, "attempt", from)).toEqual(works ? { device } : { error: "wrong" });
  }
});

// ---------- кілька комп’ютерів ----------

/** Кілька об’єктів пристроїв у пам’яті, що звертаються один до одного, як у хмарі. */
function cloud() {
  const all = new Map<string, { device: any; kv: any; sockets: unknown[]; alarm?: number; wiped: boolean }>();
  const env = { SHARED: "on", DEVICE: { getByName: (id: string) => get(id).device } };
  const get = (id: string) => {
    let one = all.get(id);
    if (!one) {
      const kv = store();
      const made = { kv, sockets: [] as unknown[], wiped: false } as any;
      const storage = {
        kv,
        setAlarm: async (at: number) => void (made.alarm = at),
        deleteAll: async () => {
          made.wiped = true;
          for (const key of ["members", "homes", "grants", "grouped", "name", "device"]) kv.delete(key);
        },
      };
      const ctx = { id: { name: id }, storage, getWebSockets: () => made.sockets, waitUntil: () => {} };
      made.device = new Device(ctx as any, env as any);
      all.set(id, (one = made));
    }
    return one!;
  };
  return get;
}

/** Головний `home` із приєднаним `member`; `claude` — чи є на головному чинний вхід. */
function joined(claude: boolean) {
  const get = cloud();
  const [home, member, grant] = [hex(16), hex(16), hex(16)];
  new Computers(get(home).kv).add({ device: member, grant, name: "Windows" });
  new Computers(get(member).kv).settle({ home, grant, name: "Linux" });
  const refresh = () => get(home).kv.put("grants", [{ id: hex(16), client: "", resource: "", refreshed: Date.now(), refresh: new Uint8Array(32), access: [] }]);
  if (claude) refresh();
  return { home: get(home), member: get(member), refresh };
}

test("головний, який 90 днів не вмикали, лишається, доки Claude ходить через нього до інших", async () => {
  const { home, member, refresh } = joined(true);
  pass(TIMES.abandonedMs - 1000);
  refresh();
  pass(1000);
  await home.device.alarm();
  expect([home.wiped, home.alarm]).toEqual([false, now + TIMES.abandonedMs]);
  // Claude більше не звертається: дозвіл скінчився, і головний зникає, попередивши приєднаного.
  pass(TIMES.abandonedMs);
  await home.device.alarm();
  expect(home.wiped).toBe(true);
  expect(new Computers(member.kv).homes()).toEqual([]);
});

test("без входу Claude головний забувається у звичайний строк, а без приєднаних вхід його не рятує", async () => {
  const { home } = joined(false);
  await home.device.alarm();
  expect(home.wiped).toBe(true);
  const get = cloud();
  const alone = get(hex(16));
  alone.kv.put("grants", [{ id: "a", refreshed: now, access: [] }]);
  await alone.device.alarm();
  expect(alone.wiped).toBe(true);
});

test("покинутий приєднаний зникає і з переліку головного; ввімкнений лишається", async () => {
  const { home, member } = joined(true);
  member.sockets.push({ readyState: WebSocket.OPEN, deserializeAttachment: () => ({ link: "" }), send: () => {} });
  await member.device.alarm();
  expect([member.wiped, new Computers(home.kv).members().length]).toEqual([false, 1]);
  member.sockets.pop();
  await member.device.alarm();
  expect([member.wiped, new Computers(home.kv).members().length]).toEqual([true, 0]);
});

test("запит на приєднання діє п’ять хвилин", async () => {
  const computers = new Computers(store());
  const from = { device: hex(16), grant: hex(16), name: "Windows" };
  const asking = computers.ask(from, null);
  computers.want(from.device, from.grant);
  pass(TTL.loginMs - 1);
  expect([computers.asking(), computers.wanted()?.grant]).toEqual([asking as any, from.grant]);
  pass(1);
  expect([computers.asking(), computers.wanted()]).toEqual([null, null]);
});
