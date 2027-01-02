//! Вхід через Google (docs/ACCOUNT.md): комп’ютери однієї людини знаходять один одного без коду в чаті.
//!
//! Застосунок Google не бачить: браузер відкриває сторінку сервера Slicenv, а та після Google повертає його сюди, на
//! `http://127.0.0.1:<порт>/account`, з одноразовим кодом (RFC 8252). Код без `verifier`, який знає лише цей процес,
//! нічого не дає. Акаунт лише знайомить комп’ютери: доступ дає той самий дозвіл ([`Grant`]), що й після коду з чату.

use std::{
    net::{Ipv4Addr, TcpListener},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use anyhow::Result;
use axum::{
    Router,
    body::Body,
    http::{Method, Request, Response, StatusCode, header},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::json;
use sha2::Digest as _;
use tokio_util::sync::CancellationToken;

use super::{Account, Answer, Grant, is_hex, now, plain, save};
use crate::uploads::random_hex;

/// Скільки чекаємо на браузер. Стільки ж живе вхід на сервері.
const WAIT: Duration = Duration::from_secs(5 * 60);
/// Скільки після відповіді ще віддається сторінка.
const LINGER: Duration = Duration::from_secs(2);

/// Тексти сторінки, яку слухач показує в браузері, мовою інтерфейсу.
#[derive(Clone, Debug, Default)]
pub struct Words {
    pub lang: String,
    /// Заголовок і речення: код отримано.
    pub done: [String; 2],
    /// Те саме: входу немає.
    pub failed: [String; 2],
}

/// Інший комп’ютер цього акаунта.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AccountComputer {
    pub device: String,
    pub name: String,
    /// Входи Claude на ньому; `None` — сервер не зміг дізнатися.
    pub logins: Option<Vec<ClaudeLogin>>,
}

/// Підключення Claude на іншому комп’ютері: до нього й додають цей.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ClaudeLogin {
    pub id: String,
    /// Як назвався застосунок, і його домен.
    pub client: String,
    pub host: String,
    pub state: Place,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Free,
    /// Цей комп’ютер там уже є.
    Added,
    /// Більше комп’ютерів туди не додати.
    Full,
    /// Новіший сервер.
    #[serde(other)]
    Unknown,
}

/// Чому не вийшло.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Людина натиснула «Скасувати» на сторінці Google.
    Denied,
    /// Google не підтвердив входу.
    Google,
    Expired,
    /// В акаунті вже найбільше комп’ютерів.
    AccountFull,
    Limited,
    /// Денну межу сервера чи цього комп’ютера вичерпано.
    DailyLimit,
    Paused,
    /// Зв’язок обірвався.
    Offline,
    /// Цей комп’ютер там уже є.
    Already,
    /// Того підключення Claude вже немає.
    Gone,
    /// У тому підключенні Claude немає місця.
    ClaudeFull,
    /// Цей комп’ютер уже додано до найбільшої кількості підключень.
    Homes,
    Failed,
}

impl Problem {
    fn parse(why: &str, adding: bool) -> Self {
        match why {
            "expired" => Self::Expired,
            "full" if adding => Self::ClaudeFull,
            "full" => Self::AccountFull,
            "limited" => Self::Limited,
            "busy" | "device-limit" => Self::DailyLimit,
            "paused" => Self::Paused,
            "already" => Self::Already,
            "gone" => Self::Gone,
            "homes" => Self::Homes,
            _ => Self::Failed,
        }
    }
}

/// Дія, якої стосується [`Problem`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    SignIn,
    List,
    SignOut,
    Delete,
    Add,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Starting,
    /// Чекаємо на браузер; `link` можна відкрити ще раз.
    Browser { link: String, until: Instant },
    Finishing,
}

/// Усе про акаунт, що показує інтерфейс.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountView {
    /// Сервер уміє вхід. Ні — лишається тільки код.
    pub available: bool,
    pub signed_in: bool,
    /// `None` — переліку ще немає.
    pub computers: Option<Vec<AccountComputer>>,
    pub step: Option<Step>,
    /// Комп’ютер і підключення Claude, до яких саме додається цей.
    pub adding: Option<(String, String)>,
    /// Вихід чи видалення, на яке сервер ще не відповів.
    pub leaving: bool,
    pub problem: Option<(Act, Problem)>,
}

struct Login {
    step: Step,
    state: String,
    verifier: String,
    /// Кинули — порт закрито.
    _listener: Listener,
}

struct Adding {
    grant: String,
    device: String,
    login: String,
    name: String,
}

#[derive(Default)]
pub(super) struct State {
    view: AccountView,
    login: Option<Login>,
    adding: Option<Adding>,
    /// Посилання, яке інтерфейс ще не відкрив.
    open: Option<String>,
    /// Назва комп’ютера, до Claude на якому додано цей, а людині ще не сказано.
    added: Option<String>,
    /// Перелік уже питають; `again` — тим часом він змінився.
    listing: bool,
    again: bool,
}

impl State {
    /// Про вхід скаже сервер після `hello`; мовчить — він його не вміє.
    pub(super) fn connected(&mut self) {
        self.view.available = false;
        // Поки зв’язку не було, перелік міг змінитися.
        self.again = true;
    }

    /// Відповідей на надіслане вже не буде. Браузер чекати можна й далі: зв’язок відновлюється сам.
    pub(super) fn disconnected(&mut self) {
        (self.listing, self.again) = (false, false);
        if self.adding.take().is_some() {
            self.view.problem = Some((Act::Add, Problem::Offline));
        }
        if std::mem::take(&mut self.view.leaving) {
            self.view.problem = Some((Act::SignOut, Problem::Offline));
        }
        if self.login.as_ref().is_some_and(|l| !matches!(l.step, Step::Browser { .. })) {
            self.fail(Problem::Offline);
        }
    }

    fn fail(&mut self, problem: Problem) {
        (self.login, self.open) = (None, None);
        self.view.problem = Some((Act::SignIn, problem));
    }
}

impl Account {
    pub fn account_view(&self) -> AccountView {
        let google = &self.inner().google;
        AccountView {
            step: google.login.as_ref().map(|l| l.step.clone()).or_else(|| google.view.step.clone()),
            adding: google.adding.as_ref().map(|a| (a.device.clone(), a.login.clone())).or_else(|| google.view.adding.clone()),
            ..google.view.clone()
        }
    }

    /// Починає вхід: відкриває порт на цьому комп’ютері й питає в сервера посилання для браузера
    /// ([`Self::take_link`]). `false` — зв’язку із сервером немає.
    pub fn sign_in(self: &Arc<Self>, words: Words) -> Result<bool> {
        let (state, verifier) = (random_hex::<32>()?, random_hex::<32>()?);
        let account = Arc::downgrade(self);
        let (listener, port) = listen(&state, words, WAIT, move |answer| came(&account, answer))?;
        let mut inner = self.inner();
        let challenge = URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(&verifier));
        let begin = json!({"t": "account_begin", "challenge": challenge, "state": state, "port": port});
        let sent = inner.out.as_ref().is_some_and(|out| out.send(begin).is_ok());
        if sent {
            let google = &mut inner.google;
            (google.view.problem, google.open) = (None, None);
            google.login = Some(Login { step: Step::Starting, state, verifier, _listener: listener });
        }
        Ok(sent)
    }

    pub fn cancel_sign_in(&self) {
        let google = &mut self.inner().google;
        (google.login, google.open) = (None, None);
    }

    /// Посилання, яке час відкрити в браузері; вдруге не повертається.
    pub fn take_link(&self) -> Option<String> {
        self.inner().google.open.take()
    }

    /// Назва комп’ютера, до Claude на якому щойно додано цей.
    pub fn take_added(&self) -> Option<String> {
        self.inner().google.added.take()
    }

    /// Додає цей комп’ютер до Claude на комп’ютері `device`. Дозвіл записується до звернення до сервера, як і в
    /// [`Self::answer`]. `false` — немає зв’язку.
    pub fn add_here(&self, device: &str, login: &str, answer: Answer) -> Result<bool> {
        if answer == Answer::Deny {
            return Ok(false);
        }
        let mut inner = self.inner();
        let computers = inner.google.view.computers.iter().flatten();
        let found = computers.filter(|c| c.device == device).find_map(|c| Some((c.name.clone(), c.logins.iter().flatten().find(|l| l.id == login)?.clone())));
        let (Some(out), None, Some((name, claude))) = (inner.out.clone(), &inner.google.adding, found) else { return Ok(false) };
        let grant = Grant {
            id: random_hex::<16>()?,
            client: claude.client,
            host: claude.host,
            created: now(),
            used: None,
            active: false,
            edit: answer == Answer::Edit,
            via: Some(name.clone()),
            label: None,
        };
        inner.saved.grants.push(grant.clone());
        if let Err(err) = save(&self.path, &inner.saved) {
            inner.saved.grants.pop();
            return Err(err);
        }
        inner.google.view.problem = None;
        inner.google.adding = Some(Adding { grant: grant.id.clone(), device: device.into(), login: login.into(), name });
        Ok(out.send(json!({"t": "account_add", "device": device, "login": login, "grant": grant.id})).is_ok())
    }

    /// Прибирає цей комп’ютер з акаунта. Додані до Claude комп’ютери лишаються. `false` — немає зв’язку.
    pub fn sign_out(&self) -> bool {
        self.leave("account_leave")
    }

    /// Стирає акаунт на сервері для всіх комп’ютерів.
    pub fn delete_account(&self) -> bool {
        self.leave("account_delete")
    }

    fn leave(&self, order: &str) -> bool {
        let mut inner = self.inner();
        let sent = inner.out.as_ref().is_some_and(|out| out.send(json!({"t": order})).is_ok());
        inner.google.view.leaving = sent;
        inner.google.view.problem = None;
        sent
    }

    /// Показує вигаданий стан без сервера: для знімків. `claude` — Claude уже підключено сюди.
    pub fn show_account(&self, view: AccountView, claude: bool) {
        let mut inner = self.inner();
        inner.google.view = view;
        if claude {
            let (client, host, at) = ("Claude".into(), "claude.ai".into(), now());
            inner.saved.grants = vec![Grant { id: "0".repeat(32), client, host, created: at, used: Some(at), active: true, edit: false, via: None, label: None }];
        }
    }

    // ---------- кадри сервера ----------

    pub(crate) fn account_state(&self, signed_in: bool, computers: Option<Vec<AccountComputer>>) {
        {
            let mut inner = self.inner();
            let google = &mut inner.google;
            let before = google.view.signed_in;
            (google.view.available, google.view.signed_in, google.view.leaving) = (true, signed_in, false);
            // Вхід завершився, а не просто сервер привітався під час нього.
            if signed_in && google.login.as_ref().is_some_and(|l| l.step == Step::Finishing) {
                google.login = None;
            }
            if !signed_in {
                (google.view.computers, google.listing, google.again) = (None, false, false);
                // Комп’ютер вивели з акаунта деінде: чекати на «Додати» вже нічого.
                if before && google.view.problem.is_some_and(|(act, _)| act != Act::SignIn) {
                    google.view.problem = None;
                }
            } else if let Some(computers) = computers {
                google.listing = false;
                google.view.computers = Some(computers.into_iter().map(tidy).collect());
                if google.view.problem.is_some_and(|(act, _)| act == Act::List) {
                    google.view.problem = None;
                }
            }
            if signed_in && (google.view.computers.is_none() | std::mem::take(&mut google.again)) {
                self.ask_list(&mut inner);
            }
        }
        self.notify();
    }

    /// Ще раз питає перелік: на прохання людини чи коли він змінився.
    pub fn list_account(&self) {
        let mut inner = self.inner();
        if inner.google.view.signed_in {
            self.ask_list(&mut inner);
        }
    }

    fn ask_list(&self, inner: &mut super::Inner) {
        if inner.google.listing {
            inner.google.again = true;
        } else if let Some(out) = &inner.out {
            inner.google.listing = out.send(json!({"t": "account_list"})).is_ok();
        }
    }

    pub(crate) fn account_login(&self, state: &str, login: &str) {
        {
            let mut inner = self.inner();
            // Посилання складаємо самі: чужої адреси сервер браузеру не підсуне.
            let link = format!("{}/account/start?login={login}", inner.saved.relay.replacen("ws", "http", 1));
            let valid = login.split_once('_').is_some_and(|(device, id)| is_hex(device, 32) && is_hex(id, 32));
            let google = &mut inner.google;
            let Some(current) = google.login.as_mut().filter(|l| l.state == state && l.step == Step::Starting) else { return };
            if valid {
                current.step = Step::Browser { link: link.clone(), until: Instant::now() + WAIT };
                google.open = Some(link);
            } else {
                google.fail(Problem::Failed);
            }
        }
        self.notify();
    }

    pub(crate) fn account_failed(&self, act: &str, why: &str) {
        {
            let mut inner = self.inner();
            let google = &mut inner.google;
            let problem = Problem::parse(why, false);
            let act = match act {
                "login" => {
                    // Людина вже скасувала вхід: помилка нікому не цікава.
                    if google.login.is_some() {
                        google.fail(problem);
                    }
                    Act::SignIn
                }
                "list" => {
                    (google.listing, google.again) = (false, false);
                    Act::List
                }
                "delete" => Act::Delete,
                _ => Act::SignOut,
            };
            if act != Act::SignIn {
                google.view.leaving = false;
                google.view.problem = Some((act, problem));
            }
        }
        self.notify();
    }

    pub(crate) fn account_added(&self, grant: &str, why: Option<&str>) {
        {
            let mut inner = self.inner();
            let Some(adding) = inner.google.adding.take_if(|a| a.grant == grant) else { return };
            match why {
                None => inner.google.added = Some(adding.name),
                Some(why) => {
                    inner.google.view.problem = Some((Act::Add, Problem::parse(why, true)));
                    inner.saved.grants.retain(|g| g.id != grant);
                    // Не записалося — зайвий дозвіл нечинний і за 10 хвилин зникне сам.
                    let _ = save(&self.path, &inner.saved);
                }
            }
            self.ask_list(&mut inner);
        }
        self.notify();
    }

    pub(crate) fn account_changed(&self) {
        self.list_account();
    }
}

fn tidy(computer: AccountComputer) -> AccountComputer {
    let logins = computer.logins.map(|logins| {
        logins.into_iter().map(|l| ClaudeLogin { client: plain(&l.client), host: plain(&l.host), ..l }).collect()
    });
    AccountComputer { name: plain(&computer.name), logins, ..computer }
}

// ---------- слухач ----------

/// Браузер повернувся або строк минув.
fn came(account: &Weak<Account>, answer: Result<String, Problem>) {
    let Some(account) = account.upgrade() else { return };
    {
        let mut inner = account.inner();
        let out = inner.out.clone();
        let Some(login) = &mut inner.google.login else { return };
        match answer {
            Err(problem) => inner.google.fail(problem),
            Ok(code) => {
                let finish = json!({"t": "account_finish", "code": code, "verifier": login.verifier});
                login.step = Step::Finishing;
                if !out.is_some_and(|out| out.send(finish).is_ok()) {
                    inner.google.fail(Problem::Offline);
                }
            }
        }
    }
    account.notify();
}

/// Порт на 127.0.0.1, відкритий, доки живе це значення, але не довше за строк.
struct Listener(CancellationToken);

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

type Answered = Box<dyn FnOnce(Result<String, Problem>) + Send>;

struct Waiting {
    host: String,
    state: String,
    words: Words,
    /// Забирає перша відповідь із нашим `state`.
    answered: Mutex<Option<Answered>>,
    done: CancellationToken,
}

fn listen(state: &str, words: Words, wait: Duration, answered: impl FnOnce(Result<String, Problem>) + Send + 'static) -> Result<(Listener, u16)> {
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_nonblocking(true)?;
    let port = socket.local_addr()?.port();
    let (cancel, done) = (CancellationToken::new(), CancellationToken::new());
    let waiting = Arc::new(Waiting {
        host: format!("127.0.0.1:{port}"),
        state: state.to_owned(),
        words,
        answered: Mutex::new(Some(Box::new(answered))),
        done: done.clone(),
    });
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let cancelled = cancel.clone();
    std::thread::Builder::new().name("google-sign-in".into()).spawn(move || {
        runtime.block_on(async move {
            let Ok(socket) = tokio::net::TcpListener::from_std(socket) else { return };
            let page = waiting.clone();
            let router = Router::new().fallback(move |request: Request<Body>| std::future::ready(page.reply(&request)));
            let stop = CancellationToken::new();
            let server = axum::serve(socket, router).with_graceful_shutdown(stop.clone().cancelled_owned()).into_future();
            tokio::pin!(server);
            tokio::select! {
                _ = &mut server => {}
                // Відповідь отримано: сторінку ще треба віддати, тож вхід скасовує слухача не одразу.
                _ = done.cancelled() => {}
                _ = cancelled.cancelled() => {}
                _ = tokio::time::sleep(wait) => waiting.finish(Err(Problem::Expired)),
            }
            stop.cancel();
            let _ = tokio::time::timeout(LINGER, server).await;
        });
        runtime.shutdown_background();
    })?;
    Ok((Listener(cancel), port))
}

impl Waiting {
    fn finish(&self, answer: Result<String, Problem>) {
        let answered = self.answered.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(answered) = answered {
            answered(answer);
        }
        self.done.cancel();
    }

    /// Сторонній запит — з іншої програми чи сайту — вхід не завершує й не зупиняє.
    fn reply(&self, request: &Request<Body>) -> Response<Body> {
        // Сайт, чиє ім’я вказує на 127.0.0.1 (DNS rebinding), має інший `Host`.
        let mut hosts = request.headers().get_all(header::HOST).iter();
        if hosts.next().is_none_or(|h| h.as_bytes() != self.host.as_bytes()) || hosts.next().is_some() {
            return plain_reply(StatusCode::MISDIRECTED_REQUEST);
        }
        if request.uri().path() != "/account" {
            return plain_reply(StatusCode::NOT_FOUND);
        }
        if request.method() != Method::GET {
            return plain_reply(StatusCode::METHOD_NOT_ALLOWED);
        }
        let query: Vec<_> = url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes()).collect();
        // Повторений параметр — відмова: яке значення справжнє, невідомо.
        let one = |name: &str| {
            let mut found = query.iter().filter(|(key, _)| key == name);
            found.next().filter(|_| found.next().is_none()).map(|(_, value)| value.as_ref())
        };
        if !one("state").is_some_and(|state| same(state, &self.state)) {
            return plain_reply(StatusCode::BAD_REQUEST);
        }
        let answer = match (one("code"), one("error")) {
            (Some(code), None) if is_hex(code, 64) => Ok(code.to_owned()),
            (None, Some("denied")) => Err(Problem::Denied),
            (None, Some(_)) => Err(Problem::Google),
            _ => return plain_reply(StatusCode::BAD_REQUEST),
        };
        let page = self.page(if answer.is_ok() { &self.words.done } else { &self.words.failed });
        self.finish(answer);
        page
    }

    fn page(&self, [title, text]: &[String; 2]) -> Response<Body> {
        let [lang, title, text] = [&self.words.lang, title, text].map(|t| escape(t));
        let html = format!(
            "<!doctype html>\n<html lang=\"{lang}\">\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width\">\n\
             <title>{title}</title>\n<style>:root{{color-scheme:light dark}}body{{max-width:480px;margin:20vh auto;padding:0 16px;\
             font:16px/1.5 system-ui,sans-serif}}h1{{font-size:24px;line-height:1.25}}</style>\n<h1>{title}</h1>\n<p>{text}</p>\n</html>\n"
        );
        reply(StatusCode::OK, "text/html; charset=utf-8", html)
    }
}

fn plain_reply(status: StatusCode) -> Response<Body> {
    reply(status, "text/plain", String::new())
}

fn reply(status: StatusCode, kind: &str, body: String) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, kind)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONNECTION, "close")
        .header("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'")
        .header("referrer-policy", "no-referrer")
        .header("x-content-type-options", "nosniff")
        .body(Body::from(body))
        .expect("сталі заголовки")
}

fn escape(text: &str) -> String {
    text.chars().map(|c| if "&<>\"'".contains(c) { format!("&#{};", u32::from(c)) } else { c.to_string() }).collect()
}

/// Порівняння за сталий час: `state` може підбирати інша програма на цьому комп’ютері.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::Address;
    use std::{
        io::{Read as _, Write as _},
        net::TcpStream,
    };
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    const DEVICE: &str = "00112233445566778899aabbccddeeff";
    const CODE: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    fn words() -> Words {
        Words { lang: "uk".into(), done: ["Готово <b>".into(), "Закрийте".into()], failed: ["Ні".into(), "Ще раз".into()] }
    }

    /// Відповідь слухача: код HTTP і весь текст. `None` — порт закрито.
    fn ask(port: u16, request: &str) -> Option<(u16, String)> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream.write_all(request.as_bytes()).ok()?;
        let mut text = String::new();
        stream.read_to_string(&mut text).ok()?;
        Some((text.split(' ').nth(1)?.parse().ok()?, text))
    }

    fn get(port: u16, path: &str) -> Option<(u16, String)> {
        ask(port, &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"))
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..1000 {
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("не дочекались: {what}");
    }

    fn account(dir: &std::path::Path) -> (Arc<Account>, UnboundedReceiver<serde_json::Value>) {
        let account = Account::open(&dir.join("mcp-claude.json"), &Address::parse("wss://a.example").unwrap()).unwrap();
        let (out, sent) = unbounded_channel();
        account.connected(out);
        account.account_state(false, None);
        (Arc::new(account), sent)
    }

    #[test]
    fn strangers_neither_finish_nor_stop_the_sign_in() {
        let (sender, answers) = std::sync::mpsc::channel();
        let state = CODE;
        let (_listener, port) = listen(state, words(), Duration::from_secs(60), move |a| sender.send(a).unwrap()).unwrap();
        let good = format!("/account?state={state}&code={CODE}");
        for host in ["localhost", "evil.example", "127.0.0.1", &format!("localhost:{port}"), &format!("127.0.0.1:{port}\r\nHost: evil.example")] {
            let (status, _) = ask(port, &format!("GET {good} HTTP/1.1\r\nHost: {host}\r\n\r\n")).unwrap();
            assert!(matches!(status, 400 | 421), "{host}: {status}");
        }
        let other = state.replace('0', "1");
        for (path, expected) in [
            ("/", 404),
            ("/favicon.ico", 404),
            (&format!("/account/?state={state}&code={CODE}"), 404),
            ("/account", 400),
            (&format!("/account?code={CODE}"), 400),
            (&format!("/account?state={other}&code={CODE}"), 400),
            (&format!("/account?state={other}&error=denied"), 400),
            (&format!("/account?state={state}&state={state}&code={CODE}"), 400),
            (&format!("/account?state={state}&code={CODE}&error=denied"), 400),
            (&format!("/account?state={state}&code=short"), 400),
            (&format!("/account?state={state}"), 400),
        ] {
            assert_eq!(get(port, path).unwrap().0, expected, "{path}");
        }
        let post = format!("POST {good} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n");
        assert_eq!(ask(port, &post).unwrap().0, 405);
        assert!(answers.try_recv().is_err());

        // З’єднання без запиту, яке браузер відкриває наперед, нічого не тримає.
        let _idle = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (status, page) = get(port, &good).unwrap();
        assert_eq!(status, 200);
        assert!(page.contains("Готово &#60;b&#62;") && page.contains("default-src 'none'") && !page.contains(CODE), "{page}");
        assert_eq!(answers.recv().unwrap(), Ok(CODE.to_owned()));
        until("порт закрито", || TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn the_listener_closes_when_time_is_up_or_it_is_dropped() {
        let (sender, answers) = std::sync::mpsc::channel();
        let (_listener, port) = listen(CODE, words(), Duration::from_millis(50), move |a| sender.send(a).unwrap()).unwrap();
        assert_eq!(answers.recv_timeout(Duration::from_secs(10)).unwrap(), Err(Problem::Expired));
        until("строк минув", || TcpStream::connect(("127.0.0.1", port)).is_err());

        let (sender, answers) = std::sync::mpsc::channel();
        let (listener, port) = listen(CODE, words(), Duration::from_secs(60), move |a| sender.send(a).unwrap()).unwrap();
        drop(listener);
        until("скасовано", || TcpStream::connect(("127.0.0.1", port)).is_err());
        assert!(answers.try_recv().is_err());
    }

    #[test]
    fn the_sign_in_goes_from_the_button_to_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        assert!(account.account_view().available && !account.account_view().signed_in);
        assert!(account.sign_in(words()).unwrap());
        let begin = sent.try_recv().unwrap();
        let (state, port) = (begin["state"].as_str().unwrap().to_owned(), begin["port"].as_u64().unwrap() as u16);
        assert_eq!(begin["challenge"].as_str().unwrap().len(), 43);
        // Відповідь на інший вхід і чуже посилання браузера не відкривають.
        let login = format!("{DEVICE}_{DEVICE}");
        account.account_login("інший", &login);
        assert_eq!(account.take_link(), None);
        account.account_login(&state, &login);
        let link = format!("https://a.example/account/start?login={login}");
        assert_eq!(account.take_link().as_ref(), Some(&link));
        assert_eq!(account.take_link(), None);
        assert!(matches!(account.account_view().step, Some(Step::Browser { link: l, .. }) if l == link));

        // Зв’язок на мить зник: браузер чекаємо далі.
        account.disconnected();
        let (out, mut sent) = unbounded_channel();
        account.connected(out);
        account.account_state(false, None);
        assert_eq!(get(port, &format!("/account?state={state}&code={CODE}")).unwrap().0, 200);
        let finish = sent.try_recv().unwrap();
        assert_eq!((&finish["t"], &finish["code"]), (&json!("account_finish"), &json!(CODE)));
        let verifier = finish["verifier"].as_str().unwrap();
        assert_eq!(URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier)), begin["challenge"]);
        assert_eq!(account.account_view().step, Some(Step::Finishing));
        account.account_state(true, None);
        assert_eq!(account.account_view().step, None);
        assert_eq!(sent.try_recv().unwrap(), json!({"t": "account_list"}));
        // Перелік змінився, доки його питали: спитаємо ще раз, але лише раз.
        account.account_changed();
        account.account_changed();
        assert!(sent.try_recv().is_err());
        account.account_state(true, Some(Vec::new()));
        assert_eq!(sent.try_recv().unwrap(), json!({"t": "account_list"}));
        assert!(sent.try_recv().is_err());
    }

    #[test]
    fn a_link_that_is_not_ours_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        account.sign_in(words()).unwrap();
        let state = sent.try_recv().unwrap()["state"].as_str().unwrap().to_owned();
        account.account_login(&state, "x@evil.example/");
        assert_eq!((account.take_link(), account.account_view().problem), (None, Some((Act::SignIn, Problem::Failed))));
    }

    #[test]
    fn cancelling_and_refusals_end_the_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        account.sign_in(words()).unwrap();
        let begin = sent.try_recv().unwrap();
        account.cancel_sign_in();
        account.account_login(begin["state"].as_str().unwrap(), &format!("{DEVICE}_{DEVICE}"));
        account.account_failed("login", "limited");
        assert_eq!((account.take_link(), account.account_view().problem, account.account_view().step), (None, None, None));

        account.sign_in(words()).unwrap();
        let begin = sent.try_recv().unwrap();
        let (state, port) = (begin["state"].as_str().unwrap(), begin["port"].as_u64().unwrap() as u16);
        assert!(get(port, &format!("/account?state={state}&error=denied")).unwrap().1.contains("Ще раз"));
        assert_eq!(account.account_view().problem, Some((Act::SignIn, Problem::Denied)));
        // Нова спроба прибирає стару помилку, а обрив на середині — знову помилка.
        account.sign_in(words()).unwrap();
        assert_eq!(account.account_view().problem, None);
        account.disconnected();
        assert_eq!(account.account_view().problem, Some((Act::SignIn, Problem::Offline)));
        assert!(!account.sign_in(words()).unwrap());
    }

    #[test]
    fn adding_gives_exactly_the_rights_the_person_chose() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        account.account_state(true, None);
        sent.try_recv().unwrap();
        let login = |id: &str| ClaudeLogin { id: id.into(), client: "Claude\n".into(), host: "claude.ai".into(), state: Place::Free };
        let home = AccountComputer { device: "d".into(), name: "Linux\u{202e}".into(), logins: Some(vec![login("a"), login("b")]) };
        account.account_state(true, Some(vec![home]));
        // Чого в переліку немає, того не додати.
        assert!(!account.add_here("d", "c", Answer::Edit).unwrap() && !account.add_here("x", "a", Answer::Edit).unwrap());
        assert!(sent.try_recv().is_err() && account.inner().saved.grants.is_empty());

        assert!(account.add_here("d", "b", Answer::View).unwrap());
        // Другий клік, доки триває перше додавання, нічого не робить.
        assert!(!account.add_here("d", "a", Answer::Edit).unwrap());
        let add = sent.try_recv().unwrap();
        let grant = add["grant"].as_str().unwrap().to_owned();
        assert_eq!(add, json!({"t": "account_add", "device": "d", "login": "b", "grant": grant}));
        assert!(account.grants().is_empty(), "сервер ще не підтвердив");
        account.synced(std::slice::from_ref(&grant));
        account.account_added(&grant, None);
        assert_eq!(account.take_added().as_deref(), Some("Linux"));
        assert_eq!((account.access(Some(&grant)), account.grants()[0].via.as_deref()), (Some(false), Some("Linux")));
        assert_eq!(sent.try_recv().unwrap(), json!({"t": "account_list"}));

        // Відмова сервера не лишає по собі дозволу.
        account.account_state(true, Some(vec![AccountComputer { device: "d".into(), name: "Linux".into(), logins: Some(vec![login("a")]) }]));
        account.add_here("d", "a", Answer::Edit).unwrap();
        let refused = sent.try_recv().unwrap()["grant"].as_str().unwrap().to_owned();
        account.account_added("інший", Some("full"));
        assert!(account.account_view().adding.is_some());
        account.account_added(&refused, Some("full"));
        assert_eq!(account.account_view().problem, Some((Act::Add, Problem::ClaudeFull)));
        assert_eq!(account.access(Some(&refused)), None);
        assert!(!account.any_edit());

        // Вихід акаунт забуває, а доданий комп’ютер лишається доданим.
        while sent.try_recv().is_ok() {}
        assert!(account.sign_out() && account.account_view().leaving);
        assert_eq!(sent.try_recv().unwrap(), json!({"t": "account_leave"}));
        account.account_state(false, None);
        let view = account.account_view();
        assert_eq!((view.signed_in, view.leaving, view.computers), (false, false, None));
        assert_eq!(account.grants().len(), 1);
    }

    #[test]
    fn an_old_server_offers_no_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let (account, _sent) = account(dir.path());
        account.disconnected();
        let (out, _old) = unbounded_channel();
        account.connected(out);
        assert!(!account.account_view().available);
    }
}
