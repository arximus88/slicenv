//! Об’єкти пристроїв зі справжнього коду воркера, але в пам’яті: тест сам вирішує, що стається під час `await`.
import { Database } from "bun:sqlite";
import { mock } from "bun:test";

// `timingSafeEqual` є лише в workerd.
(crypto.subtle as any).timingSafeEqual ??= (a: Uint8Array, b: Uint8Array) => Buffer.from(a).equals(Buffer.from(b));
mock.module("cloudflare:workers", () => ({
  DurableObject: class {
    constructor(readonly ctx: unknown, readonly env: unknown) {}
  },
}));
export const { Hub } = await import("../src/hub");
const { Device } = await import("../src/device");
export const { Account, SignIns } = await import("../src/account");

/** Сховище одного пристрою: значення копіюються, як у справжньому. */
export function store() {
  const data = new Map<string, unknown>();
  return {
    get: (key: string) => structuredClone(data.get(key)),
    put: (key: string, value: unknown) => void data.set(key, structuredClone(value)),
    delete: (key: string) => data.delete(key),
    clear: () => data.clear(),
  } as any;
}

export interface Node {
  device: any;
  kv: any;
  sockets: any[];
  /** Кадри, які отримав застосунок. */
  frames: any[];
  alarm?: number;
  wiped: boolean;
  /** Замінює методи об’єкта для тих, хто звертається до нього ззовні. */
  stub: Record<string, (...args: any[]) => unknown>;
}

/** Кілька пристроїв, що звертаються один до одного, як у хмарі. `hub` — спільний об’єкт. */
export function cloud(hub: Record<string, (...args: any[]) => unknown> = {}) {
  const all = new Map<string, Node>();
  const shared = { spend: async () => true, admit: async () => true, dropCode: async () => {}, ...hub };
  const env = { SHARED: "on", HUB: { getByName: () => shared }, DEVICE: { getByName: (id: string) => remote(get(id)) } };
  const remote = (node: Node) =>
    new Proxy({}, {
      get: (_, name: string) => async (...args: any[]) => {
        if (node.stub[name]) return node.stub[name](...args);
        return name === "fetch" ? node.device.fetch(new Request(args[0], args[1])) : node.device[name](...args);
      },
    });
  const get = (id: string): Node => {
    const known = all.get(id);
    if (known) return known;
    const kv = store();
    const node: Node = { kv, sockets: [], frames: [], wiped: false, stub: {}, device: null };
    const storage = {
      kv,
      setAlarm: async (at: number) => void (node.alarm = at),
      deleteAll: async () => {
        node.wiped = true;
        kv.clear();
      },
    };
    const ctx = { id: { name: id }, storage, getWebSockets: () => node.sockets, waitUntil: () => {} };
    node.device = new Device(ctx as any, env as any);
    all.set(id, node);
    return node;
  };
  return get;
}

/** Застосунок на зв’язку. */
export function open(node: Node) {
  const ws = {
    readyState: WebSocket.OPEN,
    deserializeAttachment: () => ({ link: "link" }),
    send: (text: string) => void node.frames.push(JSON.parse(text)),
    close: () => {},
  };
  node.sockets.push(ws);
  /** Кадр від застосунку. */
  return (frame: object) => node.device.webSocketMessage(ws, JSON.stringify(frame)) as Promise<void>;
}
