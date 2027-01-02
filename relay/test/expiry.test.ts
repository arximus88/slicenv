//! Строки: токени, коди й дозволи зі справжнього коду воркера, але з підставним годинником — чекати
//! годину чи дев’яносто днів у workerd неможливо.
import { Database } from "bun:sqlite";
import { afterEach, beforeEach, expect, setSystemTime, test } from "bun:test";
import { CODE_MS } from "../src/access";
import { Computers, MAX_LABELS } from "../src/computers";
import { Grants, TTL } from "../src/grants";
import { TIMES } from "../src/protocol";
import { Account, cloud, Hub, open, SignIns, store } from "./cloud";
import { hex, sha } from "./harness";

const RESOURCE = "https://relay.example/mcp";
const REDIRECT = "https://client.example/callback";
const CLIENT = { id: "https://client.example/client.json", host: "client.example", name: "Client" };
const START = Date.UTC(2026, 11, 30, 12);
let now = START;
const pass = (ms: number) => setSystemTime((now += ms));
beforeEach(() => void setSystemTime((now = START)));
afterEach(() => void setSystemTime());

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

/** Головний `home` із приєднаним `member`; `claude` — чи є на головному чинний вхід. */
function joined(claude: boolean) {
  const get = cloud();
  const [home, member, grant, by] = [hex(16), hex(16), hex(16), hex(16)];
  const [session, bond] = [hex(16), hex(16)];
  new Computers(get(home).kv).add({ device: member, by: session, grant, bond, name: "Windows" });
  new Computers(get(member).kv).settle({ home, by: session, grant, bond, name: "Linux", label: "Windows" });
  const refresh = () => get(home).kv.put("grants", [{ id: by, session, client: "", resource: "", refreshed: Date.now(), refresh: new Uint8Array(32), access: [] }]);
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
  open(member);
  await member.device.alarm();
  expect([member.wiped, new Computers(home.kv).members().length]).toEqual([false, 1]);
  member.sockets.pop();
  pass(TIMES.abandonedMs);
  await member.device.alarm();
  expect([member.wiped, new Computers(home.kv).members().length]).toEqual([true, 0]);
});

test("запит на приєднання діє п’ять хвилин", async () => {
  const computers = new Computers(store());
  const asking = computers.ask(hex(16), hex(16), "Linux");
  pass(TTL.loginMs - 1);
  expect(computers.asking()).toEqual(asking);
  pass(1);
  expect(computers.asking()).toBeNull();
});

test("історія назв має межу, а звільнена назва не дістається іншому й за нею", () => {
  const kv = store();
  const computers = new Computers(kv);
  const [by, first, second] = [hex(16), hex(16), hex(16)];
  for (const device of [first, second]) computers.add({ device, by, grant: hex(16), bond: hex(16), name: "PC" });
  /** Кому коли належала назва. */
  const owners = new Map<string, string>();
  const look = () => {
    for (const { name, member } of computers.list(computers.members())) {
      const owner = member?.device ?? "";
      expect(owners.get(name.toLowerCase()) ?? owner).toBe(owner);
      owners.set(name.toLowerCase(), owner);
    }
  };
  look();
  for (let n = 0; n < MAX_LABELS * 2; n++) {
    // Один комп’ютер перебирає назви, зокрема схожі на лічильник, інший бере щойно звільнені.
    computers.renameMember(first, n % 3 ? `PC ${n}` : `PC ~${n}`);
    look();
    computers.renameMember(second, n % 3 ? `PC ${n - 1}` : `PC ~${n + 1}`);
    look();
  }
  expect(kv.get("labels").length).toBeLessThanOrEqual(MAX_LABELS + 3);
  // Прибраний і доданий знову теж не отримує чужого.
  for (let n = 0; n < 20; n++) {
    computers.remove((m) => m.device === (n % 2 ? first : second));
    look();
    computers.add({ device: n % 2 ? first : second, by, grant: hex(16), bond: hex(16), name: "PC" });
    look();
  }
  expect(kv.get("labels").length).toBeLessThanOrEqual(MAX_LABELS + 3);
});

test("вхід через Google: 5 хвилин до відповіді й 2 хвилини на код", async () => {
  const MINUTE = 60_000;
  const verifier = hex(32);
  const challenge = new Bun.CryptoHasher("sha256").update(verifier).digest("base64url");
  const begun = async () => {
    const kv = store();
    const signIns = new SignIns(kv, hex(16));
    const id = signIns.begin(challenge, hex(32), 40_000)!.login.split("_")[1]!;
    const browser = hex(32);
    return { kv, signIns, id, browser, ask: (await signIns.start(id, browser))! };
  };
  for (const [wait, works] of [[5 * MINUTE - 1, true], [5 * MINUTE, false]] as const) {
    const { kv, signIns, browser, ask } = await begun();
    pass(wait);
    expect((await signIns.back(ask.state, browser)) !== null).toBe(works);
    if (!works) expect(kv.get("sign-in")).toBeUndefined();
  }
  for (const [wait, works] of [[2 * MINUTE - 1, "account"], [2 * MINUTE, null]] as const) {
    const { kv, signIns, id, browser, ask } = await begun();
    await signIns.back(ask.state, browser);
    const code = new URL((await signIns.answer(id, { account: "account" }))!).searchParams.get("code")!;
    // Самого коду в сховищі немає.
    expect(JSON.stringify(kv.get("sign-in"))).not.toContain(code);
    // Другого коду за той самий вхід не буде.
    expect(await signIns.answer(id, { account: "other" })).toBeNull();
    pass(wait);
    expect(await signIns.finish(code, verifier)).toBe(works);
    expect(kv.get("sign-in")).toBeUndefined();
  }
});

test("акаунт без підключень зникає через 180 діб, а кожне підключення строк відсуває", async () => {
  const DAY = 24 * 3600_000;
  const kv = store();
  let alarm: number | null = null;
  const storage = {
    kv,
    getAlarm: async () => alarm, setAlarm: async (at: number) => void (alarm = at), deleteAlarm: async () => void (alarm = null),
    deleteAll: async () => kv.clear(),
  };
  const account = new Account({ id: { name: "a" }, storage, waitUntil: () => {} } as any, {} as any);
  expect(await account.join("d", "Linux")).toBe(true);
  expect(alarm! - now).toBe(180 * DAY);
  pass(DAY / 2);
  await account.touch("d", "Linux");
  expect(alarm! - now).toBe(179.5 * DAY);
  pass(DAY);
  await account.touch("d", "Linux");
  expect(alarm! - now).toBe(180 * DAY);
  await account.alarm();
  expect([kv.get("computers"), alarm]).toEqual([undefined, null]);
  // Забутий акаунт комп’ютера вже не знає; останній, хто вийшов, теж не лишає нічого.
  expect(await account.touch("d", "Linux")).toBe(false);
  await account.join("d", "Linux");
  await account.leave("d");
  expect([kv.get("computers"), alarm]).toEqual([undefined, null]);
});

test("запис в акаунті, якого комп’ютер ще не підтвердив, за хвилину не зникає", async () => {
  const kv = store();
  const storage = { kv, getAlarm: async () => null, setAlarm: async () => {}, deleteAlarm: async () => {}, deleteAll: async () => kv.clear() };
  const told: string[] = [];
  const env = { DEVICE: { getByName: (device: string) => ({ accountChanged: async () => void told.push(device) }) } };
  const account = new Account({ id: { name: "a" }, storage, waitUntil: () => {} } as any, env as any);
  await account.join("first", "Linux");
  await account.join("second", "Windows");
  // Решті про себе каже сам комп’ютер, коли запам’ятав акаунт: інакше вона не знайшла б його там і прибрала б.
  expect(told).toEqual([]);
  account.poke("second");
  expect(told).toEqual(["first"]);
  await account.drop("second");
  expect(account.others("first")).toEqual([{ device: "second", name: "Windows" }]);
  pass(60_000);
  await account.drop("second");
  expect(account.others("first")).toEqual([]);
});

test("покинутий вхід через Google зникає із сервера сам, а строку пристрою не зсуває", async () => {
  const DAY = 24 * 3600_000;
  const id = hex(16);
  const node = cloud()(id);
  node.kv.put("abandoned", now + 90 * DAY);
  const signIns = new SignIns(node.kv, id);
  const login = signIns.begin(new Bun.CryptoHasher("sha256").update(hex(32)).digest("base64url"), hex(32), 40_000)!.login.split("_")[1]!;
  const browser = hex(32);
  const ask = (await signIns.start(login, browser))!;
  await signIns.back(ask.state, browser);
  expect(await node.device.signInAnswer(login, { account: "account" })).toContain("code=");
  expect(node.alarm! - now).toBe(2 * 60_000);
  pass(2 * 60_000);
  await node.device.alarm();
  expect([node.kv.get("sign-in"), node.wiped]).toEqual([undefined, false]);
  expect(node.alarm! - now).toBe(90 * DAY - 2 * 60_000);
});
