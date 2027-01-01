//! Воркер у справжньому workerd (`wrangler dev`, без входу в Cloudflare) і удаваний застосунок.
import { rmSync } from "node:fs";

export const MB = 1024 * 1024;
const ROOT = `${import.meta.dir}/..`;

export interface Server {
  stop(): Promise<void>;
}

/** `keep` — почати з тими даними, що лишив попередній сервер на цьому порту. */
export async function serve(port: number, vars: Record<string, string> = {}, keep = false): Promise<Server> {
  const state = `${ROOT}/.wrangler/test-state-${port}`;
  if (!keep) rmSync(state, { recursive: true, force: true });
  const child = Bun.spawn(
    [
      "node", "node_modules/wrangler/wrangler-dist/cli.js", "dev", "--port", String(port), "--persist-to", state,
      "--log-level", "error", "--inspector-port", String(port + 1000),
      ...Object.entries(vars).flatMap(([key, value]) => ["--var", `${key}:${value}`]),
    ],
    { cwd: ROOT, stdout: "ignore", stderr: "ignore", detached: true, env: { ...process.env, WRANGLER_SEND_METRICS: "false" } },
  );
  const stop = async () => {
    // wrangler тримає workerd дочірнім процесом: зупиняємо всю власну групу.
    process.kill(-child.pid, "SIGKILL");
    await child.exited;
  };
  // На зайнятій машині workerd слухає порт раніше, ніж відповідає: запит без межі завис би.
  for (const end = Date.now() + 50_000; Date.now() < end; await Bun.sleep(200)) {
    if (await fetch(`http://127.0.0.1:${port}`, { signal: AbortSignal.timeout(5000) }).then(() => true, () => false)) return { stop };
  }
  await stop();
  throw new Error("wrangler dev не запустився");
}

export const hex = (bytes: number) => Buffer.from(crypto.getRandomValues(new Uint8Array(bytes))).toString("hex");
export const sha = (text: string | Uint8Array) => new Bun.CryptoHasher("sha256").update(text).digest("hex");
const apps: App[] = [];
export const closeApps = () => apps.splice(0).forEach((app) => app.ws?.close());

/** Удаваний Slicenv: відповідає на кадри так, як каже тест. */
export class App {
  id = hex(16);
  secret = hex(32);
  token = hex(32);
  ws?: WebSocket;
  frames: any[] = [];
  closed?: number;
  received = 0;
  /** Підтверджувати байти файлу (вимкнено — перевірка вікна). */
  acking = true;
  onFrame: (frame: any, app: App) => void = () => {};

  constructor(readonly port = 18787) {
    apps.push(this);
  }

  get base() {
    return `http://127.0.0.1:${this.port}`;
  }

  offline: Record<string, unknown> = { "tools/list": { tools: [{ name: "project_summary" }] } };
  /** Решта полів `hello`. */
  hello: Record<string, unknown> = {};

  /** Додаткові заголовки підключення. */
  extra: Record<string, string> = {};

  async connect(over: { secret?: string } = {}): Promise<this> {
    const ws = new WebSocket(`ws://127.0.0.1:${this.port}/device/${this.id}`, {
      headers: {
        authorization: `Bearer ${over.secret ?? this.secret}`,
        "x-slicenv-protocol": "1",
        "x-slicenv-client-hash": sha(this.token),
        ...this.extra,
      },
    } as any);
    ws.binaryType = "arraybuffer";
    ws.onmessage = ({ data }) => {
      if (typeof data !== "string") {
        this.received += data.byteLength - 4;
        const id = new DataView(data).getUint32(0, true);
        if (this.acking) this.send({ t: "up_ack", id, bytes: this.received });
        return;
      }
      const frame = JSON.parse(data);
      this.frames.push(frame);
      this.onFrame(frame, this);
    };
    ws.onclose = ({ code }) => (this.closed = code);
    await new Promise((resolve, reject) => {
      ws.onopen = resolve;
      ws.onerror = () => reject(new Error("відмова"));
    });
    this.ws = ws;
    this.send({ t: "hello", offline: this.offline, ...this.hello });
    return this;
  }

  send(frame: object) {
    this.ws!.send(JSON.stringify(frame));
  }

  /** Відповідь одним JSON-RPC у SSE. */
  answer(frame: any, result: object) {
    const id = JSON.parse(frame.body).id;
    this.send({ t: "ack", id: frame.id });
    this.send({ t: "head", id: frame.id, status: 200, type: "text/event-stream" });
    this.send({ t: "data", id: frame.id, text: `data: ${JSON.stringify({ jsonrpc: "2.0", id, result })}\n\n` });
    this.send({ t: "end", id: frame.id });
  }

  rpc(method: string, params: object = {}, init: { token?: string; headers?: object; signal?: AbortSignal; id?: number } = {}) {
    return fetch(`${this.base}/mcp/${this.id}`, {
      method: "POST",
      signal: init.signal,
      headers: {
        authorization: `Bearer ${init.token ?? this.token}`,
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        ...init.headers,
      },
      body: JSON.stringify({ jsonrpc: "2.0", id: init.id ?? 7, method, params }),
    });
  }

  /** Ключ із печаткою, як `Uploads::open` у застосунку. */
  key(token = this.token, nonce = hex(16)) {
    return nonce + sha(Buffer.concat([Buffer.from("slicenv-upload"), Buffer.from(sha(token) + nonce, "hex")])).slice(0, 32);
  }

  upload(body: BodyInit, key = this.key()) {
    return fetch(`${this.base}/u/${this.id}/${key}`, { method: "PUT", body });
  }
}

export async function until(check: () => unknown, ms = 5000) {
  for (const end = Date.now() + ms; Date.now() < end; await Bun.sleep(10)) if (check()) return;
  throw new Error("не дочекались");
}
export const eventData = (text: string) =>
  text.split("\n").filter((l) => l.startsWith("data: ")).map((l) => JSON.parse(l.slice(6)));
