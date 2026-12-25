import { DurableObject } from "cloudflare:workers";
import { budget, CODE_MS, type Refusal, tier, today, type Usage, within } from "./access";
import { Grants, type LoginRequest, type Poll, type Tokens } from "./grants";
import { bearerHash, declaredLength, fail, fromHex, Rate, readText, refuse, sameHash, sealed, sha256, Signal, toHex } from "./http";
import { resourceOf, sourceOf, unauthorized } from "./oauth";
import { CLOSE_REPLACED, CLOSE_RETRY, type FromApp, LIMITS, MB, PROTOCOL, TIMES, type ToApp } from "./protocol";
import { LOST, OFFLINE, offlineReply, parseRpc, REFUSED, REVOKED, type Rpc, TIMEOUT } from "./rpc";

interface Head {
  status: number;
  type: string;
}

/** Запит MCP, на який ще відповідає застосунок. */
interface Call {
  link: string;
  grant?: string;
  notification: boolean;
  ack: Signal<true | "lost">;
  head: Signal<Head | "lost">;
  /** Тіло відповіді; дані, що прийшли раніше за потік, чекають тут. */
  early: string[];
  sink?: ReadableStreamDefaultController<Uint8Array>;
  bytes: number;
  ended: boolean;
  lost: boolean;
  finish: (why?: string) => void;
}

interface Upload {
  link: string;
  ready: Signal<true | UploadFailure>;
  done: Signal<Record<string, unknown> | UploadFailure>;
  acked: number;
  /** Будить передачу, коли вікно посунулось або все зламалось. */
  moved: Signal<void>;
  failure?: UploadFailure;
}

class UploadFailure {
  constructor(
    readonly status: number,
    readonly error: string,
  ) {}
}

/** Витрати пристрою за добу на спільному сервері. */
interface Day extends Usage {
  day: string;
  /** Скільки запитів і секунд уже зараховано спільному запобіжнику: він питається раз на `LEASE`. */
  leased: number;
  reported: number;
}
const LEASE = 20;

const encoder = new TextEncoder();
const OFFLINE_UPLOAD = new UploadFailure(503, "Slicenv is not connected");

const clientHash = (request: Request) => fromHex(request.headers.get("x-slicenv-client-hash") ?? "");

/** Чи це справді підключення застосунку: до обліку, щоб порожні запити не займали місць нових пристроїв. */
function handshake(request: Request): Response | null {
  if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") return fail(426, "expected a WebSocket");
  if (request.headers.get("x-slicenv-protocol") !== PROTOCOL) return fail(409, "unsupported protocol version");
  return clientHash(request) ? null : fail(400, "bad client hash");
}

/**
 * Один встановлений Slicenv: його WebSocket і запити Claude до нього.
 *
 * У сховищі лише хеші секретів і готові відповіді на `tools/list` та подібне. Запити, відповіді й
 * файли проходять через пам’ять і ніде не зберігаються й не журналюються.
 */
export class Device extends DurableObject<Env> {
  #calls = new Map<number, Call>();
  #uploads = new Map<number, Upload>();
  // Випадковий початок: після перезапуску об’єкта номер не збіжиться з давнім запитом застосунку.
  #next = crypto.getRandomValues(new Uint32Array(1))[0]! >>> 1;
  #requests = new Rate(LIMITS.requestRate);
  #uploadRate = new Rate(LIMITS.uploadRate);
  #badKeys = new Rate(LIMITS.badKeyRate);
  #failures = new Rate(LIMITS.failedAuthRate);
  #codes = new Rate(LIMITS.codeRate);
  #device = this.ctx.id.name ?? "";
  #grants = new Grants(this.ctx.storage.kv, this.#device);

  async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const [, kind, id, key] = url.pathname.split("/");
    if (kind === "u") return this.#upload(request, key ?? "");
    if (kind === "mcp" && id === undefined) {
      const token = request.headers.get("authorization")?.slice("Bearer ".length) ?? "";
      const grant = await this.#grants.authenticate(token, resourceOf(url));
      if (!grant || tier(this.env, this.#device) === "denied") return unauthorized(url, true);
      return this.#mcp(request, grant);
    }
    if (kind === "device" && request.headers.get("x-slicenv-mode") === "oauth") return this.#connectShared(request);
    // Перебір: після ліміту невдач чекають усі, хто не довів секрет.
    const hash = await bearerHash(request);
    const expected = this.ctx.storage.kv.get<Uint8Array>(kind === "device" ? "device" : "client");
    const pinning = kind === "device" && expected === undefined && hash !== null;
    if (!pinning && !(hash && expected && sameHash(hash, expected))) {
      return this.#failures.hit() ? fail(401, "unauthorized") : fail(429, "too many failed attempts");
    }
    if (kind !== "device") return this.#mcp(request);
    const bad = handshake(request);
    if (bad) return bad;
    const refusal = await this.#admit(request, pinning);
    return refusal ? refuse(refusal) : this.#connect(request, hash!);
  }

  // ---------- спільний сервер ----------

  /**
   * Підключення застосунку, що користується OAuth. Його ідентифікатор — хеш секрету, тож чужий
   * ідентифікатор не зайняти, навіть коли сервер про цей пристрій уже забув.
   */
  async #connectShared(request: Request): Promise<Response> {
    const secret = /^Bearer ([0-9a-f]{64})$/.exec(request.headers.get("authorization") ?? "")?.[1] ?? "";
    if (toHex(await sha256(`slicenv-device:${secret}`)).slice(0, 32) !== this.#device) return fail(401, "unauthorized");
    const bad = handshake(request);
    if (bad) return bad;
    const { kv } = this.ctx.storage;
    const device = await sha256(secret);
    const pinned = kv.get<Uint8Array>("device");
    const known = pinned !== undefined && sameHash(pinned, device);
    const refusal = await this.#admit(request, !known);
    if (refusal) return refuse(refusal);
    // Хто закріпив цей ідентифікатор без доказу, нічого по собі не лишає.
    if (pinned && !known) await this.ctx.storage.deleteAll();
    const reply = this.#connect(request, device);
    if (reply.status === 101) kv.put("oauth", true);
    return reply;
  }

  /** Чи пустити пристрій на спільний сервер; власного воркера не стосується. */
  async #admit(request: Request, isNew: boolean): Promise<Refusal | null> {
    const refusal = await this.#spend({ requests: 1 });
    if (refusal || tier(this.env, this.#device) !== "shared") return refusal;
    if (isNew && !(await this.#hub().admit(await sourceOf(request)))) return "busy";
    await this.ctx.storage.setAlarm(Date.now() + TIMES.abandonedMs);
    return null;
  }

  /** Пристрій спільного сервера давно не підключався: забути все про нього. */
  async alarm(): Promise<void> {
    if (tier(this.env, this.#device) === "owner") return;
    if (this.ctx.getWebSockets().length > 0) await this.ctx.storage.setAlarm(Date.now() + TIMES.abandonedMs);
    else await this.ctx.storage.deleteAll();
  }

  #hub() {
    return this.env.HUB.getByName("hub");
  }

  #today(): Day {
    const day = today();
    const saved = this.ctx.storage.kv.get<Day>("day");
    return saved?.day === day ? saved : { day, requests: 0, uploads: 0, mb: 0, seconds: 0, leased: 0, reported: 0 };
  }

  /** Зараховує витрати; не `null` — спільний сервер відмовляє. Власного воркера не стосується. */
  async #spend(add: Partial<Usage>): Promise<Refusal | null> {
    const allowed = tier(this.env, this.#device);
    if (allowed === "paused") return "paused";
    if (allowed !== "shared") return null;
    const day = this.#today();
    for (const key of ["requests", "uploads", "mb"] as const) day[key] += add[key] ?? 0;
    if (!within(day, budget(this.env.DEVICE_DAILY))) return "device-limit";
    const seconds = Math.floor(day.seconds) - day.reported;
    const share = { requests: day.requests > day.leased ? LEASE : 0, uploads: add.uploads ?? 0, mb: add.mb ?? 0, seconds };
    const ask = share.requests > 0 || share.uploads > 0;
    if (ask) {
      day.leased += share.requests;
      day.reported += seconds;
    }
    // До звернення: одночасні запити мають бачити витрати одне одного.
    this.ctx.storage.kv.put("day", day);
    if (!ask || (await this.#hub().spend(share))) return null;
    const now = this.#today();
    now.leased -= share.requests;
    now.reported -= seconds;
    this.ctx.storage.kv.put("day", now);
    return "busy";
  }

  #took(started: number): void {
    if (tier(this.env, this.#device) !== "shared") return;
    const day = this.#today();
    day.seconds += (Date.now() - started) / 1000;
    this.ctx.storage.kv.put("day", day);
  }

  /** Код хибним не був: починає вхід і питає людину. `null` — Slicenv не на зв’язку. */
  async begin(request: LoginRequest, browser: string, country: string): Promise<string | null> {
    if (!this.#socket() || !this.ctx.storage.kv.get("oauth")) return null;
    const id = await this.#grants.begin(request, browser, country);
    this.#ask();
    return id;
  }

  poll(id: string, browser: string): Promise<Poll> {
    return this.#grants.poll(id, browser);
  }

  async token(form: Record<string, string>): Promise<Tokens | null> {
    if (tier(this.env, this.#device) === "denied") return null;
    const before = this.#grants.ids();
    const reply = await (form["grant_type"] === "refresh_token" ? this.#grants.refresh(form) : this.#grants.exchange(form));
    this.#changed(before);
    return reply;
  }

  async revokeToken(token: string): Promise<void> {
    const id = await this.#grants.owner(token);
    if (id) this.#revoke([id]);
  }

  #revoke(ids: string[]): void {
    const before = this.#grants.ids();
    this.#grants.revoke(ids);
    this.#changed(before);
  }

  /** Зниклий дозвіл обриває й ті виклики, що саме тривають. */
  #changed(before: string[]): void {
    const now = this.#grants.ids();
    const gone = before.filter((id) => !now.includes(id));
    for (const [id, call] of this.#calls) {
      if (call.grant === undefined || !gone.includes(call.grant)) continue;
      call.lost = true;
      call.ack.resolve("lost");
      call.head.resolve("lost");
      call.finish(REVOKED);
      this.#send(call.link, { t: "cancel", id });
    }
    if (gone.length > 0 || now.length !== before.length) this.#tell({ t: "grants", ids: now });
  }

  #tell(frame: ToApp): void {
    const socket = this.#socket();
    if (socket) this.#send(socket.link, frame);
  }

  #ask(): void {
    const question = this.#grants.question();
    if (question) this.#tell(question);
  }

  async #onShared(frame: FromApp): Promise<void> {
    switch (frame.t) {
      case "hello":
        this.#tell({ t: "grants", ids: this.#grants.ids() });
        return this.#ask();
      case "code": {
        const { hash } = frame;
        if (hash === null) return this.#hub().dropCode(this.#device);
        if (typeof hash !== "string" || !/^[0-9a-f]{64}$/.test(hash)) return;
        const put = this.#codes.hit() && (await this.#hub().putCode(hash, this.#device));
        return this.#tell({ t: "code", hash, expires_in: put ? CODE_MS / 1000 : null });
      }
      case "auth_reply": {
        const { id, grant } = frame;
        if (grant !== null && !/^[0-9a-f]{32}$/.test(String(grant))) return;
        if (!this.#grants.decide(String(id), grant)) this.#tell({ t: "auth_gone", id: String(id) });
        return;
      }
      case "revoke":
        if (Array.isArray(frame.ids)) this.#revoke(frame.ids.map(String));
    }
  }

  // ---------- застосунок ----------

  #connect(request: Request, device: Uint8Array): Response {
    const client = clientHash(request)!;
    const { kv } = this.ctx.storage;
    const pinned = kv.get<Uint8Array>("device");
    // Двоє нових водночас: закріпить лише перший.
    if (pinned && !sameHash(pinned, device)) return fail(401, "unauthorized");
    if (!pinned) kv.put("device", device);
    const previous = kv.get<Uint8Array>("client");
    // Новий токен клієнта діє одразу, старий із цієї миті недійсний.
    if (!previous || !sameHash(previous, client)) kv.put("client", client);

    for (const old of this.ctx.getWebSockets()) {
      const { link } = old.deserializeAttachment() as { link: string };
      this.#drop(link);
      old.close(CLOSE_REPLACED, "replaced");
    }
    const pair = new WebSocketPair();
    this.ctx.acceptWebSocket(pair[1]);
    pair[1].serializeAttachment({ link: crypto.randomUUID() });
    return new Response(null, { status: 101, webSocket: pair[0] });
  }

  #socket(): { ws: WebSocket; link: string } | null {
    const ws = this.ctx.getWebSockets().find((s) => s.readyState === WebSocket.OPEN);
    return ws ? { ws, link: (ws.deserializeAttachment() as { link: string }).link } : null;
  }

  #send(link: string, frame: ToApp | Uint8Array): boolean {
    const socket = this.#socket();
    if (socket?.link !== link) return false;
    try {
      socket.ws.send(frame instanceof Uint8Array ? frame : JSON.stringify(frame));
      return true;
    } catch {
      return false;
    }
  }

  async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    const { link } = ws.deserializeAttachment() as { link: string };
    let frame: FromApp;
    try {
      if (typeof message !== "string") throw new Error();
      frame = JSON.parse(message) as FromApp;
      if (typeof frame !== "object" || frame === null) throw new Error();
    } catch {
      this.#hangUp(ws, link);
      return;
    }
    if (frame.t === "hello") {
      const text = JSON.stringify(frame.offline ?? {});
      if (text.length < 1_000_000 && this.ctx.storage.kv.get("offline") !== text) {
        this.ctx.storage.kv.put("offline", text);
      }
    }
    if (!("id" in frame) || typeof frame.id !== "number") {
      if (this.ctx.storage.kv.get("oauth") && this.#socket()?.link === link) await this.#onShared(frame);
      return;
    }
    const call = this.#calls.get(frame.id);
    const upload = this.#uploads.get(frame.id);
    if (call?.link === link) this.#onCall(frame, call);
    else if (upload?.link === link) this.#onUpload(frame, upload);
  }

  webSocketClose(ws: WebSocket, code: number): void {
    this.#drop((ws.deserializeAttachment() as { link: string }).link);
    // 1005, 1006 і 1015 лише описують обрив, надсилати їх не можна.
    if (code >= 1000 && code < 5000 && ![1004, 1005, 1006, 1015].includes(code)) ws.close(code);
    else ws.close();
  }

  webSocketError(ws: WebSocket): void {
    this.#drop((ws.deserializeAttachment() as { link: string }).link);
  }

  #hangUp(ws: WebSocket, link: string): void {
    this.#drop(link);
    ws.close(CLOSE_RETRY, "retry");
  }

  /** Підключення `link` зникло: усе, що від нього чекали, завершується помилкою. */
  #drop(link: string): void {
    for (const call of this.#calls.values()) {
      if (call.link !== link) continue;
      call.lost = true;
      call.ack.resolve("lost");
      call.head.resolve("lost");
      call.finish(LOST);
    }
    for (const upload of this.#uploads.values()) {
      if (upload.link === link) this.#failUpload(upload, OFFLINE_UPLOAD);
    }
  }

  #id(): number {
    this.#next = (this.#next + 1) >>> 0;
    return this.#next;
  }

  // ---------- MCP ----------

  async #mcp(request: Request, grant?: string): Promise<Response> {
    // Потоку без запиту й сесій на сервері немає: стан живе в застосунку.
    if (request.method !== "POST") return fail(405, "use POST", { allow: "POST" });
    if (!this.#requests.hit()) return fail(429, "too many requests");
    if (declaredLength(request) === undefined) return fail(400, "bad content-length");
    const body = await readText(request, LIMITS.requestBytes);
    if (body === null) return fail(413, "request is too large");
    const rpc = parseRpc(body);
    if (!rpc) {
      return Response.json(
        { jsonrpc: "2.0", id: null, error: { code: -32600, message: "expected one JSON-RPC request" } },
        { status: 400 },
      );
    }
    const refusal = await this.#spend({ requests: 1 });
    const notification = rpc.id === undefined;
    const busy = [...this.#calls.values()].filter((c) => c.notification === notification).length;
    if (busy >= (notification ? LIMITS.notifications : LIMITS.requests)) return fail(429, "too many concurrent requests");

    // Сесію видає релей лише для того, щоб скасування не зачепило однаковий номер іншого чату.
    const given = request.headers.get("mcp-session-id") ?? "";
    const session =
      rpc.method === "initialize" ? crypto.randomUUID() : /^[\x21-\x7e]{1,128}$/.test(given) ? given : "";
    const headers: Record<string, string> = { "cache-control": "no-store" };
    if (rpc.method === "initialize") headers["mcp-session-id"] = session;

    const version = request.headers.get("mcp-protocol-version");
    const unavailable = (why: string) => {
      if (rpc.id === undefined) return new Response(null, { status: 202 });
      const offline = JSON.parse(this.ctx.storage.kv.get<string>("offline") ?? "{}") as Record<string, unknown>;
      return Response.json(offlineReply(rpc, version, offline, why), { headers });
    };

    if (refusal) return unavailable(REFUSED[refusal]);
    const socket = this.#socket();
    if (!socket) return unavailable(OFFLINE);
    const id = this.#id();
    const started = Date.now();
    const call: Call = {
      link: socket.link,
      grant,
      notification,
      ack: new Signal(),
      head: new Signal(),
      early: [],
      bytes: 0,
      ended: false,
      lost: false,
      finish: () => {},
    };
    let cancelled = false;
    const release = () => {
      if (this.#calls.delete(id)) this.#took(started);
    };
    const cancel = () => {
      if (cancelled || call.ended) return;
      cancelled = true;
      this.#send(call.link, { t: "cancel", id });
      release();
    };
    this.#calls.set(id, call);
    request.signal.addEventListener("abort", () => {
      call.sink = undefined;
      call.finish();
      cancel();
    });
    const forwarded = [...request.headers].filter(([k]) => k.startsWith("mcp-") && k !== "mcp-session-id");
    if (!this.#send(call.link, { t: "req", id, session, headers: Object.fromEntries(forwarded), body, ...(grant && { grant }) })) {
      release();
      return unavailable(OFFLINE);
    }
    const ack = await call.ack.within(TIMES.ackMs);
    if (ack !== true) {
      release();
      // Сокет відкритий, а застосунок мовчить: сон комп’ютера чи обрив без FIN.
      if (ack === null && this.#socket()?.link === call.link) this.#hangUp(socket.ws, call.link);
      return unavailable(OFFLINE);
    }
    const head = await call.head.within(TIMES.headMs);
    if (head === "lost") {
      release();
      return unavailable(LOST);
    }
    if (rpc.id === undefined) {
      release();
      return new Response(null, { status: head?.status ?? 202 });
    }
    const { status, type } = head ?? { status: 200, type: "text/event-stream" };
    const sse = type.startsWith("text/event-stream");
    const body$ = this.#stream(call, rpc, version, sse, release, cancel);
    return new Response(body$, { status, headers: { ...headers, "content-type": type } });
  }

  #stream(
    call: Call,
    rpc: Rpc,
    version: string | null,
    sse: boolean,
    release: () => void,
    cancel: () => void,
  ): ReadableStream<Uint8Array> {
    let ping: ReturnType<typeof setInterval> | null = null;
    let deadline: ReturnType<typeof setTimeout> | null = null;
    const stop = () => {
      clearInterval(ping);
      clearTimeout(deadline);
    };
    return new ReadableStream<Uint8Array>({
      start: (sink) => {
        call.sink = sink;
        call.finish = (why) => {
          stop();
          release();
          if (call.sink !== sink) return;
          call.sink = undefined;
          try {
            if (why !== undefined && sse) {
              sink.enqueue(encoder.encode(`event: message\ndata: ${JSON.stringify(offlineReply(rpc, version, {}, why))}\n\n`));
            }
            sink.close();
          } catch {
            // Клієнт уже закрив потік: відповідати нікому.
          }
        };
        for (const text of call.early.splice(0)) this.#push(call, text);
        if (call.ended) return call.finish();
        if (call.lost) return call.finish(LOST);
        if (sse) {
          ping = setInterval(() => {
            if (this.#write(call, encoder.encode(": ping\n\n"))) return;
            stop();
            cancel();
          }, TIMES.pingMs);
        }
        deadline = setTimeout(() => {
          cancel();
          call.finish(TIMEOUT);
        }, TIMES.requestMs);
      },
      cancel: () => {
        // Claude скасував виклик або закрив з’єднання.
        call.sink = undefined;
        stop();
        cancel();
      },
    });
  }

  /** `false` — потік уже закрито: клієнт пішов, а подія про це ще не дійшла. */
  #write(call: Call, bytes: Uint8Array): boolean {
    try {
      call.sink?.enqueue(bytes);
      return call.sink !== undefined;
    } catch {
      call.sink = undefined;
      return false;
    }
  }

  #push(call: Call, text: string): void {
    const bytes = encoder.encode(text);
    call.bytes += bytes.byteLength;
    if (call.bytes > LIMITS.responseBytes) call.finish(TIMEOUT);
    else this.#write(call, bytes);
  }

  #onCall(frame: FromApp, call: Call): void {
    switch (frame.t) {
      case "ack":
        return call.ack.resolve(true);
      case "head":
        return call.head.resolve({ status: frame.status, type: frame.type });
      case "data":
        if (call.sink) this.#push(call, frame.text);
        else if (call.early.length < 64) call.early.push(frame.text);
        return;
      case "end":
        call.ended = true;
        call.finish();
        return;
    }
  }

  // ---------- файл моделі ----------

  async #upload(request: Request, key: string): Promise<Response> {
    if (request.method !== "PUT" && request.method !== "POST") return fail(405, "use PUT", { allow: "PUT, POST" });
    if (!/^[0-9a-f]{64}$/.test(key)) return fail(404, "not found");
    // Ідентифікатор пристрою не секрет. Вигаданий ключ не чіпає ні застосунку, ні меж справжніх передач.
    const client = this.ctx.storage.kv.get<Uint8Array>("client");
    if (!client || !(await sealed(key, client))) {
      return this.#badKeys.hit() ? fail(403, "bad upload address: call create_upload again") : fail(429, "too many failed attempts");
    }
    const size = declaredLength(request);
    if (size === undefined) return fail(400, "bad content-length");
    if (!this.#uploadRate.hit()) return fail(429, "too many uploads");
    const tooLarge = () => fail(413, `file is larger than ${LIMITS.uploadBytes / 1024 / 1024} MB`);
    if (size !== null && size > LIMITS.uploadBytes) return tooLarge();
    if (!request.body || size === 0) return fail(400, "empty body");

    const refusal = await this.#spend({ uploads: 1, mb: Math.ceil((size ?? LIMITS.uploadBytes) / MB) });
    if (refusal) return refuse(refusal);
    if (this.#uploads.size >= LIMITS.uploads) return fail(429, "another upload is running");
    const socket = this.#socket();
    if (!socket) return fail(OFFLINE_UPLOAD.status, OFFLINE_UPLOAD.error);
    const { link } = socket;
    const id = this.#id();
    const upload: Upload = { link, ready: new Signal(), done: new Signal(), acked: 0, moved: new Signal() };
    this.#uploads.set(id, upload);
    let finished = false;
    try {
      // Ключ перевіряє застосунок і лише раз; до його згоди з тіла нічого не читаємо.
      if (!this.#send(link, { t: "up_begin", id, key, size })) return fail(OFFLINE_UPLOAD.status, OFFLINE_UPLOAD.error);
      const ready = await upload.ready.within(TIMES.ackMs);
      if (ready === null) return fail(504, "Slicenv does not answer");
      if (ready !== true) return fail(ready.status, ready.error);

      const reader = request.body.getReader({ mode: "byob" });
      let sent = 0;
      for (;;) {
        const read = new Signal<ReadableStreamReadResult<Uint8Array> | "broken">();
        reader
          .readAtLeast(LIMITS.chunkBytes, new Uint8Array(LIMITS.chunkBytes))
          .then(read.resolve, () => read.resolve("broken"));
        const chunk = await read.within(TIMES.uploadIdleMs);
        if (chunk === null) return fail(408, "upload stalled");
        if (chunk === "broken") return fail(400, "upload was interrupted");
        const data = chunk.value;
        if (data && data.byteLength > 0) {
          sent += data.byteLength;
          if (sent > LIMITS.uploadBytes) return tooLarge();
          const frame = new Uint8Array(4 + data.byteLength);
          new DataView(frame.buffer).setUint32(0, id, true);
          frame.set(data, 4);
          if (!this.#send(link, frame)) return fail(OFFLINE_UPLOAD.status, OFFLINE_UPLOAD.error);
        }
        // Наступний шматок читаємо, лише коли він уміститься у вікно: далі протитиск іде в TCP до curl.
        while (!upload.failure && sent - upload.acked > LIMITS.windowBytes - LIMITS.chunkBytes) {
          upload.moved = new Signal();
          if ((await upload.moved.within(TIMES.uploadIdleMs)) === null) return fail(504, "Slicenv does not answer");
        }
        if (upload.failure) return fail(upload.failure.status, upload.failure.error);
        if (chunk.done) break;
      }
      this.#send(link, { t: "up_end", id });
      const done = await upload.done.within(TIMES.uploadFinishMs);
      if (done === null) return fail(504, "Slicenv does not answer");
      finished = true;
      if (done instanceof UploadFailure) return fail(done.status, done.error);
      return Response.json(done, { headers: { "cache-control": "no-store" } });
    } finally {
      this.#uploads.delete(id);
      if (!finished) this.#send(link, { t: "up_abort", id });
    }
  }

  #failUpload(upload: Upload, failure: UploadFailure): void {
    upload.failure = failure;
    upload.ready.resolve(failure);
    upload.done.resolve(failure);
    upload.moved.resolve();
  }

  #onUpload(frame: FromApp, upload: Upload): void {
    switch (frame.t) {
      case "up_ready":
        return upload.ready.resolve(true);
      case "up_ack":
        upload.acked = Math.max(upload.acked, frame.bytes);
        return upload.moved.resolve();
      case "up_done":
        return upload.done.resolve(frame.result);
      case "up_fail":
        return this.#failUpload(upload, new UploadFailure(frame.status, frame.error));
    }
  }
}
