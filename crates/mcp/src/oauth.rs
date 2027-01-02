//! Спільний сервер: код для входу, підтвердження людини й видані дозволи (docs/RELAY.md).
//!
//! Токени OAuth видає й перевіряє воркер, але дозвіл існує, лише коли його підтвердили тут:
//! ідентифікатор вигадує застосунок, а запит із невідомим ідентифікатором відхиляє сам, хоч би що
//! вирішив сервер. Тож помилка сервера не приведе сюди чужого чату, а «Відключити» діє й без зв’язку.
//!
//! Тут само — кілька комп’ютерів в одному конекторі: чат, підключений до іншого комп’ютера, за тим самим
//! кодом просить доступ і до цього ([`AccessRequest::computer`]).

mod google;
pub use google::{AccountComputer, AccountView, Act, ClaudeLogin, Place, Problem, Step, Words};

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    relay::{Address, Credentials, sha256_hex},
    uploads::random_hex,
};

/// Спільний сервер. Єдине місце в коді; та сама адреса — у плагіні `integrations/claude-plugin`.
pub const SHARED_SERVER: &str = "https://mcp.slicenv.borys.app";

/// Адреса спільного сервера. `SLICENV_SHARED_RELAY` — для локальної перевірки, лише 127.0.0.1.
pub fn shared_server() -> Address {
    paths::env("SLICENV_SHARED_RELAY")
        .and_then(|text| Address::parse(&text.to_string_lossy()).ok())
        .filter(Address::is_local)
        .unwrap_or_else(|| Address::parse(SHARED_SERVER).expect("стала адреса"))
}

/// Без схожих на вигляд символів: 0/O, 1/I/L, 2/Z, 5/S, 8/B, U/V. Те саме — у relay/src/oauth.ts.
const ALPHABET: &[u8; 24] = b"34679ACDEFGHJKMNPQRTVWXY";
/// Схвалений вхід, який Claude так і не завершив.
const UNFINISHED: u64 = 10 * 60;
/// Найдовша назва комп’ютера; те саме — `cleanName` у relay/src/computers.ts.
pub const NAME_CHARS: usize = 40;
/// Як часто час останнього запиту пишеться на диск.
const USED_STEP: u64 = 10 * 60;

/// Підключений Claude.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub id: String,
    /// Як назвався застосунок, і домен, якому він належить.
    pub client: String,
    pub host: String,
    /// Секунди від 1970.
    pub created: u64,
    pub used: Option<u64>,
    /// Сервер підтвердив, що вхід завершено.
    pub active: bool,
    /// Чи може цей чат змінювати проєкт. Сервер про це не знає й змінити не може.
    #[serde(default)]
    pub edit: bool,
    /// Claude приходить через інший комп’ютер, до якого приєднано цей: його назва.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// Як цей комп’ютер називається в чаті, що приходить через інший комп’ютер.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Комп’ютер, приєднаний до цього.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Computer {
    pub device: String,
    /// Назва, яку бачить чат.
    pub name: String,
    /// `None` — невідомо: сервер не зміг дізнатися або зв’язку з ним немає.
    pub online: Option<bool>,
    /// Зв’язки з ним, по одному на чат. Доданий знову комп’ютер має інші: сервер вигадує їх щоразу.
    pub bonds: Vec<String>,
    /// Людина його прибрала, а сервер ще не підтвердив.
    #[serde(skip)]
    pub removing: bool,
}

impl Computer {
    /// Мітка саме цих зв’язків: доданий знову комп’ютер має іншу. Діє до перезапуску.
    pub fn news(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut bonds: Vec<_> = self.bonds.iter().collect();
        bonds.sort();
        let mut hasher = DefaultHasher::new();
        bonds.hash(&mut hasher);
        hasher.finish()
    }
}

/// Комп’ютер, який людина прибрала: команда повторюється після кожного підключення, доки сервер не
/// надішле переліку без цих зв’язків. Нові зв’язки з тим самим комп’ютером вона не зачіпає.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Removal {
    device: String,
    name: String,
    bonds: Vec<String>,
}

/// Комп’ютер, до якого приєднано цей, — за дозволом: його назва й назва цього в тому чаті.
#[derive(Deserialize)]
pub(crate) struct HomeName {
    pub grant: String,
    pub name: String,
    pub label: String,
}

/// Відповідь людини на запит доступу.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Deny,
    /// Дивитися й нарізати.
    View,
    /// Ще й редагувати.
    Edit,
}

/// Хтось увів код і просить доступ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessRequest {
    pub id: String,
    pub client: String,
    pub host: String,
    /// Куди піде дозвіл: домен або `localhost`.
    pub redirect: String,
    /// Дві літери країни, з якої відкрито сторінку входу; порожньо — невідомо.
    pub country: String,
    /// Те саме число показує сторінка входу.
    pub number: u32,
    pub until: Instant,
    /// Просить Claude, підключений до цього комп’ютера: код назвали в чаті. `host`, `redirect` і `country`
    /// тоді порожні, а число каже чат.
    pub computer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Code {
    /// Сервер ще не відповів.
    Requested,
    /// `text` — `XXXX-XXXX`.
    Ready { text: String, until: Instant },
    Refused,
}

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    relay: String,
    device_secret: String,
    /// Ним лише запечатано адреси завантажень: назовні не показується й доступу не дає.
    upload_secret: String,
    grants: Vec<Grant>,
    /// Як назвала цей комп’ютер людина; немає — назва системи.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Про які зв’язки з доданими комп’ютерами людина вже знає.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    seen: Vec<String>,
    /// Незавершені видалення: переживають і обрив, і перезапуск.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removing: Vec<Removal>,
}

impl Saved {
    /// Чи прибрала людина всі зв’язки з цим комп’ютером.
    fn is_removing(&self, computer: &Computer) -> bool {
        computer.bonds.iter().all(|b| self.removing.iter().any(|r| r.bonds.contains(b)))
    }
}

struct Inner {
    saved: Saved,
    code: Option<Code>,
    /// Код, про який сервер ще не відповів: хеш і текст.
    pending: Option<(String, String)>,
    /// Не більше двох: вхід Claude і прохання через інший комп’ютер.
    requests: Vec<AccessRequest>,
    /// Комп’ютери, які чат додав до цього, як їх назвав сервер востаннє.
    computers: Vec<Computer>,
    /// Як цей комп’ютер називається в чаті, за словами сервера.
    label: Option<String>,
    /// Назви комп’ютерів, видалення яких сервер підтвердив, а людині ще не сказано.
    removed: Vec<String>,
    /// Є, доки є зв’язок.
    out: Option<UnboundedSender<Value>>,
    changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Вхід через Google.
    google: google::State,
}

/// Цей Slicenv на спільному сервері. Файл 0600, окремий від секретів власного воркера.
pub struct Account {
    path: PathBuf,
    inner: Mutex<Inner>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Типова назва — система, а не ім’я комп’ютера: у ньому буває ім’я людини.
pub fn default_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        _ => "Linux",
    }
}

/// Назва комп’ютера одним рядком; `None` — порожня.
fn clean_name(text: &str) -> Option<String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = line.chars().filter(|c| !hidden(*c)).take(NAME_CHARS).collect();
    Some(name.trim().to_owned()).filter(|n| !n.is_empty())
}

/// Керуючі й невидимі символи: U+202A…U+202E, U+2066…U+2069 перевертають напрям тексту.
fn hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Слова сервера, які побачить людина: один короткий рядок без керуючих символів.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !hidden(*c)).take(60).collect::<String>().trim().to_owned()
}

fn new_code() -> Result<String> {
    let mut code = String::new();
    while code.len() < 8 {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("генерація токена: {e}"))?;
        // 240 ділиться на 24: кожен символ однаково ймовірний.
        code.extend(bytes.iter().filter(|b| **b < 240).map(|b| char::from(ALPHABET[usize::from(b % 24)])).take(8 - code.len()));
    }
    Ok(code)
}

impl Account {
    pub fn open(path: &Path, address: &Address) -> Result<Self> {
        let read = |bytes: &[u8]| {
            serde_json::from_slice::<Saved>(bytes)
                .ok()
                .filter(|s| is_hex(&s.device_secret, 64) && is_hex(&s.upload_secret, 64))
        };
        let saved = match std::fs::read(path) {
            Ok(bytes) => read(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            // Файл є, але зараз не читається: нові секрети мовчки від’єднали б Claude.
            Err(e) => return Err(e.into()),
        };
        let saved = match saved.filter(|s| s.relay == address.origin()) {
            Some(saved) => {
                paths::fs_mode::set_mode(path, 0o600)?;
                saved
            }
            None => {
                paths::atomic::keep_unreadable(path, |bytes| read(bytes).is_some())?;
                let saved = Saved {
                    relay: address.origin(),
                    device_secret: random_hex::<32>()?,
                    upload_secret: random_hex::<32>()?,
                    grants: Vec::new(),
                    name: None,
                    seen: Vec::new(),
                    removing: Vec::new(),
                };
                save(path, &saved)?;
                saved
            }
        };
        let inner = Inner { saved, code: None, pending: None, requests: Vec::new(), computers: Vec::new(), label: None, removed: Vec::new(), out: None, changed: None, google: google::State::default() };
        Ok(Self { path: path.to_owned(), inner: Mutex::new(inner) })
    }

    /// Чи є вже підключення, без створення файлу.
    pub fn exists(path: &Path) -> bool {
        let saved = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Saved>(&b).ok());
        saved.is_some_and(|s| s.grants.iter().any(|g| g.active))
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ідентифікатор — хеш секрету: сервер перевіряє це сам, тож чужого не зайняти.
    pub(crate) fn credentials(&self) -> Credentials {
        let saved = &self.inner().saved;
        let device_id = sha256_hex(&format!("slicenv-device:{}", saved.device_secret))[..32].to_owned();
        Credentials::shared(saved.relay.clone(), device_id, saved.device_secret.clone(), saved.upload_secret.clone())
    }

    // ---------- для інтерфейсу ----------

    /// Завершені підключення, найновіше перше.
    pub fn grants(&self) -> Vec<Grant> {
        let mut grants: Vec<_> = self.inner().saved.grants.iter().filter(|g| g.active).cloned().collect();
        grants.sort_by_key(|g| std::cmp::Reverse(g.created));
        grants
    }

    /// Код, що діє зараз.
    pub fn code(&self) -> Option<Code> {
        let mut inner = self.inner();
        if matches!(&inner.code, Some(Code::Ready { until, .. }) if *until <= Instant::now()) {
            inner.code = None;
        }
        inner.code.clone()
    }

    /// Новий код замість попереднього. `false` — немає зв’язку із сервером.
    pub fn request_code(&self) -> Result<bool> {
        let code = new_code()?;
        let hash = sha256_hex(&format!("slicenv-code:{code}"));
        let mut inner = self.inner();
        let sent = inner.out.as_ref().is_some_and(|out| out.send(json!({"t": "code", "hash": hash})).is_ok());
        if sent {
            inner.code = Some(Code::Requested);
            inner.pending = Some((hash, code));
        }
        Ok(sent)
    }

    /// Код більше не потрібен: він перестає діяти.
    pub fn cancel_code(&self) {
        let mut inner = self.inner();
        inner.pending = None;
        if inner.code.take().is_some()
            && let Some(out) = &inner.out
        {
            let _ = out.send(json!({"t": "code", "hash": null}));
        }
    }

    pub fn request(&self) -> Option<AccessRequest> {
        let mut inner = self.inner();
        inner.requests.retain(|r| r.until > Instant::now());
        inner.requests.first().cloned()
    }

    /// Відповідь людини. Дозвіл записується до відповіді серверу: невдалий запис — це відмова.
    pub fn answer(&self, id: &str, answer: Answer) -> Result<()> {
        let allow = answer != Answer::Deny;
        let mut inner = self.inner();
        let at = inner.requests.iter().position(|r| r.id == id);
        let request = at.map(|at| inner.requests.remove(at)).filter(|r| r.until > Instant::now());
        let request = request.context("запит на доступ застарів: почніть підключення ще раз")?;
        let reply = if request.computer.is_some() { "join_reply" } else { "auth_reply" };
        let mut grant = None;
        let mut saved = Ok(());
        if allow {
            let new = Grant {
                id: random_hex::<16>()?,
                client: request.client,
                host: request.host,
                created: now(),
                used: None,
                active: false,
                edit: answer == Answer::Edit,
                via: request.computer.clone(),
                label: None,
            };
            inner.saved.grants.push(new.clone());
            saved = save(&self.path, &inner.saved);
            if saved.is_ok() {
                grant = Some(new.id);
            } else {
                inner.saved.grants.pop();
            }
        }
        let sent = inner.out.as_ref().is_some_and(|out| out.send(json!({"t": reply, "id": request.id, "grant": grant})).is_ok());
        saved?;
        ensure!(sent || !allow, "немає зв’язку із сервером: почніть підключення ще раз");
        Ok(())
    }

    /// Дозволяє чи забороняє цьому чату редагувати, з наступного ж виклику. Заборона діє, навіть коли
    /// не записалася; дозвіл без запису не діє.
    pub fn set_edit(&self, id: &str, edit: bool) -> Result<()> {
        let mut inner = self.inner();
        let Some(grant) = inner.saved.grants.iter_mut().find(|g| g.id == id) else { return Ok(()) };
        grant.edit = edit;
        let saved = save(&self.path, &inner.saved);
        if saved.is_err()
            && let Some(grant) = inner.saved.grants.iter_mut().find(|g| g.id == id)
        {
            grant.edit = false;
        }
        saved
    }

    /// Чи може редагувати хоч один підключений чат.
    pub fn any_edit(&self) -> bool {
        self.inner().saved.grants.iter().any(|g| g.edit)
    }

    /// Дозвіл зникає тут одразу; сервер дізнається зараз або щойно з’явиться зв’язок.
    pub fn disconnect(&self, id: &str) -> Result<()> {
        let mut inner = self.inner();
        inner.saved.grants.retain(|g| g.id != id);
        if let Some(out) = &inner.out {
            let _ = out.send(json!({"t": "revoke", "ids": [id]}));
        }
        save(&self.path, &inner.saved)
    }

    // ---------- кілька комп’ютерів ----------

    /// Чи є зараз зв’язок із сервером.
    pub fn online(&self) -> bool {
        self.inner().out.is_some()
    }

    /// Назва, яку бачить чат. Від [`Self::name`] відрізняється, коли ту вже має або мав інший комп’ютер чи
    /// сервер ще не знає нової.
    pub fn label(&self) -> String {
        let label = self.inner().label.clone();
        label.unwrap_or_else(|| self.name())
    }

    /// Назва, яку цьому комп’ютеру дала людина, або типова.
    pub fn name(&self) -> String {
        self.inner().saved.name.clone().unwrap_or_else(|| default_name().to_owned())
    }

    /// Порожня назва повертає типову. Без зв’язку сервер дізнається під час підключення.
    pub fn set_name(&self, text: &str) -> Result<()> {
        let name = clean_name(text).filter(|n| n != default_name());
        let mut inner = self.inner();
        let before = std::mem::replace(&mut inner.saved.name, name.clone());
        if let Err(err) = save(&self.path, &inner.saved) {
            inner.saved.name = before;
            return Err(err);
        }
        if let Some(out) = &inner.out {
            let _ = out.send(json!({"t": "name", "name": name.as_deref().unwrap_or(default_name())}));
        }
        Ok(())
    }

    /// Комп’ютери, приєднані до цього, разом із тими, видалення яких ще триває.
    pub fn computers(&self) -> Vec<Computer> {
        let inner = self.inner();
        let removing = &inner.saved.removing;
        let listed = inner.computers.iter().map(|c| Computer { removing: inner.saved.is_removing(c), ..c.clone() });
        // Після перезапуску без зв’язку переліку ще немає, а про незавершене видалення людина має знати.
        let rest = removing.iter().filter(|r| !inner.computers.iter().any(|c| c.device == r.device));
        let rest = rest.map(|r| Computer { device: r.device.clone(), name: r.name.clone(), online: None, bonds: r.bonds.clone(), removing: true });
        listed.chain(rest).collect()
    }

    /// Починає прибирати приєднаний комп’ютер. Список веде сервер: комп’ютер прибрано, лише коли він це
    /// підтвердить ([`Self::take_removed`]), а доти команда повторюється. `false` — зв’язку зараз немає. Помилка —
    /// видалення не записалося, тож перезапуску не переживе.
    pub fn remove_computer(&self, device: &str) -> Result<bool> {
        let mut inner = self.inner();
        let Some(Computer { name, bonds, .. }) = inner.computers.iter().find(|c| c.device == device).cloned() else { return Ok(true) };
        let sent = inner.out.as_ref().is_some_and(|out| out.send(json!({"t": "remove", "bonds": bonds})).is_ok());
        // Давніша команда про інші зв’язки цього комп’ютера лишається окремою.
        if !inner.saved.removing.iter().any(|r| r.bonds == bonds) {
            inner.saved.removing.push(Removal { device: device.to_owned(), name, bonds });
        }
        save(&self.path, &inner.saved)?;
        Ok(sent)
    }

    /// Назви комп’ютерів, видалення яких сервер підтвердив від минулого виклику.
    pub fn take_removed(&self) -> Vec<String> {
        std::mem::take(&mut self.inner().removed)
    }

    /// Комп’ютери, про додавання яких людина ще не відповіла: не закрила сповіщення й не прибрала.
    pub fn added(&self) -> Vec<Computer> {
        let inner = self.inner();
        let known = |c: &Computer| c.bonds.iter().all(|b| inner.saved.seen.contains(b)) || inner.saved.is_removing(c);
        inner.computers.iter().filter(|c| !known(c)).cloned().collect()
    }

    /// Людина закрила сповіщення про доданий комп’ютер; `news` — про які саме зв’язки воно було
    /// ([`Computer::news`]). Доданий відтоді знову лишається новиною.
    pub fn saw(&self, device: &str, news: u64) {
        let mut inner = self.inner();
        let Some(bonds) = inner.computers.iter().find(|c| c.device == device && c.news() == news).map(|c| c.bonds.clone()) else { return };
        let new: Vec<_> = bonds.into_iter().filter(|b| !inner.saved.seen.contains(b)).collect();
        if !new.is_empty() {
            inner.saved.seen.extend(new);
            // Не записалося — скажемо ще раз після перезапуску.
            let _ = save(&self.path, &inner.saved);
        }
    }

    // ---------- для зв’язку ----------

    /// Комп’ютери групи: приєднані до цього й ті, до яких приєднано цей. Усі назви — як у чаті, `name` — цього
    /// комп’ютера.
    pub(crate) fn listed(&self, name: &str, members: Vec<Computer>, homes: &[HomeName]) {
        {
            let mut inner = self.inner();
            inner.computers = members.into_iter().map(|c| Computer { name: plain(&c.name), ..c }).collect();
            inner.label = Some(plain(name));
            let before = (inner.saved.grants.clone(), inner.saved.seen.len(), inner.saved.removing.len());
            let Inner { saved, computers, removed, .. } = &mut *inner;
            let listed = |bond: &String| computers.iter().any(|c| c.bonds.contains(bond));
            saved.seen.retain(listed);
            let done = saved.removing.extract_if(.., |r| !r.bonds.iter().any(listed));
            // Доданий тим часом знову доступ має: про нього скаже сповіщення про додавання.
            removed.extend(done.filter(|r| !computers.iter().any(|c| c.device == r.device)).map(|r| r.name));
            for home in homes {
                if let Some(found) = inner.saved.grants.iter_mut().find(|g| g.id == home.grant) {
                    found.via = Some(plain(&home.name));
                    found.label = Some(plain(&home.label));
                }
            }
            if (&inner.saved.grants, inner.saved.seen.len(), inner.saved.removing.len()) != (&before.0, before.1, before.2) {
                let _ = save(&self.path, &inner.saved);
            }
        }
        self.notify();
    }

    pub(crate) fn on_change(&self, changed: Arc<dyn Fn() + Send + Sync>) {
        self.inner().changed = Some(changed);
    }

    pub(crate) fn connected(&self, out: UnboundedSender<Value>) {
        let mut inner = self.inner();
        inner.out = Some(out);
        inner.google.connected();
    }

    /// Видалення, яких сервер ще не підтвердив: попередня команда могла загубитися разом зі зв’язком. Дозволи
    /// повторювати не треба: невідомий тут відкликає [`Self::synced`].
    pub(crate) fn repeat_removals(&self) {
        let inner = self.inner();
        let Some(out) = &inner.out else { return };
        for removal in &inner.saved.removing {
            let _ = out.send(json!({"t": "remove", "bonds": removal.bonds}));
        }
    }

    /// Разом зі зв’язком зникають код і запит: відповісти на них уже нікому. Запит сервер повторить.
    pub(crate) fn disconnected(&self) {
        let mut inner = self.inner();
        (inner.out, inner.code, inner.pending) = (None, None, None);
        inner.requests.clear();
        inner.google.disconnected();
        for computer in &mut inner.computers {
            computer.online = None;
        }
    }

    /// Чи може цей дозвіл редагувати; `None` — такого дозволу немає, і звертатися не можна.
    pub(crate) fn access(&self, grant: Option<&str>) -> Option<bool> {
        let mut inner = self.inner();
        let found = inner.saved.grants.iter_mut().find(|g| Some(g.id.as_str()) == grant)?;
        let now = now();
        let stale = found.used.is_none_or(|used| now.saturating_sub(used) >= USED_STEP);
        let first = !std::mem::replace(&mut found.active, true);
        let edit = found.edit;
        if stale || first {
            found.used = Some(now);
            // Час останнього запиту — лише для показу.
            let _ = save(&self.path, &inner.saved);
            drop(inner);
            self.notify();
        }
        Some(edit)
    }

    fn notify(&self) {
        let changed = self.inner().changed.clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    pub(crate) fn code_reply(&self, hash: &str, expires_in: Option<u64>) {
        {
            let mut inner = self.inner();
            let Some((_, code)) = inner.pending.take_if(|(h, _)| h == hash) else { return };
            inner.code = Some(match expires_in {
                Some(seconds) => Code::Ready {
                    text: format!("{}-{}", &code[..4], &code[4..]),
                    until: Instant::now() + Duration::from_secs(seconds.min(3600)),
                },
                None => Code::Refused,
            });
        }
        self.notify();
    }

    pub(crate) fn asked(&self, request: AccessRequest) {
        {
            let mut inner = self.inner();
            // Код уже використано.
            (inner.code, inner.pending) = (None, None);
            // Запит того самого виду замінює попередній: сервер теж пам’ятає лише останній.
            inner.requests.retain(|r| r.computer.is_some() != request.computer.is_some());
            inner.requests.push(AccessRequest {
                client: plain(&request.client),
                host: plain(&request.host),
                redirect: plain(&request.redirect),
                country: Some(request.country).filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase())).unwrap_or_default(),
                until: request.until.min(Instant::now() + Duration::from_secs(600)),
                computer: request.computer.as_deref().map(plain),
                ..request
            });
        }
        self.notify();
    }

    /// Вхід на сервері вже застарів.
    pub(crate) fn gone(&self, id: &str) {
        self.inner().requests.retain(|r| r.id != id);
        self.notify();
    }

    /// Дозволи, чинні на сервері. Невідомі тут — відключені без зв’язку або чужі: їх треба відкликати.
    pub(crate) fn synced(&self, ids: &[String]) {
        {
            let mut inner = self.inner();
            let before = inner.saved.grants.clone();
            let now = now();
            for grant in &mut inner.saved.grants {
                grant.active |= ids.contains(&grant.id);
            }
            inner.saved.grants.retain(|g| {
                ids.contains(&g.id) || (!g.active && now.saturating_sub(g.created) < UNFINISHED)
            });
            let unknown: Vec<_> = ids.iter().filter(|id| !inner.saved.grants.iter().any(|g| g.id == **id)).collect();
            if !unknown.is_empty()
                && let Some(out) = &inner.out
            {
                let _ = out.send(json!({"t": "revoke", "ids": unknown}));
            }
            if inner.saved.grants != before {
                let _ = save(&self.path, &inner.saved);
            }
        }
        self.notify();
    }
}

fn save(path: &Path, saved: &Saved) -> Result<()> {
    let parent = path.parent().context("немає каталогу конфігурації")?;
    std::fs::create_dir_all(parent)?;
    Ok(paths::atomic::write_private(path, &serde_json::to_vec_pretty(saved)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    fn account(dir: &Path) -> (Account, UnboundedReceiver<Value>) {
        let account = Account::open(&dir.join("mcp-claude.json"), &Address::parse("wss://a.example").unwrap()).unwrap();
        let (out, sent) = unbounded_channel();
        account.connected(out);
        (account, sent)
    }

    fn ask(account: &Account, id: &str) {
        account.asked(AccessRequest {
            id: id.into(),
            client: "Claude\u{202e}\n".into(),
            host: "claude.ai".into(),
            redirect: "claude.ai".into(),
            country: "UA".into(),
            number: 42,
            until: Instant::now() + Duration::from_secs(60),
            computer: None,
        });
    }

    fn computer(name: &str, bond: &str) -> Computer {
        Computer { device: "d".into(), name: name.into(), online: Some(true), bonds: vec![bond.into()], removing: false }
    }

    fn ask_join(account: &Account, id: &str) {
        account.asked(AccessRequest {
            id: id.into(),
            client: String::new(),
            host: String::new(),
            redirect: String::new(),
            country: String::new(),
            number: 17,
            until: Instant::now() + Duration::from_secs(60),
            computer: Some("Li\nnux\u{202e}".into()),
        });
    }

    #[test]
    fn a_chat_of_another_computer_gets_only_what_the_person_here_allows() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        ask_join(&account, "j");
        ask(&account, "a");
        // Два різні запити не витісняють один одного.
        assert_eq!(account.request().unwrap().computer.as_deref(), Some("Linux"));
        account.answer("j", Answer::Edit).unwrap();
        let reply = sent.try_recv().unwrap();
        let grant = reply["grant"].as_str().unwrap().to_owned();
        assert_eq!(reply, json!({"t": "join_reply", "id": "j", "grant": grant}));
        assert_eq!(account.request().unwrap().id, "a");
        account.synced(std::slice::from_ref(&grant));
        assert_eq!(account.grants()[0].via.as_deref(), Some("Linux"));
        assert_eq!(account.access(Some(&grant)), Some(true));
        account.listed("PC", Vec::new(), &[HomeName { grant: grant.clone(), name: "Майстерня".into(), label: "PC 2".into() }]);
        let shown = &account.grants()[0];
        assert_eq!((shown.via.as_deref(), shown.label.as_deref()), (Some("Майстерня"), Some("PC 2")));
        // Назву, яку бачить чат, дає сервер; своя лишається для редагування.
        assert_eq!((account.label().as_str(), account.name().as_str()), ("PC", default_name()));
        account.disconnect(&grant).unwrap();
        assert_eq!(sent.try_recv().unwrap(), json!({"t": "revoke", "ids": [grant]}));

        ask_join(&account, "k");
        account.answer("k", Answer::Deny).unwrap();
        assert_eq!(sent.try_recv().unwrap(), json!({"t": "join_reply", "id": "k", "grant": null}));
        assert!(account.inner().saved.grants.is_empty());
    }

    #[test]
    fn the_person_learns_about_each_added_computer_until_they_respond() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        let one = || vec![computer("Windows\n", "first")];
        account.listed("PC", one(), &[]);
        assert_eq!(account.added()[0].name, "Windows");
        // Показати мало: доки людина не відповіла, про нього скажуть і після перезапуску.
        account.listed("PC", one(), &[]);
        assert_eq!(self::account(dir.path()).0.added().len(), 0, "без переліку сервера казати ні про що");
        assert_eq!(account.added().len(), 1);
        account.saw("d", computer("", "first").news());
        account.listed("PC", one(), &[]);
        assert!(account.added().is_empty());
        // Після перезапуску — теж, а доданий удруге — знову новина.
        let (again, _sent) = self::account(dir.path());
        again.listed("PC", one(), &[]);
        assert!(again.added().is_empty());
        // Прибрали й додали, доки Slicenv був вимкнений: проміжного переліку він не бачив.
        again.listed("PC", vec![computer("Windows", "second")], &[]);
        assert_eq!(again.added().len(), 1);
        // Старе сповіщення ще було відкрите: його хрестик нового зв’язку не стосується.
        again.saw("d", computer("", "first").news());
        assert_eq!(again.added().len(), 1);
        again.saw("d", computer("", "second").news());
        assert!(again.added().is_empty());
        // Додав ще й інший чат.
        let both = Computer { bonds: vec!["second".into(), "third".into()], ..computer("Windows", "") };
        again.listed("PC", vec![both], &[]);
        assert_eq!(again.added().len(), 1);
        let _ = sent.try_recv();
    }

    #[test]
    fn a_computer_is_removed_only_when_the_server_confirms() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        let one = || vec![computer("Windows", "first")];
        let remove = json!({"t": "remove", "bonds": ["first"]});
        account.listed("PC", one(), &[]);
        assert!(account.remove_computer("d").unwrap());
        assert_eq!(sent.try_recv().unwrap(), remove);
        assert!(account.computers()[0].removing && account.take_removed().is_empty() && account.added().is_empty());
        // Перелік, який сервер надіслав раніше, ніж прочитав команду, — не підтвердження.
        account.listed("PC", one(), &[]);
        assert!(account.computers()[0].removing && account.take_removed().is_empty());

        // Команда загубилася з обривом: після перезапуску вона в списку, а після підключення йде знову.
        account.disconnected();
        assert!(!account.remove_computer("d").unwrap(), "зв’язку немає");
        let (account, mut sent) = self::account(dir.path());
        assert_eq!(account.computers(), [Computer { online: None, removing: true, ..computer("Windows", "first") }]);
        account.repeat_removals();
        assert_eq!(sent.try_recv().unwrap(), remove);
        account.listed("PC", Vec::new(), &[]);
        assert!(account.computers().is_empty());
        assert_eq!((account.take_removed(), account.take_removed()), (vec!["Windows".to_owned()], Vec::new()));
        account.repeat_removals();
        assert!(sent.try_recv().is_err(), "підтверджене не повторюється");
        // Той самий комп’ютер, доданий знову, — звичайний.
        account.listed("PC", one(), &[]);
        assert!(!account.computers()[0].removing && account.added().len() == 1);
    }

    #[test]
    fn an_old_removal_does_not_touch_a_computer_added_again() {
        let dir = tempfile::tempdir().unwrap();
        let (account, _sent) = account(dir.path());
        account.listed("PC", vec![computer("Windows", "first")], &[]);
        account.remove_computer("d").unwrap();
        // Підтвердження загубилося, а комп’ютер тим часом додали знову.
        account.disconnected();
        let (account, mut sent) = self::account(dir.path());
        account.repeat_removals();
        assert_eq!(sent.try_recv().unwrap(), json!({"t": "remove", "bonds": ["first"]}));
        account.listed("PC", vec![computer("Windows", "second")], &[]);
        assert!(!account.computers()[0].removing && account.added().len() == 1);
        assert!(account.take_removed().is_empty(), "доступ до нього знову є");
        account.repeat_removals();
        assert!(sent.try_recv().is_err());
    }

    /// «Відключити» діє тут одразу, а серверу повторюється, доки він не забуде дозволу.
    #[test]
    fn a_lost_disconnect_is_repeated_until_the_server_forgets() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        ask(&account, "a");
        account.answer("a", Answer::View).unwrap();
        let grant = sent.try_recv().unwrap()["grant"].as_str().unwrap().to_owned();
        account.synced(std::slice::from_ref(&grant));
        account.disconnect(&grant).unwrap();
        let revoke = json!({"t": "revoke", "ids": [grant]});
        assert_eq!((account.access(Some(&grant)), sent.try_recv().unwrap()), (None, revoke.clone()));
        for _ in 0..2 {
            account.disconnected();
            let (out, mut sent) = unbounded_channel();
            account.connected(out);
            account.synced(std::slice::from_ref(&grant));
            assert_eq!((account.access(Some(&grant)), sent.try_recv().unwrap()), (None, revoke.clone()));
            account.synced(&[]);
            assert!(sent.try_recv().is_err());
        }
    }

    #[test]
    fn the_computer_name_is_short_and_plain() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        // Сервер ще нічого не сказав.
        assert_eq!((account.name().as_str(), account.label().as_str()), (default_name(), default_name()));
        account.set_name(&format!("  Мій\n\u{202e}ПК\u{7} {}", "я".repeat(60))).unwrap();
        assert!(account.name().starts_with("Мій ПК яя") && account.name().chars().count() <= NAME_CHARS);
        assert_eq!(sent.try_recv().unwrap(), json!({"t": "name", "name": account.name()}));
        let name = account.name();
        let (account, _sent) = self::account(dir.path());
        assert_eq!(account.name(), name);
        account.set_name(" \u{200b} ").unwrap();
        assert_eq!(account.name(), default_name());
    }

    #[test]
    fn the_plugin_uses_the_same_server() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../integrations/claude-plugin/.mcp.json");
        let config: Value = serde_json::from_slice(&std::fs::read(root).unwrap()).unwrap();
        assert_eq!(config["mcpServers"]["slicenv"]["url"], format!("{SHARED_SERVER}/mcp"));
        assert_eq!(Address::parse(SHARED_SERVER).unwrap().connector_url(), format!("{SHARED_SERVER}/mcp"));
    }

    #[test]
    fn codes_have_no_lookalikes_and_do_not_repeat() {
        let codes: std::collections::HashSet<_> = (0..500).map(|_| new_code().unwrap()).collect();
        assert_eq!(codes.len(), 500);
        assert!(codes.iter().all(|c| c.len() == 8 && c.bytes().all(|b| ALPHABET.contains(&b))));
        let used: std::collections::HashSet<_> = codes.iter().flat_map(|c| c.chars()).collect();
        assert_eq!(used.len(), ALPHABET.len());
    }

    #[test]
    fn a_code_is_shown_only_after_the_server_took_it() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        assert!(account.request_code().unwrap());
        assert_eq!(account.code(), Some(Code::Requested));
        let hash = sent.try_recv().unwrap()["hash"].as_str().unwrap().to_owned();
        account.code_reply("інший", Some(300));
        assert_eq!(account.code(), Some(Code::Requested));
        account.code_reply(&hash, Some(300));
        let Some(Code::Ready { text, .. }) = account.code() else { panic!() };
        // Сервер отримує лише хеш.
        assert_eq!(sha256_hex(&format!("slicenv-code:{}", text.replace('-', ""))), hash);
        account.cancel_code();
        assert_eq!((account.code(), sent.try_recv().unwrap()["hash"].clone()), (None, Value::Null));
        account.request_code().unwrap();
        let hash = sent.try_recv().unwrap()["hash"].as_str().unwrap().to_owned();
        account.code_reply(&hash, Some(0));
        assert_eq!(account.code(), None);
        account.disconnected();
        assert!(!account.request_code().unwrap());
    }

    #[test]
    fn only_a_person_grants_access_and_disconnecting_works_offline() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        ask(&account, "a");
        assert_eq!(account.request().unwrap().client, "Claude");
        account.answer("a", Answer::Deny).unwrap();
        assert_eq!(sent.try_recv().unwrap(), json!({"t": "auth_reply", "id": "a", "grant": null}));
        assert!(account.answer("a", Answer::View).is_err(), "на запит відповідають раз");
        ask(&account, "b");
        assert!(account.answer("a", Answer::View).is_err(), "застарілий діалог не схвалює нового запиту");
        account.answer("b", Answer::View).unwrap();
        let grant = sent.try_recv().unwrap()["grant"].as_str().unwrap().to_owned();
        assert!(account.grants().is_empty(), "вхід ще не завершено");
        account.synced(std::slice::from_ref(&grant));
        assert_eq!(account.grants().len(), 1);
        assert_eq!(account.access(Some(&grant)), Some(false));
        assert_eq!((account.access(Some("чужий")), account.access(None)), (None, None));

        account.disconnected();
        account.disconnect(&grant).unwrap();
        assert_eq!(account.access(Some(&grant)), None);
        // Після перезапуску — той самий пристрій, а сервер дізнається про відключення.
        let id = account.credentials().device_id().to_owned();
        let (account, mut sent) = self::account(dir.path());
        assert_eq!(account.credentials().device_id(), id);
        account.synced(std::slice::from_ref(&grant));
        assert_eq!(sent.try_recv().unwrap(), json!({"t": "revoke", "ids": [grant]}));
        assert!(account.grants().is_empty());
        #[cfg(unix)]
        assert_eq!(paths::fs_mode::mode(&std::fs::metadata(dir.path().join("mcp-claude.json")).unwrap()), Some(0o600));
    }

    #[test]
    fn editing_is_a_choice_for_each_chat() {
        let dir = tempfile::tempdir().unwrap();
        let (account, mut sent) = account(dir.path());
        let mut connect = |id: &str, answer| {
            ask(&account, id);
            account.answer(id, answer).unwrap();
            sent.try_recv().unwrap()["grant"].as_str().unwrap().to_owned()
        };
        let view = connect("a", Answer::View);
        assert!(!account.any_edit());
        let edit = connect("b", Answer::Edit);
        assert_eq!((account.access(Some(&view)), account.access(Some(&edit))), (Some(false), Some(true)));
        account.set_edit(&view, true).unwrap();
        account.set_edit(&edit, false).unwrap();
        account.set_edit("чужий", true).unwrap();
        // Вибір переживає перезапуск, а файл попередньої версії без нього — це «лише дивитися».
        let (account, _sent) = self::account(dir.path());
        assert_eq!((account.access(Some(&view)), account.access(Some(&edit))), (Some(true), Some(false)));
        let path = dir.path().join("mcp-claude.json");
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for grant in saved["grants"].as_array_mut().unwrap() {
            grant.as_object_mut().unwrap().remove("edit");
        }
        std::fs::write(&path, saved.to_string()).unwrap();
        let (account, _sent) = self::account(dir.path());
        assert_eq!(account.access(Some(&view)), Some(false));
        // Диск не пише: дозволити не вийде, а заборонити — так.
        account.set_edit(&edit, true).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(account.set_edit(&view, true).is_err() && account.set_edit(&edit, false).is_err());
        assert!(!account.any_edit());
    }

    #[test]
    fn an_expired_request_cannot_be_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let (account, _sent) = account(dir.path());
        ask(&account, "a");
        account.inner().requests[0].until = Instant::now();
        assert!(account.answer("a", Answer::View).is_err());
        assert_eq!(account.request(), None);
        ask(&account, "b");
        account.gone("b");
        assert_eq!(account.request(), None);
    }
}
