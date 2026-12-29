//! Сповіщення про нову версію Slicenv: запит до GitHub не частіше разу на добу й спокійна смуга на
//! «Головній». Slicenv лише повідомляє й відкриває сторінку випуску: файлів не завантажує й не замінює.
//!
//! Запит — `releases/latest` через [`cloud::http::Transport`]: чернеток і pre-release GitHub там не
//! віддає, а позначені так усе одно відкидаються. Час спроби записується **до** запиту, тож після
//! помилки чи без мережі наступна автоматична спроба — теж за добу. Режим «Повністю офлайн»
//! зупиняє перевірку ще до транспорту. Способи встановлення — [`Install`].
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use cloud::http::{Request, Response, Transport};
use gpui::{AnyElement, ClipboardItem, Context, FontWeight, div, prelude::*, px};
use serde::{Deserialize, Serialize};

use crate::{
    i18n::tr,
    preferences,
    theme::{self, zed},
    ui::{self, IconName, Tooltip},
    widgets,
    workspace::Workspace,
};

const LATEST: &str = "https://api.github.com/repos/arximus88/slicenv/releases/latest";
const PAGE: &str = "https://github.com/arximus88/slicenv/releases/tag/";
/// `off` — без мережі; інакше файл із відповіддю GitHub замість запиту (docs/TESTING.md).
const ENV: &str = "SLICENV_UPDATE_CHECK";
/// Спосіб встановлення для знімків: `aur`, `deb`, `rpm`, `flatpak`, `snap`, `nix`, `other`, `direct`.
const ENV_INSTALL: &str = "SLICENV_UPDATE_INSTALL";

const DAY: u64 = 24 * 60 * 60;
const WEEK: u64 = 7 * DAY;
/// Пауза після запуску: спершу вікно, профілі й бібліотека.
const START_DELAY: Duration = Duration::from_secs(5);
/// Як часто дивитися на годинник, поки вікно відкрите; запит — лише коли минула доба.
const TICK: Duration = Duration::from_secs(60 * 60);
const TIMEOUT_SECS: u32 = 15;
const MAX_RESPONSE: u64 = 1024 * 1024;
/// Скільки пунктів «Що нового» показувати і якої довжини.
const NOTES: usize = 3;
const NOTE_CHARS: usize = 110;

// ---- версії ----

/// `v0.10.0` → `[0, 10, 0]`; будь-що інше (суфікс `-rc.1`, два числа) — `None`.
fn version(tag: &str) -> Option<[u64; 3]> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut next = || {
        let part = parts.next()?;
        (!part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse().ok())?
    };
    let out = [next()?, next()?, next()?];
    parts.next().is_none().then_some(out)
}

/// Чи новіший випуск за цю збірку. Тестова збірка (`0.3.1-rc.1`) старша за випуск із тим самим номером.
fn newer(tag: &str, current: &str) -> bool {
    let core = current.split(['-', '+']).next().unwrap_or(current);
    let (Some(latest), Some(own)) = (version(tag), version(core)) else { return false };
    latest > own || (latest == own && test_build(current))
}

fn test_build(current: &str) -> bool {
    current.contains('-')
}

// ---- відповідь GitHub ----

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Release {
    tag: String,
    /// Пункти «Що нового» простим текстом.
    notes: Vec<String>,
    /// Назви пакетів `.deb` і `.rpm` для цього процесора — для команди встановлення.
    packages: Vec<String>,
}

impl Release {
    /// Номер для показу; тег уже перевірено під час розбору або [`newer`].
    fn number(&self) -> &str {
        self.tag.strip_prefix('v').unwrap_or(&self.tag)
    }
    /// Сторінка випуску складається з перевіреного тегу, а не береться з відповіді.
    fn page(&self) -> Option<String> {
        version(&self.tag).map(|_| format!("{PAGE}{}", self.tag))
    }
    fn package(&self, extension: &str) -> Option<&str> {
        self.packages.iter().map(String::as_str).find(|name| package_name(name) && name.ends_with(extension))
    }
}

/// Назва файлу, яку можна безпечно підставити в команду, і для цього процесора.
fn package_name(name: &str) -> bool {
    let arch: &[&str] = if cfg!(target_arch = "aarch64") { &["arm64", "aarch64"] } else { &["amd64", "x86_64"] };
    name.starts_with("slicenv")
        && name.len() <= 100
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && arch.iter().any(|a| name.contains(a))
}

fn parse(body: &[u8]) -> Result<Release> {
    let v: serde_json::Value = serde_json::from_slice(body).context("відповідь GitHub не JSON")?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    ensure!(
        v["draft"] != true && v["prerelease"] != true && version(tag).is_some(),
        "На GitHub немає відомостей про останній випуск Slicenv."
    );
    Ok(Release {
        tag: tag.to_owned(),
        notes: whats_new(v["body"].as_str().unwrap_or_default()),
        packages: v["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a["name"].as_str())
            .filter(|n| package_name(n) && (n.ends_with(".deb") || n.ends_with(".rpm")))
            .map(str::to_owned)
            .collect(),
    })
}

/// Останній випуск. Режим офлайн — помилка ще до транспорту.
fn latest(transport: &dyn Transport) -> Result<Release> {
    paths::offline::ensure_online()?;
    // Жодних відомостей про людину, комп’ютер чи версію: лише загальна назва програми.
    let headers = [
        ("Accept".to_owned(), "application/vnd.github+json".to_owned()),
        ("User-Agent".to_owned(), "slicenv".to_owned()),
    ];
    let response = transport.request(&Request {
        timeout_secs: TIMEOUT_SECS,
        max_bytes: MAX_RESPONSE,
        ..Request::get(LATEST, &headers)
    })?;
    match response.status {
        200 => parse(&response.body),
        403 | 429 => bail!("GitHub тимчасово обмежив запити — спробуйте за кілька хвилин"),
        404 => bail!("На GitHub немає відомостей про останній випуск Slicenv."),
        _ => bail!("GitHub не відповів на запит про останній випуск. Спробуйте пізніше."),
    }
}

/// Відповідь із файлу `SLICENV_UPDATE_CHECK`; файлу немає — як без мережі.
struct Recorded(PathBuf);

impl Transport for Recorded {
    fn request(&self, _: &Request<'_>) -> Result<Response> {
        let body = std::fs::read(&self.0).map_err(|_| cloud::http::Unreachable)?;
        Ok(Response { status: 200, headers: Vec::new(), body })
    }
    fn download(
        &self,
        _: &str,
        _: &[(String, String)],
        _: u64,
        _: &mut dyn std::io::Write,
        _: &mut dyn FnMut(u64),
        _: &std::sync::atomic::AtomicBool,
    ) -> Result<u64> {
        bail!("no downloads here")
    }
}

/// Звідки брати відповідь.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    GitHub,
    File(PathBuf),
    Off,
}

impl Source {
    fn current() -> Self {
        match paths::env(ENV) {
            None => Source::GitHub,
            Some(v) if v.is_empty() || v == "off" => Source::Off,
            Some(file) => Source::File(file.into()),
        }
    }
    fn latest(&self) -> Result<Release> {
        match self {
            Source::GitHub => latest(&cloud::http::Curl),
            Source::File(file) => latest(&Recorded(file.clone())),
            Source::Off => Err(anyhow!("Перевірку нових версій вимкнено змінною середовища SLICENV_UPDATE_CHECK.")),
        }
    }
}

// ---- «Що нового» ----

/// Перші пункти розділу «What’s new» простим текстом: у пункті — виділений початок або перше речення.
fn whats_new(body: &str) -> Vec<String> {
    let heading = |line: &str| {
        let level = line.bytes().take_while(|b| *b == b'#').count();
        (level > 0 && line[level..].starts_with(' ')).then_some(level)
    };
    let mut section = None;
    let mut out = Vec::new();
    for line in body.lines() {
        if let Some(level) = heading(line) {
            let title = line[level..].trim().to_lowercase().replace('’', "'");
            match section {
                None if title.starts_with("what's new") => section = Some(level),
                Some(open) if level <= open => break,
                _ => {}
            }
            continue;
        }
        let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).filter(|_| section.is_some()) else {
            continue;
        };
        let item = item.trim();
        let lead = item.strip_prefix("**").and_then(|rest| rest.split_once("**")).map(|(lead, _)| lead);
        let text = plain(lead.unwrap_or(item));
        let sentence = text.split_inclusive(". ").next().unwrap_or_default().trim().trim_end_matches(['.', ':']);
        if sentence.is_empty() {
            continue;
        }
        out.push(if sentence.chars().count() > NOTE_CHARS {
            format!("{}…", sentence.chars().take(NOTE_CHARS).collect::<String>().trim_end())
        } else {
            sentence.to_owned()
        });
        if out.len() == NOTES {
            break;
        }
    }
    out
}

/// Markdown → текст: зображення й теги HTML зникають, від посилання лишається підпис.
fn plain(source: &str) -> String {
    let mut out = String::new();
    let mut rest = source;
    while let Some(c) = rest.chars().next() {
        let image = rest.starts_with("![");
        if (image || c == '[')
            && let Some((label, after)) = rest[if image { 2 } else { 1 }..].split_once("](")
            && let Some((_, after)) = after.split_once(')')
        {
            if !image {
                out.push_str(&plain(label));
            }
            rest = after;
            continue;
        }
        if c == '<'
            && rest[1..].starts_with(|n: char| n.is_ascii_alphabetic() || matches!(n, '/' | '!'))
            && let Some((_, after)) = rest.split_once('>')
        {
            rest = after;
            continue;
        }
        // Керівні символи й перемикачі напрямку тексту могли б підмінити вигляд рядка.
        let hidden = c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
        if !hidden && !matches!(c, '*' | '`') {
            out.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---- пам’ять між запусками ----

/// `update-check.json` у каталозі стану: час спроби, знайдений випуск і відповіді людини.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Memory {
    /// Остання спроба, автоматична чи ручна (секунди Unix).
    checked: u64,
    latest: Option<Release>,
    /// «Пропустити цю версію»: тег.
    skipped: Option<String>,
    /// «Нагадати пізніше»: коли натиснуто (секунди Unix).
    snoozed: Option<u64>,
}

impl Memory {
    fn path() -> PathBuf {
        paths::state_dir().join("update-check.json")
    }
    fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn save(&self, path: &Path) -> Result<()> {
        std::fs::create_dir_all(path.parent().context("no parent")?)?;
        Ok(paths::atomic::write_private(path, &serde_json::to_vec_pretty(self)?)?)
    }
    /// Час у майбутньому означає, що годинник переводили: такому запису не вірити.
    fn due(&self, now: u64) -> bool {
        now < self.checked || now - self.checked >= DAY
    }
    /// Випуск, про який варто сказати на «Головній».
    fn notice(&self, current: &str, now: u64) -> Option<&Release> {
        let snoozed = self.snoozed.is_some_and(|at| at <= now && now - at < WEEK);
        self.latest
            .as_ref()
            .filter(|r| !test_build(current) && newer(&r.tag, current) && self.skipped.as_ref() != Some(&r.tag) && !snoozed)
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Чи можна питати GitHub без прохання людини.
#[derive(Clone, Copy, Debug)]
struct Gate {
    /// «Перевіряти нові версії».
    enabled: bool,
    /// До кінця першого майстра програма сама в інтернет не ходить (docs/OFFLINE.md).
    wizard_done: bool,
    test_build: bool,
}

/// Одна автоматична спроба: `None` — питати не можна або ще рано. Час спроби записано до запиту;
/// якщо записати не вдалося, запиту немає, інакше він ішов би щогодини.
fn attempt(memory: &mut Memory, gate: Gate, now: u64, path: &Path) -> Option<()> {
    if !gate.enabled || !gate.wizard_done || gate.test_build || paths::offline::active() || !memory.due(now) {
        return None;
    }
    let previous = std::mem::replace(&mut memory.checked, now);
    if let Err(e) = memory.save(path) {
        memory.checked = previous;
        eprintln!("Slicenv: update check: {e:#}");
        return None;
    }
    Some(())
}

// ---- спосіб встановлення ----

/// Як Slicenv потрапив на комп’ютер. Визначається за шляхом програми й базою менеджера пакетів,
/// а не за назвою дистрибутива.
#[derive(Clone, Debug, PartialEq)]
enum Install {
    /// Архів, AppImage, Windows, macOS, власна збірка: сторінка випуску.
    Direct,
    Flatpak,
    Snap,
    Nix,
    /// Пакет AUR і помічник, якщо він установлений.
    Aur { package: String, helper: Option<&'static str> },
    Deb,
    /// Команда, що ставить файл `.rpm`: `dnf` або `zypper`.
    Rpm { tool: Option<&'static str> },
    /// Інший пакет, відомий `pacman`.
    Other,
}

/// Система очима [`detect_with`]; у тестах — вигадана.
struct Host<'a> {
    env: &'a dyn Fn(&str) -> Option<String>,
    /// Вивід команди, якщо вона завершилась успішно.
    run: &'a dyn Fn(&str, &[&str]) -> Option<String>,
    has: &'a dyn Fn(&str) -> bool,
}

impl Install {
    /// Запускає менеджери пакетів — лише у фоні й лише коли є про що повідомити.
    fn detect() -> Self {
        if let Some(demo) = paths::env(ENV_INSTALL).and_then(|v| Self::demo(v.to_str()?)) {
            return demo;
        }
        if !cfg!(target_os = "linux") {
            return Install::Direct;
        }
        let Ok(exe) = std::env::current_exe() else { return Install::Direct };
        Self::detect_with(
            &exe.to_string_lossy(),
            &Host {
                env: &|k| std::env::var(k).ok().filter(|v| !v.is_empty()),
                run: &|program, args| {
                    let out = paths::host::command(program).args(args).env("LC_ALL", "C").output().ok()?;
                    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                },
                has: &|program| {
                    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
                },
            },
        )
    }

    fn detect_with(exe: &str, host: &Host<'_>) -> Self {
        // Програму вже оновили, а запущено ще стару: Linux дописує до шляху цю позначку.
        let exe = exe.strip_suffix(" (deleted)").unwrap_or(exe);
        // Самих змінних замало: їх успадковують програми, запущені з чужого Flatpak чи Snap.
        if exe.starts_with("/app/") && (host.env)("FLATPAK_ID").as_deref() == Some("app.borys.slicenv") {
            return Install::Flatpak;
        }
        if (host.env)("SNAP_NAME").as_deref() == Some("slicenv")
            && (host.env)("SNAP").is_some_and(|root| Path::new(exe).starts_with(root))
        {
            return Install::Snap;
        }
        if exe.starts_with("/nix/store/") {
            return Install::Nix;
        }
        if !exe.starts_with("/usr/") || exe.starts_with("/usr/local/") {
            return Install::Direct;
        }
        if let Some(package) = (host.run)("pacman", &["-Qoq", exe]).filter(|p| !p.is_empty()) {
            return if matches!(package.as_str(), "slicenv-bin" | "slicenv-git") {
                Install::Aur { package, helper: ["yay", "paru"].into_iter().find(|h| (host.has)(h)) }
            } else {
                Install::Other
            };
        }
        if (host.run)("dpkg-query", &["-S", exe]).is_some_and(|out| out.starts_with("slicenv:")) {
            return Install::Deb;
        }
        if (host.run)("rpm", &["-qf", "--queryformat", "%{NAME}", exe]).as_deref() == Some("slicenv") {
            return Install::Rpm { tool: ["dnf", "zypper"].into_iter().find(|t| (host.has)(t)) };
        }
        Install::Direct
    }

    fn demo(name: &str) -> Option<Self> {
        Some(match name {
            "direct" => Install::Direct,
            "flatpak" => Install::Flatpak,
            "snap" => Install::Snap,
            "nix" => Install::Nix,
            "aur" => Install::Aur { package: "slicenv-bin".into(), helper: Some("yay") },
            "deb" => Install::Deb,
            "rpm" => Install::Rpm { tool: Some("dnf") },
            "other" => Install::Other,
            _ => return None,
        })
    }

    /// Чи потрібна сторінка випуску. Сховища пакетів `.deb` і `.rpm` у Slicenv немає: новий файл
    /// береться лише звідти.
    fn needs_page(&self) -> bool {
        matches!(self, Install::Direct | Install::Deb | Install::Rpm { .. })
    }

    /// Пояснення й команда, якщо спосіб оновлення відомий напевно.
    fn advice(&self, release: &Release) -> Option<(String, Option<String>)> {
        let through = |name: &str| {
            crate::tr_format!("Slicenv установлено через {name}. Нова версія може з’явитися там пізніше, ніж на GitHub.")
        };
        let file = |kind: &str, command: Option<String>| {
            let text = if command.is_some() {
                crate::tr_format!("Slicenv установлено з пакета {kind}. Завантажте новий пакет і виконайте команду в теці, де він збережений.")
            } else {
                crate::tr_format!("Slicenv установлено з пакета {kind}. Завантажте новий пакет і встановіть його менеджером пакетів.")
            };
            (text, command)
        };
        Some(match self {
            Install::Direct => return None,
            Install::Flatpak => (through("Flatpak"), Some("flatpak update app.borys.slicenv".into())),
            Install::Snap => (through("Snap"), Some("sudo snap refresh slicenv".into())),
            Install::Nix => (tr("Slicenv установлено через Nix. Оновіть його в тому профілі або конфігурації, де його додано."), None),
            Install::Aur { package, helper } => (
                crate::tr_format!("Slicenv установлено з AUR, пакет {package}. Нова версія може з’явитися там пізніше, ніж на GitHub."),
                helper.map(|h| format!("{h} -S {package}")),
            ),
            Install::Deb => file(".deb", release.package(".deb").map(|f| format!("sudo apt install ./{f}"))),
            Install::Rpm { tool } => {
                file(".rpm", tool.and_then(|t| release.package(".rpm").map(|f| format!("sudo {t} install ./{f}"))))
            }
            Install::Other => (tr("Slicenv установлено менеджером пакетів системи. Оновіть його тим самим способом."), None),
        })
    }
}

// ---- стан вікна ----

/// Відповідь на «Перевірити зараз».
#[derive(Clone, Debug, Default, PartialEq)]
enum Manual {
    #[default]
    Idle,
    Checking,
    Current,
    /// Ця збірка новіша за останній випуск.
    Ahead(String),
    Available(Release),
    Failed(String),
}

#[derive(Default)]
pub(crate) struct Updates {
    memory: Memory,
    /// `None` — ще не визначено; смуга чекає, щоб кнопки в ній не мінялися.
    install: Option<Install>,
    detecting: bool,
    manual: Manual,
}

fn verdict(result: Result<Release>, current: &str) -> Manual {
    match result {
        Err(e) => Manual::Failed(crate::i18n::tr_error(&e)),
        Ok(r) if newer(&r.tag, current) => Manual::Available(r),
        Ok(r) if version(&r.tag) == version(current) => Manual::Current,
        Ok(r) => Manual::Ahead(r.number().to_owned()),
    }
}

const CURRENT: &str = env!("CARGO_PKG_VERSION");

impl Workspace {
    /// Після запуску й далі щогодини: чи минула доба від останньої перевірки.
    pub(crate) fn start_update_checks(&mut self, cx: &mut Context<Self>) {
        self.updates.memory = Memory::load(&Memory::path());
        cx.spawn(async move |this, cx| {
            let mut delay = START_DELAY;
            loop {
                cx.background_executor().timer(delay).await;
                delay = TICK;
                if this.update(cx, |ws, cx| ws.check_updates_quietly(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn check_updates_quietly(&mut self, cx: &mut Context<Self>) {
        self.prepare_update_notice(cx);
        let source = Source::current();
        // Збірка розробника до GitHub сама не звертається.
        if source == Source::Off || (cfg!(debug_assertions) && source == Source::GitHub) {
            return;
        }
        let gate = Gate {
            enabled: self.preferences.check_updates,
            wizard_done: self.preferences.wizard_done,
            test_build: test_build(CURRENT),
        };
        if self.updates.manual == Manual::Checking
            || attempt(&mut self.updates.memory, gate, now(), &Memory::path()).is_none()
        {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { source.latest() }).await;
            this.update(cx, |ws, cx| match result {
                Ok(release) => ws.remember_release(release, cx),
                // Людина нічого не просила: лише рядок у журналі.
                Err(e) => eprintln!("Slicenv: update check: {e:#}"),
            })
            .ok();
        })
        .detach();
    }

    /// «Перевірити зараз»: відповідь видно завжди, зокрема помилку.
    fn check_updates_now(&mut self, cx: &mut Context<Self>) {
        if self.updates.manual == Manual::Checking {
            return;
        }
        self.updates.manual = Manual::Checking;
        self.updates.memory.checked = now();
        self.save_updates();
        cx.notify();
        let source = Source::current();
        cx.spawn(async move |this, cx| {
            let (result, install) = cx
                .background_executor()
                .spawn(async move { (source.latest(), Install::detect()) })
                .await;
            this.update(cx, |ws, cx| {
                ws.updates.install = Some(install);
                if let Ok(release) = &result {
                    ws.remember_release(release.clone(), cx);
                }
                ws.updates.manual = verdict(result, CURRENT);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn remember_release(&mut self, release: Release, cx: &mut Context<Self>) {
        self.updates.memory.latest = Some(release);
        self.save_updates();
        self.prepare_update_notice(cx);
        cx.notify();
    }

    fn save_updates(&self) {
        if let Err(e) = self.updates.memory.save(&Memory::path()) {
            eprintln!("Slicenv: update check: {e:#}");
        }
    }

    /// Є про що сказати — у фоні визначити, як саме людина оновлює Slicenv.
    fn prepare_update_notice(&mut self, cx: &mut Context<Self>) {
        // Смуга, відкладена на тиждень, з’являється без нового запиту.
        cx.notify();
        if self.updates.install.is_some() || self.updates.detecting || self.pending_update().is_none() {
            return;
        }
        self.updates.detecting = true;
        cx.spawn(async move |this, cx| {
            let install = cx.background_executor().spawn(async { Install::detect() }).await;
            this.update(cx, |ws, cx| {
                ws.updates.detecting = false;
                ws.updates.install = Some(install);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn pending_update(&self) -> Option<&Release> {
        if !self.preferences.check_updates || ui::offline() {
            return None;
        }
        self.updates.memory.notice(CURRENT, now())
    }

    /// Номер версії у смузі на «Головній» — для `ui_state`.
    pub(crate) fn update_notice_version(&self) -> Option<&str> {
        self.updates.install.as_ref().and(self.pending_update()).map(Release::number)
    }

    fn snooze_update(&mut self, cx: &mut Context<Self>) {
        self.updates.memory.snoozed = Some(now());
        self.save_updates();
        cx.notify();
    }

    fn skip_update(&mut self, cx: &mut Context<Self>) {
        self.updates.memory.skipped = self.updates.memory.latest.as_ref().map(|r| r.tag.clone());
        self.save_updates();
        cx.notify();
    }

    fn toggle_update_checks(&mut self, cx: &mut Context<Self>) {
        self.preferences.check_updates = !self.preferences.check_updates;
        self.save_preferences(cx);
        self.prepare_update_notice(cx);
    }

    /// Смуга на «Головній»: що вийшло, що нового і що з цим зробити.
    pub(crate) fn update_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let z = zed();
        let install = self.updates.install.as_ref()?;
        let release = self.pending_update()?;
        let version = release.number();
        let notes = (!release.notes.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(1.))
                .text_xs()
                .text_color(z.text_muted)
                .child(tr("Що нового:"))
                .children(release.notes.iter().map(|note| {
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(div().flex_none().child("•"))
                        .child(div().flex_1().min_w_0().whitespace_normal().child(note.clone()))
                }))
        });
        Some(
            div()
                .flex()
                .flex_none()
                .items_start()
                .gap(px(8.))
                .px(px(16.))
                .py(px(8.))
                .border_b_1()
                .border_color(z.border_variant)
                .bg(z.accent.opacity(0.06))
                .child(ui::lead_icon(IconName::Info, z.accent, false))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(crate::tr_format!("Є нова версія {version}")),
                        )
                        .children(notes)
                        .children(advice("home-update-copy", install, release))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(8.))
                                // Без кнопки з рамкою підпис першої дії стоїть врівень із текстом.
                                .when(!install.needs_page(), |d| d.ml(px(-8.)))
                                .children(page_button("home-update-page", install, release))
                                .child(
                                    ui::ghost_button("home-update-later", None, "Нагадати пізніше")
                                        .tooltip(|window, cx| {
                                            Tooltip::new(tr("Сповіщення з’явиться знову через тиждень.")).build(window, cx)
                                        })
                                        .on_click(cx.listener(|ws, _, _, cx| ws.snooze_update(cx))),
                                )
                                .child(
                                    ui::ghost_button("home-update-skip", None, "Пропустити цю версію")
                                        .tooltip(|window, cx| {
                                            Tooltip::new(tr("Сповіщення з’явиться, коли вийде наступна версія.")).build(window, cx)
                                        })
                                        .on_click(cx.listener(|ws, _, _, cx| ws.skip_update(cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Рядки групи «Оновлення» в налаштуваннях.
    pub(crate) fn update_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let z = zed();
        let toggle = preferences::row(
            "Перевіряти нові версії",
            Some("Раз на добу Slicenv запитує на GitHub номер останнього випуску. GitHub отримує IP-адресу комп’ютера, як і під час відкриття сторінки в браузері. Інших відомостей про вас чи комп’ютер запит не містить."),
            widgets::switch("prefs-check-updates", self.preferences.check_updates)
                .on_click(cx.listener(|ws, _, _, cx| ws.toggle_update_checks(cx))),
        );
        if ui::offline() {
            return vec![
                toggle.into_any_element(),
                self.offline_note("prefs-updates-offline", "Нові версії не перевіряються в режимі офлайн.", cx)
                    .my(px(6.))
                    .into_any_element(),
            ];
        }
        let checking = self.updates.manual == Manual::Checking;
        let (icon, color, text) = match &self.updates.manual {
            Manual::Idle => (None, z.text_muted, tr("Перевірка виконується одразу, незалежно від перемикача.")),
            Manual::Checking => (None, z.text_muted, tr("Перевіряю…")),
            Manual::Current => (Some(IconName::Check), z.success, tr("У вас остання версія.")),
            Manual::Ahead(latest) => (
                Some(IconName::Check),
                z.success,
                crate::tr_format!("Ця збірка новіша за останній випуск {latest}."),
            ),
            Manual::Available(release) => {
                let version = release.number();
                (Some(IconName::Info), z.accent, crate::tr_format!("Є нова версія {version}"))
            }
            Manual::Failed(error) => {
                (Some(IconName::TriangleAlert), z.warning, crate::tr_format!("Перевірити не вдалося. {error}"))
            }
        };
        let status = div()
            .flex()
            .items_start()
            .gap(px(6.))
            .text_xs()
            .text_color(z.text_muted)
            .children(icon.map(|icon| ui::lead_icon(icon, color, true)))
            .child(div().flex_1().min_w_0().whitespace_normal().child(text));
        let found = match (&self.updates.manual, &self.updates.install) {
            (Manual::Available(release), Some(install)) => {
                let hint = advice("prefs-update-copy", install, release);
                let page = page_button("prefs-update-page", install, release);
                Some(div().flex().flex_col().items_start().gap(px(6.)).pt(px(4.)).children(hint).children(page))
            }
            _ => None,
        };
        let check = div()
            .flex()
            .items_start()
            .gap(px(16.))
            .py(px(5.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(div().text_sm().child(tr("Остання версія на GitHub")))
                    .child(status)
                    .children(found),
            )
            .child(
                preferences::action("prefs-check-now", Some(IconName::RefreshCw), "Перевірити зараз")
                    .when(checking, |d| d.opacity(0.5).cursor_default())
                    .when(!checking, |d| d.on_click(cx.listener(|ws, _, _, cx| ws.check_updates_now(cx)))),
            );
        vec![toggle.into_any_element(), check.into_any_element()]
    }
}

fn page_button(id: &'static str, install: &Install, release: &Release) -> Option<gpui::Stateful<gpui::Div>> {
    let page = release.page().filter(|_| install.needs_page())?;
    Some(
        preferences::action(id, Some(IconName::ExternalLink), "Відкрити сторінку завантаження")
            .on_click(move |_, _, cx| cx.open_url(&page)),
    )
}

/// Підказка для менеджера пакетів і команда з кнопкою копіювання.
fn advice(id: &'static str, install: &Install, release: &Release) -> Option<gpui::Div> {
    let z = zed();
    let (text, command) = install.advice(release)?;
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_xs()
            .child(div().whitespace_normal().child(text))
            .children(command.map(|command| {
                let copied = command.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .min_w_0()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .bg(z.element)
                            .font_family(theme::MONO_FONT)
                            .whitespace_normal()
                            .child(command),
                    )
                    .child(ui::icon_button(id, IconName::Copy, "Копіювати команду").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))
                    }))
            })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Замість мережі: рахує запити й віддає готову відповідь.
    struct Fake {
        status: u16,
        body: String,
        calls: AtomicUsize,
    }
    impl Fake {
        fn new(status: u16, body: impl Into<String>) -> Self {
            Self { status, body: body.into(), calls: AtomicUsize::new(0) }
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }
    impl Transport for Fake {
        fn request(&self, request: &Request<'_>) -> Result<Response> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            assert_eq!(request.url, LATEST);
            assert!(request.max_bytes <= MAX_RESPONSE && request.timeout_secs <= TIMEOUT_SECS);
            // Рівно ці заголовки: жодної версії, системи чи ідентифікатора.
            let headers: Vec<_> = request.headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            assert_eq!(headers, [("Accept", "application/vnd.github+json"), ("User-Agent", "slicenv")]);
            assert!(request.body.is_none());
            Ok(Response { status: self.status, headers: Vec::new(), body: self.body.clone().into_bytes() })
        }
        fn download(
            &self,
            _: &str,
            _: &[(String, String)],
            _: u64,
            _: &mut dyn std::io::Write,
            _: &mut dyn FnMut(u64),
            _: &std::sync::atomic::AtomicBool,
        ) -> Result<u64> {
            panic!("updates are never downloaded")
        }
    }

    fn json(tag: &str) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag, "draft": false, "prerelease": false,
            "html_url": "https://evil.example/",
            "body": "## What's new\n- **One.** Text.\n",
            "assets": [
                {"name": format!("slicenv_{}_amd64.deb", tag.trim_start_matches('v'))},
                {"name": "slicenv-1-1.x86_64.rpm"},
                {"name": "slicenv;rm -rf ~_amd64.deb"},
            ],
        })
    }
    fn release(tag: &str) -> Release {
        parse(json(tag).to_string().as_bytes()).unwrap()
    }
    const OPEN: Gate = Gate { enabled: true, wizard_done: true, test_build: false };
    const NOW: u64 = 1_800_000_000;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(newer("v0.10.0", "0.9.0"));
        assert!(newer("0.3.1", "0.3.0"));
        assert!(!newer("v0.9.0", "0.10.0"));
        assert!(!newer("v0.3.0", "0.3.0"));
        // Випуск завершує власну тестову збірку, але не навпаки.
        assert!(newer("v0.3.1", "0.3.1-rc.1"));
        assert!(!newer("v0.3.0", "0.3.1-rc.1"));
        for odd in ["", "v1", "v1.2", "v1.2.3.4", "v1.2.3-beta", "v1.2.x", "nightly", "v1..2", "v1.2.3/../..", "v1.2.9999999999"] {
            assert_eq!(version(odd), None, "{odd}");
            assert!(!newer(odd, "0.1.0"), "{odd}");
        }
    }

    #[test]
    fn drafts_prereleases_and_odd_answers_are_ignored() {
        assert_eq!(release("v0.3.1").number(), "0.3.1");
        for flag in ["draft", "prerelease"] {
            let mut v = json("v0.3.1");
            v[flag] = true.into();
            assert!(parse(v.to_string().as_bytes()).is_err(), "{flag}");
        }
        assert!(parse(json("v0.4.0-beta.1").to_string().as_bytes()).is_err());
        assert!(parse(b"<html>").is_err());
        assert!(parse(b"{}").is_err());
        for status in [301, 403, 404, 429, 500] {
            assert!(latest(&Fake::new(status, "{}")).is_err(), "{status}");
        }
    }

    /// Адреса зі відповіді не використовується: сторінка завжди в нашому репозиторії.
    #[test]
    fn the_page_is_always_in_our_repository() {
        assert_eq!(release("v0.3.1").page().unwrap(), "https://github.com/arximus88/slicenv/releases/tag/v0.3.1");
        // Запис у файлі стану могли змінити.
        let forged = Release { tag: "../../../evil".into(), ..Default::default() };
        assert_eq!(forged.page(), None);
        assert_eq!(Memory { latest: Some(forged), ..Default::default() }.notice("0.1.0", NOW), None);
    }

    /// Режим «Повністю офлайн»: ані автоматична, ані ручна перевірка не доходить до транспорту.
    #[test]
    fn offline_mode_makes_no_request() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s/update-check.json");
        let fake = Fake::new(200, json("v9.0.0").to_string());
        let mut memory = Memory::default();
        {
            let _offline = paths::offline::force_for_thread(true);
            assert!(attempt(&mut memory, OPEN, NOW, &path).is_none());
            assert!(!path.exists(), "спроби не було — і запису немає");
            let error = latest(&fake).unwrap_err();
            assert!(error.downcast_ref::<paths::offline::Offline>().is_some(), "{error:#}");
            for source in [Source::GitHub, Source::File(dir.path().join("none"))] {
                let error = source.latest().unwrap_err();
                assert!(error.downcast_ref::<paths::offline::Offline>().is_some(), "{error:#}");
            }
            assert_eq!(fake.calls(), 0);
        }
        let _online = paths::offline::force_for_thread(false);
        assert!(attempt(&mut memory, OPEN, NOW, &path).is_some());
        assert_eq!(latest(&fake).unwrap().number(), "9.0.0");
        assert_eq!(fake.calls(), 1);
    }

    #[test]
    fn one_attempt_a_day_even_after_a_failure_or_a_restart() {
        let _online = paths::offline::force_for_thread(false);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s/update-check.json");
        let mut memory = Memory::load(&path);
        assert!(attempt(&mut memory, OPEN, NOW, &path).is_some());
        // Чим скінчився запит — не важить: час уже записано.
        assert!(attempt(&mut memory, OPEN, NOW + 60, &path).is_none());
        let mut restarted = Memory::load(&path);
        assert!(attempt(&mut restarted, OPEN, NOW + DAY - 1, &path).is_none());
        assert!(attempt(&mut restarted, OPEN, NOW + DAY, &path).is_some());
        // Годинник перевели назад: не чекати, доки він наздожене запис.
        assert!(attempt(&mut restarted, OPEN, NOW - DAY, &path).is_some());
    }

    #[test]
    fn nothing_is_asked_when_it_is_not_allowed() {
        let _online = paths::offline::force_for_thread(false);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update-check.json");
        for gate in [
            Gate { enabled: false, ..OPEN },
            Gate { wizard_done: false, ..OPEN },
            Gate { test_build: true, ..OPEN },
        ] {
            assert!(attempt(&mut Memory::default(), gate, NOW, &path).is_none(), "{gate:?}");
        }
        // Час спроби нікуди записати: без нього запит повторювався б щогодини.
        std::fs::write(dir.path().join("file"), "").unwrap();
        assert!(attempt(&mut Memory::default(), OPEN, NOW, &dir.path().join("file/update-check.json")).is_none());
    }

    #[test]
    fn later_hides_for_a_week_and_skip_hides_one_version() {
        let mut memory = Memory { latest: Some(release("v0.3.1")), ..Default::default() };
        assert!(memory.notice("0.3.0", NOW).is_some());
        for current in ["0.3.1", "0.4.0", "0.3.0-dev", "0.3.1-rc.1"] {
            assert!(memory.notice(current, NOW).is_none(), "{current}");
        }
        memory.snoozed = Some(NOW);
        assert!(memory.notice("0.3.0", NOW + WEEK - 1).is_none());
        assert!(memory.notice("0.3.0", NOW + WEEK).is_some());
        assert!(memory.notice("0.3.0", NOW - DAY).is_some(), "годинник перевели назад");
        memory.snoozed = None;
        memory.skipped = Some("v0.3.1".into());
        assert!(memory.notice("0.3.0", NOW).is_none());
        memory.latest = Some(release("v0.3.2"));
        assert!(memory.notice("0.3.0", NOW).is_some());
    }

    #[test]
    fn a_manual_check_always_has_an_answer() {
        assert_eq!(verdict(Ok(release("v0.3.0")), "0.3.0"), Manual::Current);
        assert_eq!(verdict(Ok(release("v0.3.0")), "0.4.0"), Manual::Ahead("0.3.0".into()));
        assert!(matches!(verdict(Ok(release("v0.3.1")), "0.3.0"), Manual::Available(_)));
        let Manual::Failed(text) = verdict(Err(cloud::http::Unreachable.into()), "0.3.0") else { panic!() };
        assert!(!text.is_empty() && !text.contains("curl"), "{text}");
    }

    #[test]
    fn notes_are_short_plain_text() {
        let body = "![Shot](https://evil.example/a.png)\r\n\r\n- not here\r\n## What’s new\r\n\r\n### Highlights\r\n\
            - **Works with [Claude](https://example.com) (`beta`).** Long story.\r\n\
            - Plain <b>first</b> sentence. Second one.\r\n\
            - ![only an image](https://evil.example/b.png)\r\n\
            - **A \u{202e}hidden\u{7} turn**\r\n- Fourth\r\n## Downloads\r\n- file\r\n";
        assert_eq!(whats_new(body), ["Works with Claude (beta)", "Plain first sentence", "A hidden turn"]);
        assert_eq!(whats_new("## What's new\n- One\n## Known limits\n- Two\n"), ["One"]);
        assert!(whats_new("Just text\n- item").is_empty());
        let long = whats_new(&format!("# What's new\n- {}", "щ".repeat(500)));
        assert_eq!(long[0].chars().count(), NOTE_CHARS + 1);
        // Незакрита розмітка й самотні символи не ламають розбір.
        assert_eq!(plain("a [b](c ![d <e 1 < 2"), "a [b](c ![d <e 1 < 2");
    }

    /// Справжні нотатки релізів цього репозиторію.
    #[test]
    fn our_own_release_notes_give_highlights() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/releases");
        for name in ["v0.1.8.md", "v0.2.0.md"] {
            let notes = whats_new(&std::fs::read_to_string(dir.join(name)).unwrap());
            assert_eq!(notes.len(), NOTES, "{name}");
            assert!(notes.iter().all(|n| !n.contains("**") && !n.contains("](")), "{notes:?}");
        }
    }

    fn detect(exe: &str, env: &[(&str, &str)], owner: Option<(&str, &str)>, tools: &[&str]) -> Install {
        Install::detect_with(
            exe,
            &Host {
                env: &|k| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()),
                run: &|program, args| {
                    assert_eq!(args.last(), Some(&"/usr/bin/slicenv"));
                    owner.filter(|(p, _)| *p == program).map(|(_, out)| out.to_owned())
                },
                has: &|tool| tools.contains(&tool),
            },
        )
    }

    #[test]
    fn the_install_method_comes_from_the_package_database() {
        const EXE: &str = "/usr/bin/slicenv";
        let aur = |package: &str, helper| Install::Aur { package: package.into(), helper };
        assert_eq!(detect(EXE, &[], Some(("pacman", "slicenv-bin")), &["paru"]), aur("slicenv-bin", Some("paru")));
        assert_eq!(detect("/usr/bin/slicenv (deleted)", &[], Some(("pacman", "slicenv-git")), &[]), aur("slicenv-git", None));
        assert_eq!(detect(EXE, &[], Some(("pacman", "slicenv")), &["yay"]), Install::Other);
        assert_eq!(detect(EXE, &[], Some(("dpkg-query", "slicenv: /usr/bin/slicenv")), &[]), Install::Deb);
        assert_eq!(detect(EXE, &[], Some(("rpm", "slicenv")), &["zypper"]), Install::Rpm { tool: Some("zypper") });
        assert_eq!(detect(EXE, &[], None, &["yay", "dnf"]), Install::Direct);
        for own in ["/usr/local/bin/slicenv", "/home/u/slicenv/slicenv", "/tmp/.mount_x/usr/bin/slicenv"] {
            assert_eq!(detect(own, &[], Some(("pacman", "slicenv-bin")), &[]), Install::Direct, "{own}");
        }
        assert_eq!(detect("/nix/store/abc-slicenv/bin/slicenv", &[], None, &[]), Install::Nix);
    }

    /// Змінні чужого контейнера успадковуються, тож самих їх замало.
    #[test]
    fn sandbox_variables_need_a_matching_path() {
        let flatpak = [("FLATPAK_ID", "app.borys.slicenv")];
        assert_eq!(detect("/app/bin/slicenv", &flatpak, None, &[]), Install::Flatpak);
        assert_eq!(detect("/home/u/slicenv", &flatpak, None, &[]), Install::Direct);
        assert_eq!(detect("/app/bin/slicenv", &[("FLATPAK_ID", "com.other")], None, &[]), Install::Direct);
        let snap = [("SNAP_NAME", "slicenv"), ("SNAP", "/snap/slicenv/7")];
        assert_eq!(detect("/snap/slicenv/7/usr/bin/slicenv", &snap, None, &[]), Install::Snap);
        assert_eq!(detect("/home/u/slicenv", &snap, None, &[]), Install::Direct);
    }

    #[test]
    fn commands_are_given_only_when_they_are_known() {
        let r = release("v0.3.1");
        let command = |i: Install| i.advice(&r).and_then(|(_, c)| c);
        assert_eq!(Install::Direct.advice(&r), None);
        assert_eq!(command(Install::Flatpak).unwrap(), "flatpak update app.borys.slicenv");
        assert_eq!(command(Install::Aur { package: "slicenv-bin".into(), helper: Some("yay") }).unwrap(), "yay -S slicenv-bin");
        assert_eq!(command(Install::Aur { package: "slicenv-bin".into(), helper: None }), None);
        for unknown in [Install::Nix, Install::Other, Install::Rpm { tool: None }] {
            assert_eq!(command(unknown.clone()), None, "{unknown:?}");
        }
        if cfg!(target_arch = "x86_64") {
            assert_eq!(command(Install::Deb).unwrap(), "sudo apt install ./slicenv_0.3.1_amd64.deb");
            assert_eq!(command(Install::Rpm { tool: Some("dnf") }).unwrap(), "sudo dnf install ./slicenv-1-1.x86_64.rpm");
        }
        // Назва файлу з відповіді чи зміненого файлу стану не стає командою оболонки.
        let forged = Release { packages: vec!["slicenv;id_amd64.deb".into()], ..r.clone() };
        assert_eq!(Install::Deb.advice(&forged).unwrap().1, None);
    }
}
