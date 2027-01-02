//! Вихідний зв’язок із воркером: чат claude.ai → воркер → WebSocket → [`RemoteServer`].
//!
//! Застосунок сам підключається до воркера, портів назовні не відкриває. Запит MCP приходить
//! кадром `req`, виконується тут через той самий `rmcp`, що й локальний HTTP, і відповідь іде назад
//! шматками. Кадри — у `relay/src/protocol.ts`, схема й загрози — docs/RELAY.md.

use std::{
    collections::HashMap,
    net::IpAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use axum::{
    body::Body,
    http::{Request, header},
};
use futures_util::{SinkExt as _, StreamExt as _};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::{
    sync::mpsc,
    task::{AbortHandle, JoinSet},
};
use tokio_tungstenite::{
    Connector,
    tungstenite::{
        self, Message,
        client::IntoClientRequest as _,
        protocol::{WebSocketConfig, frame::coding::CloseCode},
    },
};
use tokio_util::sync::CancellationToken;

use crate::{
    host::Host,
    oauth::{AccessRequest, Account, AccountComputer, Computer, HomeName},
    remote::{Editing, Remote, RemoteServer, RunsOn},
    uploads::{Incoming, random_hex},
};

const PROTOCOL: &str = "1";
const CLOSE_REPLACED: u16 = 4001;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Пінг WebSocket воркер обробляє сам, не будячи Durable Object (і безплатно).
const PING: Duration = Duration::from_secs(30);
/// Стільки тиші (жодного pong) означає обрив без FIN.
const SILENCE: Duration = Duration::from_secs(75);
/// Скільки одне повідомлення може йти в сокет. При мовчазному обриві запис стоїть, доки ядро не
/// здасться (хвилини), а повідомлення до 2 МБ за цей час пройде й на 0.3 Мбіт/с.
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);
const TIMING: Timing = Timing {
    backoff: (Duration::from_secs(1), Duration::from_secs(60)),
    ping: PING,
    silence: SILENCE,
    write: WRITE_TIMEOUT,
};
/// Спільний сервер призупинено чи вичерпано денну межу: частіше питати немає сенсу.
const REFUSED_PAUSE: Duration = Duration::from_secs(10 * 60);
const MAX_MESSAGE: usize = 2 * 1024 * 1024;
const MAX_REQUESTS: usize = 16;
const MAX_UPLOADS: usize = 4;

#[derive(Clone, Copy)]
struct Timing {
    backoff: (Duration, Duration),
    ping: Duration,
    silence: Duration,
    write: Duration,
}

// ---------- адреса й секрети ----------

/// Адреса воркера: `wss://…`, а `ws://` — лише для цієї машини (локальна перевірка).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address(url::Url);

impl Address {
    /// Приймає також `https://…`, `http://127.0.0.1…` і голе ім’я сервера.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        ensure!(!text.is_empty(), "вкажіть адресу воркера");
        let text = match text.split_once("://") {
            Some(("https", rest)) => format!("wss://{rest}"),
            Some(("http", rest)) => format!("ws://{rest}"),
            Some(_) => text.to_owned(),
            None => format!("wss://{text}"),
        };
        let url = url::Url::parse(&text).context("некоректна адреса воркера")?;
        ensure!(
            matches!(url.scheme(), "ws" | "wss") && url.host().is_some(),
            "некоректна адреса воркера"
        );
        ensure!(
            url.path() == "/" && url.query().is_none() && url.fragment().is_none()
                && url.username().is_empty() && url.password().is_none(),
            "адреса воркера — лише сервер, без шляху й пароля"
        );
        let address = Self(url);
        ensure!(
            address.0.scheme() == "wss" || address.is_local(),
            "без шифрування (ws://) можна лише до 127.0.0.1: вкажіть wss://"
        );
        Ok(address)
    }

    pub fn is_local(&self) -> bool {
        match self.0.host() {
            Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
            Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
            Some(url::Host::Domain(name)) => name == "localhost",
            None => false,
        }
    }

    pub(crate) fn origin(&self) -> String {
        self.0.as_str().trim_end_matches('/').to_owned()
    }

    /// Адреса, яку вставляють у Claude: одна для всіх, пристрій називає токен OAuth.
    pub fn connector_url(&self) -> String {
        format!("{}/mcp", self.http())
    }

    fn http(&self) -> String {
        // `ws` → `http`, `wss` → `https`.
        self.origin().replacen("ws", "http", 1)
    }
}

/// Секрети зв’язку, файл 0600. Адреса — частина файлу: іншому воркеру старих секретів не показуємо.
#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    relay: String,
    /// Ідентифікатор в адресі; не секрет.
    device_id: String,
    device_secret: String,
    /// Токен для claude.ai (`Authorization: Bearer …`). Воркер знає лише його хеш.
    pub client_token: String,
}

impl Credentials {
    pub fn load_or_create(path: &Path, address: &Address) -> Result<Self> {
        let read = |bytes: &[u8]| serde_json::from_slice::<Self>(bytes).ok().filter(Self::is_valid);
        let saved = match std::fs::read(path) {
            Ok(bytes) => read(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            // Файл є, але зараз не читається: нові секрети мовчки від’єднали б чат.
            Err(e) => return Err(e.into()),
        };
        if let Some(saved) = saved.filter(|c| c.relay == address.origin()) {
            paths::fs_mode::set_mode(path, 0o600)?;
            return Ok(saved);
        }
        paths::atomic::keep_unreadable(path, |bytes| read(bytes).is_some())?;
        let new = Self {
            relay: address.origin(),
            device_id: random_hex::<16>()?,
            device_secret: random_hex::<32>()?,
            client_token: random_hex::<32>()?,
        };
        new.save(path)?;
        Ok(new)
    }

    pub(crate) fn shared(relay: String, device_id: String, device_secret: String, client_token: String) -> Self {
        Self { relay, device_id, device_secret, client_token }
    }

    /// Новий токен клієнта; старий недійсний, щойно застосунок підключиться з новим.
    pub fn regenerate_token(&mut self, path: &Path) -> Result<()> {
        self.client_token = random_hex::<32>()?;
        self.save(path)
    }

    fn is_valid(&self) -> bool {
        let hex = |s: &str, len| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit());
        hex(&self.device_id, 32) && hex(&self.device_secret, 64) && hex(&self.client_token, 64)
    }

    fn save(&self, path: &Path) -> Result<()> {
        let parent = path.parent().context("немає каталогу конфігурації")?;
        std::fs::create_dir_all(parent)?;
        Ok(paths::atomic::write_private(path, &serde_json::to_vec_pretty(self)?)?)
    }

    /// Ідентифікатор в адресі конектора; не секрет.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Адреса конектора для claude.ai.
    pub fn mcp_url(&self) -> String {
        format!("{}/mcp/{}", self.relay.replacen("ws", "http", 1), self.device_id)
    }
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials(…)")
    }
}

// ---------- стан ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    Connected,
    /// Зв’язку немає, наступна спроба за `after`.
    /// `refused` — сервер відповів, але зараз нікого не приймає: призупинено чи вичерпано межу.
    Retrying { error: String, after: Duration, refused: bool },
    /// Повторювати немає сенсу: потрібна дія людини.
    Stopped(String),
}

pub struct Relay {
    state: Arc<Mutex<State>>,
    cancel: CancellationToken,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Relay {
    pub fn state(&self) -> State {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Service = StreamableHttpService<RemoteServer, LocalSessionManager>;

struct Link {
    address: Address,
    credentials: Credentials,
    remote: Arc<Remote>,
    /// Той самий набір інструментів без права редагувати й з ним.
    view: Service,
    edit: Service,
    /// Власний воркер: чи може чат редагувати. На спільному сервері це вирішує кожен дозвіл.
    allow_edit: bool,
    cancel: CancellationToken,
    timing: Timing,
    /// Спільний сервер: дозволи OAuth замість токена клієнта.
    account: Option<Arc<Account>>,
}

/// Тримає зв’язок у власному потоці. `changed` кличеться після кожної зміни стану.
/// `cache` — тека для завантажених файлів.
pub fn start(
    address: Address,
    credentials: Credentials,
    allow_edit: bool,
    host: Arc<dyn Host>,
    cache: &Path,
    changed: impl Fn() + Send + Sync + 'static,
) -> Result<Relay> {
    start_with(address, credentials, None, allow_edit, host, cache, TIMING, changed)
}

/// Те саме для спільного сервера: доступ і право редагувати дають дозволи з `account`, а не токен
/// клієнта.
pub fn start_shared(
    address: Address,
    account: Arc<Account>,
    host: Arc<dyn Host>,
    cache: &Path,
    changed: impl Fn() + Send + Sync + 'static,
) -> Result<Relay> {
    start_with(address, account.credentials(), Some(account), false, host, cache, TIMING, changed)
}

#[allow(clippy::too_many_arguments)]
fn start_with(
    address: Address,
    credentials: Credentials,
    account: Option<Arc<Account>>,
    allow_edit: bool,
    host: Arc<dyn Host>,
    cache: &Path,
    timing: Timing,
    changed: impl Fn() + Send + Sync + 'static,
) -> Result<Relay> {
    if !address.is_local() {
        paths::offline::ensure_online()?;
    }
    let upload_base = format!("{}/u/{}/", address.http(), credentials.device_id);
    let remote = Arc::new(Remote::new(host, cache, upload_base, sha256(&credentials.client_token))?);
    let cancel = CancellationToken::new();
    let mut config = StreamableHttpServerConfig::default();
    // Без сесій: кожен запит самодостатній, тож перезапуск застосунку чату не заважає.
    config.legacy_session_mode = false;
    config.json_response = false;
    // Тишу заповнює воркер.
    config.sse_keep_alive = None;
    config.cancellation_token = cancel.clone();
    let service = |allow_edit: bool| {
        let remote = remote.clone();
        StreamableHttpService::new(move || Ok(RemoteServer::new(remote.clone(), allow_edit)), Default::default(), config.clone())
    };
    let (view, edit) = (service(false), service(true));
    let state = Arc::new(Mutex::new(State::Connecting));
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let changed: Arc<dyn Fn() + Send + Sync> = Arc::new(changed);
    if let Some(account) = &account {
        account.on_change(changed.clone());
    }
    let link = Link { address, credentials, remote, view, edit, allow_edit, cancel: cancel.clone(), timing, account };
    let set = {
        let state = state.clone();
        move |next: State| {
            *state.lock().unwrap_or_else(|e| e.into_inner()) = next;
            changed();
        }
    };
    let thread = std::thread::Builder::new().name("mcp-relay".into()).spawn(move || {
        runtime.block_on(link.run(&set));
        runtime.shutdown_background();
    })?;
    Ok(Relay { state, cancel, thread: Some(thread) })
}

/// Чим закінчилось підключення.
enum Ended {
    Cancelled,
    /// Повторити.
    Lost(String),
    /// Сервер просить зачекати: повторити нескоро.
    Refused(String),
    /// Не повторювати.
    Fatal(String),
}

impl Link {
    /// Сервер інструментів для запиту з дозволом `grant`; `None` — такого дозволу немає.
    fn service(&self, grant: Option<&str>) -> Option<&Service> {
        let edit = match &self.account {
            Some(account) => account.access(grant)?,
            None => self.allow_edit,
        };
        Some(if edit { &self.edit } else { &self.view })
    }

    async fn run(self, set: &impl Fn(State)) {
        let tls = tls_config();
        let backoff = self.timing.backoff;
        let mut delay = backoff.0;
        loop {
            set(State::Connecting);
            let mut connected = None;
            let ended = tokio::select! {
                _ = self.cancel.cancelled() => Ended::Cancelled,
                ended = self.session(tls.clone(), || { connected = Some(Instant::now()); set(State::Connected) }) => ended,
            };
            if let Some(account) = &self.account {
                account.disconnected();
            }
            let refused = matches!(ended, Ended::Refused(_));
            let error = match ended {
                Ended::Cancelled => return,
                Ended::Fatal(error) => return set(State::Stopped(error)),
                Ended::Refused(error) => {
                    delay = REFUSED_PAUSE;
                    error
                }
                Ended::Lost(error) => error,
            };
            // Короткі підключення паузи не скидають: інакше воркер, що одразу рве зв’язок, — це цикл.
            if connected.is_some_and(|at| at.elapsed() > backoff.1) {
                delay = backoff.0;
            }
            let after = delay.mul_f64(0.75 + 0.5 * random_unit());
            delay = (delay * 2).min(backoff.1);
            set(State::Retrying { error, after, refused });
            tokio::select! {
                _ = self.cancel.cancelled() => return,
                _ = tokio::time::sleep(after) => {}
            }
        }
    }

    fn request(&self) -> Result<tungstenite::handshake::client::Request> {
        let c = &self.credentials;
        let mut request = format!("{}/device/{}", self.address.origin(), c.device_id).into_client_request()?;
        let headers = request.headers_mut();
        let mut secret: tungstenite::http::HeaderValue = format!("Bearer {}", c.device_secret).parse()?;
        secret.set_sensitive(true);
        headers.insert("authorization", secret);
        headers.insert("x-slicenv-protocol", PROTOCOL.parse()?);
        headers.insert("x-slicenv-client-hash", sha256_hex(&c.client_token).parse()?);
        if self.account.is_some() {
            headers.insert("x-slicenv-mode", "oauth".parse()?);
        }
        Ok(request)
    }

    /// Обробка кадру теж пише в чергу. Повна вона не довше, ніж триває мовчазний обрив.
    async fn in_time(&self, work: impl Future<Output = ()>) -> bool {
        tokio::time::timeout(self.timing.silence, work).await.is_ok()
    }

    async fn session(&self, tls: Arc<rustls::ClientConfig>, connected: impl FnOnce()) -> Ended {
        let request = match self.request() {
            Ok(request) => request,
            Err(err) => return Ended::Fatal(format!("{err:#}")),
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let connector = Some(Connector::Rustls(tls));
        let connect = tokio_tungstenite::connect_async_tls_with_config(request, Some(config), true, connector);
        let socket = match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
            Ok(Ok((socket, _))) => socket,
            Ok(Err(err)) if self.account.is_some() => return refused_by_shared(err),
            Ok(Err(err)) => return refused(err),
            Err(_) => return Ended::Lost(self.account.as_ref().map_or("воркер не відповідає", |_| NO_SERVER).into()),
        };
        let (mut sink, mut stream) = socket.split();
        // Обмежений канал: повільна мережа гальмує відповіді, а не з’їдає пам’ять.
        let (out, mut queue) = mpsc::channel::<Message>(64);
        let mut session = Session { link: self, out, tasks: JoinSet::new(), calls: HashMap::new(), uploads: HashMap::new() };
        let writer = async {
            while let Some(message) = queue.recv().await {
                // Без межі тут зупинилося б усе: черга заповнюється, а за нею чекає й читач.
                if !matches!(tokio::time::timeout(self.timing.write, sink.send(message)).await, Ok(Ok(()))) {
                    return;
                }
            }
        };
        let (orders, mut asked) = mpsc::unbounded_channel();
        let reader = async {
            if let Some(account) = &self.account {
                account.connected(orders);
            }
            connected();
            session.hello().await;
            // Лише після `hello`: з нього сервер знає, що застосунок уміє кілька комп’ютерів.
            if let Some(account) = &self.account {
                account.repeat_removals();
            }
            let mut ping = tokio::time::interval(self.timing.ping);
            let mut heard = Instant::now();
            loop {
                let message = tokio::select! {
                    message = stream.next() => message,
                    // Без спільного сервера канал закрито, і ця гілка мовчить.
                    Some(order) = asked.recv() => {
                        if !self.in_time(session.send(order)).await {
                            return Ended::Lost("зв’язок обірвався".into());
                        }
                        continue;
                    }
                    _ = ping.tick() => {
                        if heard.elapsed() > self.timing.silence {
                            return Ended::Lost("зв’язок обірвався".into());
                        }
                        // Повна черга — запис і так іде, а чекати на неї не можна: тоді
                        // тиші нікому було б помітити.
                        let _ = session.out.try_send(Message::Ping(Default::default()));
                        continue;
                    }
                };
                heard = Instant::now();
                match message {
                    Some(Ok(Message::Text(text))) => match serde_json::from_str(&text) {
                        Ok(frame) => {
                            if !self.in_time(session.frame(frame)).await {
                                return Ended::Lost("зв’язок обірвався".into());
                            }
                        }
                        Err(_) => return Ended::Lost("незрозуміла відповідь воркера".into()),
                    },
                    Some(Ok(Message::Binary(bytes))) => {
                        if !self.in_time(session.chunk(&bytes)).await {
                            return Ended::Lost("зв’язок обірвався".into());
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        return match frame.map(|f| f.code) {
                            Some(CloseCode::Library(CLOSE_REPLACED)) => Ended::Fatal(
                                "підключилося інше вікно Slicenv із цими самими налаштуваннями".into(),
                            ),
                            _ => Ended::Lost("воркер закрив з’єднання".into()),
                        };
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => return Ended::Lost("зв’язок обірвався".into()),
                }
            }
        };
        tokio::select! {
            ended = reader => ended,
            _ = writer => Ended::Lost("зв’язок обірвався".into()),
        }
    }
}

const NO_SERVER: &str = "сервер Slicenv не відповідає";

/// Те саме від спільного сервера: людина ним не керує, тож лише що сталося й коли минеться.
fn refused_by_shared(err: tungstenite::Error) -> Ended {
    let tungstenite::Error::Http(response) = err else { return Ended::Lost(NO_SERVER.into()) };
    match (response.headers().get("x-slicenv-reason").and_then(|v| v.to_str().ok()), response.status().as_u16()) {
        (Some("paused"), _) => Ended::Refused("сервер Slicenv тимчасово вимкнено".into()),
        (Some("busy"), _) => Ended::Refused("сервер Slicenv вичерпав денну межу запитів".into()),
        (Some("device-limit"), _) => {
            Ended::Refused("денну межу запитів для цього комп’ютера вичерпано, вона оновиться о 00:00 UTC".into())
        }
        // Воркер, що ще не знає OAuth, не приймає пристрою або версія протоколу інша.
        (_, 401 | 403 | 404 | 409 | 426) => Ended::Fatal("сервер Slicenv не приймає цю версію програми, її потрібно оновити".into()),
        _ => Ended::Lost(NO_SERVER.into()),
    }
}

/// Відмова під час підключення: 4xx сама не мине, решта — тимчасова.
fn refused(err: tungstenite::Error) -> Ended {
    match err {
        tungstenite::Error::Http(response) => match response.status().as_u16() {
            401 => Ended::Fatal("воркер не приймає секрет цього пристрою".into()),
            403 => Ended::Fatal("воркер не дозволяє цей пристрій (ALLOWED_DEVICES)".into()),
            404 | 426 => Ended::Fatal("за цією адресою немає воркера Slicenv".into()),
            409 => Ended::Fatal("версії Slicenv і воркера не сумісні: оновіть їх".into()),
            code => Ended::Lost(format!("воркер відповів HTTP {code}")),
        },
        tungstenite::Error::Tls(_) => Ended::Lost("помилка TLS: сертифікат воркера не прийнято".into()),
        tungstenite::Error::Io(_) => Ended::Lost("воркер недоступний: перевірте адресу й інтернет".into()),
        _ => Ended::Lost("немає з’єднання з воркером".into()),
    }
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring підтримує TLS 1.2 і 1.3")
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

fn sha256(text: &str) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(text).into()
}

pub(crate) fn sha256_hex(text: &str) -> String {
    sha256(text).iter().map(|b| format!("{b:02x}")).collect()
}

fn random_unit() -> f64 {
    let mut byte = [0u8; 1];
    let _ = getrandom::fill(&mut byte);
    f64::from(byte[0]) / 255.0
}

// ---------- кадри ----------

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Frame {
    Req {
        id: u32,
        session: String,
        headers: HashMap<String, String>,
        body: String,
        /// Дозвіл OAuth, від якого йде запит (спільний сервер).
        grant: Option<String>,
        /// Назва цього комп’ютера, коли в конекторі їх кілька.
        computer: Option<String>,
    },
    Cancel {
        id: u32,
    },
    UpBegin {
        id: u32,
        key: String,
        size: Option<u64>,
    },
    UpEnd {
        id: u32,
    },
    UpAbort {
        id: u32,
    },
    /// Відповідь на код для входу; без `expires_in` — сервер його не взяв.
    Code {
        hash: String,
        expires_in: Option<u64>,
    },
    AuthRequest {
        id: String,
        client: String,
        host: String,
        redirect: String,
        country: String,
        number: u32,
        expires_in: u64,
    },
    AuthGone {
        id: String,
    },
    Grants {
        ids: Vec<String>,
    },
    /// Claude, підключений до комп’ютера `name`, просить доступ до цього.
    JoinRequest {
        id: String,
        name: String,
        number: u32,
        expires_in: u64,
    },
    Computers {
        name: String,
        members: Vec<Computer>,
        homes: Vec<HomeName>,
    },
    /// Сервер уміє вхід через Google: після `hello` і у відповідь на дії з акаунтом.
    Account {
        signed_in: bool,
        computers: Option<Vec<AccountComputer>>,
    },
    AccountLogin {
        state: String,
        login: String,
    },
    AccountFailed {
        act: String,
        why: String,
    },
    AccountAdded {
        grant: String,
        why: Option<String>,
    },
    AccountChanged,
    /// Новіший воркер: невідомий кадр не привід рвати зв’язок.
    #[serde(other)]
    Unknown,
}

struct Call {
    abort: AbortHandle,
    /// Сесія чату й номер JSON-RPC: за ними приходить `notifications/cancelled`.
    rpc: Option<(String, Value)>,
}

struct Session<'a> {
    link: &'a Link,
    out: mpsc::Sender<Message>,
    /// Кинули разом із підключенням — усі запити зупиняються, а з ними й рушій.
    tasks: JoinSet<()>,
    calls: HashMap<u32, Call>,
    uploads: HashMap<u32, Incoming>,
}

fn text(value: Value) -> Message {
    Message::text(value.to_string())
}

impl Session<'_> {
    async fn send(&self, value: Value) {
        let _ = self.out.send(text(value)).await;
    }

    /// Готові відповіді, які воркер дає, поки застосунку немає: конектор лишається з інструментами.
    async fn hello(&self) {
        // Ці відповіді — для всіх чатів одразу. Кому редагувати не можна, той дізнається з відмови.
        let service = if self.link.account.is_some() || self.link.allow_edit { &self.link.edit } else { &self.link.view };
        let mut offline = Map::new();
        for (method, version, params) in [
            ("initialize", None, json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "relay", "version": "1"}})),
            ("tools/list", None, json!({})),
            ("server/discover", Some("2026-07-28"), json!({"_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
            }})),
        ] {
            let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
            let headers = version.map(|v| [("mcp-protocol-version", v), ("mcp-method", method)]);
            let request = mcp_request(headers.into_iter().flatten(), body);
            let response = service.handle(request).await;
            let Ok(bytes) = axum::body::to_bytes(Body::new(response.into_body()), MAX_MESSAGE).await else { continue };
            let result = String::from_utf8_lossy(&bytes)
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("data:").unwrap_or(l).trim()).ok())
                .find_map(|mut v| v.get_mut("result").map(Value::take));
            if let Some(mut result) = result {
                if self.link.account.is_some() && result.get("instructions").is_some() {
                    result["instructions"] = crate::remote::instructions(Editing::PerChat).into();
                }
                offline.insert(method.into(), result);
            }
        }
        let mut hello = json!({"t": "hello", "offline": offline});
        if let Some(account) = &self.link.account {
            hello["computers"] = true.into();
            hello["account"] = true.into();
            hello["name"] = account.name().into();
        }
        self.send(hello).await;
    }

    async fn frame(&mut self, frame: Frame) {
        while self.tasks.try_join_next().is_some() {}
        self.calls.retain(|_, c| !c.abort.is_finished());
        match frame {
            Frame::Req { id, session, headers, body, grant, computer } => match self.link.service(grant.as_deref()).cloned() {
                Some(service) => self.request(service, id, session, headers, body, computer).await,
                None => {
                    // Сервер помилився або ще не знає, що цей дозвіл відключено.
                    self.send(json!({"t": "ack", "id": id})).await;
                    self.send(json!({"t": "head", "id": id, "status": 403, "type": "text/plain"})).await;
                    self.send(json!({"t": "end", "id": id})).await;
                }
            },
            Frame::Cancel { id } => self.stop(id),
            Frame::UpBegin { id, key, size } => {
                let uploads = &self.link.remote.uploads;
                let begun = if self.uploads.len() < MAX_UPLOADS {
                    uploads.begin(&key, size)
                } else {
                    Err(anyhow::anyhow!("too many uploads at the same time: wait for one to finish"))
                };
                match begun {
                    Ok(incoming) => {
                        self.uploads.insert(id, incoming);
                        self.send(json!({"t": "up_ready", "id": id})).await;
                    }
                    Err(err) => self.refuse(id, 403, &err).await,
                }
            }
            Frame::UpEnd { id } => {
                let Some(incoming) = self.uploads.remove(&id) else { return };
                let (remote, out) = (self.link.remote.clone(), self.out.clone());
                // Перевірка формату читає весь файл: не в потоці зв’язку.
                self.tasks.spawn(async move {
                    let size = incoming.written;
                    let stored = tokio::task::spawn_blocking(move || remote.uploads.finish(incoming)).await;
                    let reply = match stored.unwrap_or_else(|_| Err(anyhow::anyhow!("checking the file failed: send it again"))) {
                        Ok((upload_id, format)) => json!({"t": "up_done", "id": id, "result": {
                            "upload_id": upload_id, "format": format, "size_bytes": size,
                            "next": "add_model / replace_model",
                        }}),
                        Err(err) => failure(id, 422, &err),
                    };
                    let _ = out.send(text(reply)).await;
                });
            }
            Frame::UpAbort { id } => {
                self.uploads.remove(&id);
            }
            Frame::Code { hash, expires_in } => self.account(|a| a.code_reply(&hash, expires_in)),
            Frame::AuthRequest { id, client, host, redirect, country, number, expires_in } => {
                let until = Instant::now() + Duration::from_secs(expires_in.min(3600));
                self.account(|a| a.asked(AccessRequest { id, client, host, redirect, country, number, until, computer: None }));
            }
            Frame::JoinRequest { id, name, number, expires_in } => {
                let until = Instant::now() + Duration::from_secs(expires_in.min(3600));
                let (host, redirect, country) = Default::default();
                let client = "Claude".to_owned();
                self.account(|a| a.asked(AccessRequest { id, client, host, redirect, country, number, until, computer: Some(name) }));
            }
            Frame::Computers { name, members, homes } => self.account(|a| a.listed(&name, members, &homes)),
            Frame::AuthGone { id } => self.account(|a| a.gone(&id)),
            Frame::Grants { ids } => self.account(|a| a.synced(&ids)),
            Frame::Account { signed_in, computers } => self.account(|a| a.account_state(signed_in, computers)),
            Frame::AccountLogin { state, login } => self.account(|a| a.account_login(&state, &login)),
            Frame::AccountFailed { act, why } => self.account(|a| a.account_failed(&act, &why)),
            Frame::AccountAdded { grant, why } => self.account(|a| a.account_added(&grant, why.as_deref())),
            Frame::AccountChanged => self.account(|a| a.account_changed()),
            Frame::Unknown => {}
        }
    }

    fn account(&self, act: impl FnOnce(&Account)) {
        if let Some(account) = &self.link.account {
            act(account);
        }
    }

    /// Шматок файлу: 4 байти номера передачі й дані. Підтвердження — після запису на диск.
    async fn chunk(&mut self, bytes: &[u8]) {
        let Some((id, data)) = bytes.split_first_chunk::<4>() else { return };
        let id = u32::from_le_bytes(*id);
        let Some(incoming) = self.uploads.get_mut(&id) else { return };
        match incoming.write(data) {
            Ok(()) => {
                let written = incoming.written;
                self.send(json!({"t": "up_ack", "id": id, "bytes": written})).await;
            }
            Err(err) => {
                self.uploads.remove(&id);
                self.refuse(id, 413, &err).await;
            }
        }
    }

    async fn refuse(&self, id: u32, status: u16, err: &anyhow::Error) {
        self.send(failure(id, status, err)).await;
    }

    fn stop(&mut self, id: u32) {
        if let Some(call) = self.calls.remove(&id) {
            // Кинута відповідь зупиняє обробник rmcp, а той — рушій.
            call.abort.abort();
        }
    }

    async fn request(
        &mut self,
        service: Service,
        id: u32,
        session: String,
        headers: HashMap<String, String>,
        body: String,
        computer: Option<String>,
    ) {
        self.send(json!({"t": "ack", "id": id})).await;
        let rpc: Value = serde_json::from_str(&body).unwrap_or_default();
        if rpc["method"] == "notifications/cancelled" {
            let target = &rpc["params"]["requestId"];
            // Без сесії номер запиту не каже, чий він: чужого чату не чіпаємо.
            let found = self.calls.iter().find_map(|(id, c)| {
                let (s, rpc_id) = c.rpc.as_ref()?;
                (!s.is_empty() && *s == session && rpc_id == target).then_some(*id)
            });
            if let Some(found) = found {
                self.stop(found);
                self.send(json!({"t": "end", "id": found})).await;
            }
        }
        if self.calls.len() >= MAX_REQUESTS {
            self.send(json!({"t": "head", "id": id, "status": 429, "type": "text/plain"})).await;
            return self.send(json!({"t": "end", "id": id})).await;
        }
        let out = self.out.clone();
        let abort = self.tasks.spawn(async move {
            let headers = headers.iter().filter(|(k, _)| k.starts_with("mcp-")).map(|(k, v)| (k.as_str(), v.as_str()));
            let mut request = mcp_request(headers, body);
            if let Some(name) = computer {
                request.extensions_mut().insert(RunsOn(name));
            }
            let response = service.handle(request).await;
            let kind = response.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("text/plain");
            let head = json!({"t": "head", "id": id, "status": response.status().as_u16(), "type": kind});
            let mut open = out.send(text(head)).await.is_ok();
            let mut stream = Body::new(response.into_body()).into_data_stream();
            while open && let Some(Ok(bytes)) = stream.next().await {
                // rmcp віддає подію SSE цілою, тож UTF-8 на межі шматка не рветься.
                let data = json!({"t": "data", "id": id, "text": String::from_utf8_lossy(&bytes)});
                open = out.send(text(data)).await.is_ok();
            }
            let _ = out.send(text(json!({"t": "end", "id": id}))).await;
        });
        let rpc = rpc.get("id").map(|i| (session, i.clone()));
        self.calls.insert(id, Call { abort, rpc });
    }
}

fn failure(id: u32, status: u16, err: &anyhow::Error) -> Value {
    json!({"t": "up_fail", "id": id, "status": status, "error": crate::remote::scrub(&format!("{err:#}"))})
}

fn mcp_request<'a>(headers: impl IntoIterator<Item = (&'a str, &'a str)>, body: String) -> Request<Body> {
    let mut builder = Request::post("/mcp")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    // Некоректний заголовок — як порожній запит: rmcp відповість помилкою протоколу.
    builder.body(Body::from(body)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_and_base64_match_known_values() {
        use base64::Engine as _;
        let sha = |text| sha256_hex(text);
        assert_eq!(sha(""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let base64 = &base64::engine::general_purpose::STANDARD;
        for (plain, encoded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64.encode(plain), encoded);
            assert_eq!(base64.decode(encoded).unwrap(), plain.as_bytes());
        }
        // Без доповнення й зі сторонніми символами — помилка, як і раніше.
        assert!(base64.decode("Zg").is_err() && base64.decode("Zm9v YmFy").is_err());
    }

    #[test]
    fn only_encrypted_addresses_leave_this_machine() {
        for (text, origin) in [
            ("https://relay.example.workers.dev/", "wss://relay.example.workers.dev"),
            ("relay.example.com", "wss://relay.example.com"),
            ("ws://127.0.0.1:8787", "ws://127.0.0.1:8787"),
            ("http://localhost:8787/", "ws://localhost:8787"),
            ("ws://[::1]:8787", "ws://[::1]:8787"),
        ] {
            assert_eq!(Address::parse(text).unwrap().origin(), origin);
        }
        for text in [
            "", "ws://relay.example.com", "http://192.168.1.5", "ws://127.0.0.1.evil.test", "wss://u:p@e.com",
            "wss://e.com/mcp", "wss://e.com?token=1", "ftp://e.com", "wss://",
        ] {
            assert!(Address::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn credentials_are_private_and_bound_to_the_relay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp-relay.json");
        let a = Address::parse("wss://a.example").unwrap();
        let mut first = Credentials::load_or_create(&path, &a).unwrap();
        #[cfg(unix)]
        assert_eq!(paths::fs_mode::mode(&std::fs::metadata(&path).unwrap()), Some(0o600));
        let again = Credentials::load_or_create(&path, &a).unwrap();
        assert_eq!((&again.device_secret, &again.client_token), (&first.device_secret, &first.client_token));
        assert_eq!(again.mcp_url(), format!("https://a.example/mcp/{}", first.device_id));
        assert!(!format!("{first:?}").contains(&first.client_token));
        // Новий токен — той самий пристрій; інший воркер старих секретів не бачить.
        let old = first.client_token.clone();
        first.regenerate_token(&path).unwrap();
        let rotated = Credentials::load_or_create(&path, &a).unwrap();
        assert_ne!(rotated.client_token, old);
        assert_eq!(rotated.device_secret, first.device_secret);
        let other = Credentials::load_or_create(&path, &Address::parse("wss://b.example").unwrap()).unwrap();
        assert_ne!(other.device_secret, first.device_secret);
        assert_ne!(other.device_id, first.device_id);
        // Інший воркер — не пошкодження: копії немає. Пошкоджений файл лишає копію.
        let broken = paths::atomic::broken_path(&path);
        assert!(!broken.exists());
        std::fs::write(&path, "{\"relay\":").unwrap();
        Credentials::load_or_create(&path, &a).unwrap();
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), "{\"relay\":");
        // Файл є, але не читається: нових секретів не вигадуємо.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(Credentials::load_or_create(&path, &a).is_err());
    }

    /// Мережа зникла без FIN: воркер не читає, запис стоїть. Застосунок мусить помітити це сам.
    #[tokio::test]
    async fn a_silent_drop_is_noticed_while_writes_are_stuck() {
        let ms = Duration::from_millis;
        for timing in [
            // Рятує межа запису…
            Timing { backoff: (ms(50), ms(50)), ping: ms(100), silence: Duration::from_secs(600), write: ms(700) },
            // …і окремо — межа тиші, хоч запис ще чекає.
            Timing { backoff: (ms(50), ms(50)), ping: ms(100), silence: ms(700), write: Duration::from_secs(600) },
        ] {
            let dir = tempfile::tempdir().unwrap();
            let listener = tokio::net::TcpSocket::new_v4().unwrap();
            listener.set_recv_buffer_size(4096).unwrap();
            listener.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            let listener = listener.listen(4).unwrap();
            let address = Address::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
            let credentials = Credentials::load_or_create(&dir.path().join("c"), &address).unwrap();
            let host: Arc<dyn Host> = Arc::new(Mutex::new(crate::Session::new(true)));
            let link = start_with(address, credentials, None, true, host, dir.path(), timing, || {}).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let until = async |connected: bool| {
                while (link.state() == State::Connected) != connected {
                    tokio::time::sleep(ms(20)).await;
                }
            };
            let limit = Duration::from_secs(30);
            tokio::time::timeout(limit, until(true)).await.expect("не з’єднано");
            // Відповіді ніхто не читає: буфери ядра й черга заповнюються. Запити йдуть аж до обриву:
            // пауза на зайнятій машині ще не означає, що буфери повні.
            let flood = async {
                for id in 0.. {
                    let body = json!({"jsonrpc": "2.0", "id": id, "method": "tools/list", "params": {}}).to_string();
                    let frame = json!({"t": "req", "id": id, "session": "", "headers": {}, "body": body}).to_string();
                    if socket.send(Message::text(frame)).await.is_err() {
                        break;
                    }
                }
                std::future::pending::<()>().await
            };
            tokio::select! {
                () = flood => {}
                noticed = tokio::time::timeout(limit, until(false)) => noticed.expect("обрив не помічено"),
            }
        }
    }

    #[test]
    fn offline_mode_blocks_everything_but_this_machine() {
        let _offline = paths::offline::force_for_thread(true);
        let dir = tempfile::tempdir().unwrap();
        let host: Arc<dyn Host> = Arc::new(Mutex::new(crate::Session::new(false)));
        let address = Address::parse("wss://relay.invalid").unwrap();
        let credentials = Credentials::load_or_create(&dir.path().join("c"), &address).unwrap();
        assert!(start(address, credentials, false, host, dir.path(), || {}).is_err());
    }
}
