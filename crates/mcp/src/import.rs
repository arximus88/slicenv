//! Джерело моделі для `add_model` і `replace_model`: шлях, публічний https-URL або вміст у base64.
//!
//! Читання й завантаження — до звернення до хоста: ні сесія, ні вікно на мережу не чекають.

use std::{
    io::Write as _,
    net::{IpAddr, Ipv6Addr, SocketAddr, ToSocketAddrs as _},
    path::Path,
    process::Stdio,
};

use anyhow::{Context as _, Result, bail, ensure};
use project::ImportedModel;

use crate::session::{AddModelArgs, ReplaceModelArgs};

/// Найбільший файл моделі з URL.
const MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Найбільший вміст `data_base64`: на відміну від URL, він цілком у пам’яті разом із запитом.
const MAX_INLINE_BYTES: usize = 64 * 1024 * 1024;
/// Тіло HTTP-запиту, у яке такий вміст вміщується (base64 — 4 символи на 3 байти).
pub(crate) const MAX_REQUEST_BYTES: usize = MAX_INLINE_BYTES / 3 * 4 + 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const TIMEOUT_S: &str = "120";

impl AddModelArgs {
    /// Читає модель з єдиного вказаного джерела.
    pub fn read(&self) -> Result<ImportedModel> {
        Source { path: &self.path, url: &self.url, data_base64: &self.data_base64, name: &self.name }.read()
    }
}

impl ReplaceModelArgs {
    /// Читає модель з єдиного вказаного джерела.
    pub fn read(&self) -> Result<ImportedModel> {
        Source { path: &self.path, url: &self.url, data_base64: &self.data_base64, name: &self.name }.read()
    }
}

/// Спільні аргументи джерела.
struct Source<'a> {
    path: &'a Option<String>,
    url: &'a Option<String>,
    data_base64: &'a Option<String>,
    name: &'a Option<String>,
}

impl Source<'_> {
    fn read(&self) -> Result<ImportedModel> {
        let mut model = match (self.path, self.url, self.data_base64) {
            (Some(path), None, None) => {
                let path = crate::session::check_ext(path, project::IMPORT_EXTENSIONS)?;
                project::read_model(&path)
                    .with_context(|| format!("не вдалося відкрити {}", path.display()))?
            }
            (None, Some(url), None) => {
                let url = url::Url::parse(url).context("некоректний URL")?;
                let name = url_name(&url);
                read_bytes(&download(url)?, &name)?
            }
            (None, None, Some(data)) => read_bytes(&decode(data)?, "model")?,
            _ => bail!("передай рівно одне джерело: path, url або data_base64"),
        };
        if let Some(name) = self.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            model.name = name.to_owned();
            // У 3MF з кількома об’єктами в кожного своя назва.
            if let [object] = model.objects.as_mut_slice() {
                object.name = name.to_owned();
            }
        }
        Ok(model)
    }
}

fn decode(data: &str) -> Result<Vec<u8>> {
    use base64::Engine as _;
    ensure!(
        data.len() / 4 * 3 <= MAX_INLINE_BYTES,
        "модель більша за {} МБ",
        MAX_INLINE_BYTES >> 20
    );
    let compact: Vec<u8> = data.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(compact)
        .context("data_base64: некоректний base64")
}

/// Формат за вмістом: ні URL, ні base64 не гарантують правильного розширення.
pub(crate) fn sniff(bytes: &[u8]) -> Result<&'static str> {
    if bytes.starts_with(b"PK\x03\x04") {
        return Ok("3mf");
    }
    // Двійковий STL: заголовок 80 байтів, кількість трикутників, по 50 байтів на кожен.
    if let Some(count) = bytes.get(80..84) {
        let count = u32::from_le_bytes(count.try_into().expect("чотири байти"));
        if bytes.len() as u64 == 84 + 50 * u64::from(count) {
            return Ok("stl");
        }
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        let text = text.trim_start_matches('\u{feff}').trim_start();
        if text.starts_with("solid") && text.contains("facet") {
            return Ok("stl");
        }
        if text.lines().any(|l| l.starts_with("v ")) && text.lines().any(|l| l.starts_with("f ")) {
            return Ok("obj");
        }
    }
    bail!("вміст не схожий на STL, 3MF чи OBJ")
}

pub(crate) fn read_bytes(bytes: &[u8], name: &str) -> Result<ImportedModel> {
    let ext = sniff(bytes)?;
    let mut file = tempfile::Builder::new()
        .prefix("slicenv-model-")
        .suffix(&format!(".{ext}"))
        .tempfile()?;
    file.write_all(bytes)?;
    file.flush()?;
    let path = file.into_temp_path();
    if ext != "3mf" {
        // Без джерела: тимчасового файлу за мить не буде, перечитувати нічого.
        return Ok(ImportedModel::from_mesh(
            name.to_owned(),
            project::read_mesh_file(&path)?,
            None,
        ));
    }
    let mut model = project::read_model(&path)?;
    model.name = name.to_owned();
    // Чужий файл не вказує, що перечитувати з диска цієї машини.
    for volume in model.objects.iter_mut().flat_map(|o| &mut o.volumes) {
        for key in [
            project::SOURCE_FILE,
            project::SOURCE_OBJECT_ID,
            project::SOURCE_VOLUME_ID,
        ] {
            volume.config.remove(key);
        }
    }
    Ok(model)
}

/// Назва моделі з останнього сегмента шляху URL, без розширення.
fn url_name(url: &url::Url) -> String {
    let last = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or_default();
    // Відсоткове кодування розбирає сам `url`: сегмент як пара запиту без `=`.
    let last = last.replace('+', "%2B").replace('&', "%26").replace('=', "%3D");
    let decoded = url::form_urlencoded::parse(last.as_bytes())
        .next()
        .map(|(name, _)| name.into_owned())
        .unwrap_or_default();
    Path::new(&decoded)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "model".into())
}

/// Адреса в інтернеті, а не ця машина, локальна мережа (принтери!) чи VPN.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (18..20).contains(&b)))
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = embedded_v4(ip) {
                return is_public(IpAddr::V4(v4));
            }
            // Глобальні адреси роздають лише з 2000::/3; 2001:db8::/32 — для документації.
            let s = ip.segments();
            s[0] & 0xe000 == 0x2000 && !(s[0] == 0x2001 && s[1] == 0x0db8)
        }
    }
}

/// IPv4 всередині IPv4-mapped, NAT64 (64:ff9b::/96) чи 6to4 (2002::/16).
fn embedded_v4(ip: Ipv6Addr) -> Option<std::net::Ipv4Addr> {
    let s = ip.segments();
    let v4 = |hi: u16, lo: u16| std::net::Ipv4Addr::from(u32::from(hi) << 16 | u32::from(lo));
    match s {
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => Some(v4(hi, lo)),
        [0x2002, hi, lo, ..] => Some(v4(hi, lo)),
        _ => ip.to_ipv4_mapped(),
    }
}

/// Перевіряє одну адресу ланцюжка й повертає IP, до якого з’єднуватися.
fn check_url(url: &url::Url) -> Result<SocketAddr> {
    ensure!(url.scheme() == "https", "потрібен https-URL");
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "URL з логіном чи паролем не підтримується"
    );
    let host = url.host().context("URL без адреси сервера")?;
    let port = url.port_or_known_default().unwrap_or(443);
    let addresses: Vec<SocketAddr> = match host {
        url::Host::Ipv4(ip) => vec![(ip, port).into()],
        url::Host::Ipv6(ip) => vec![(ip, port).into()],
        url::Host::Domain(name) => (name, port)
            .to_socket_addrs()
            .with_context(|| format!("не вдалося знайти сервер {name}"))?
            .collect(),
    };
    ensure!(
        addresses.iter().all(|a| is_public(a.ip())),
        "адреса в локальній мережі: модель завантажується лише з інтернету, для місцевого файлу передай path"
    );
    // IPv4 надійніший там, де IPv6 оголошено, але не маршрутизується.
    addresses
        .iter()
        .find(|a| a.is_ipv4())
        .or(addresses.first())
        .copied()
        .context("сервер без адреси")
}

/// Завантажує через системний `curl`. Переспрямування проходить сам, щоб перевірити кожну
/// адресу, а `--resolve` прив’язує з’єднання до вже перевіреного IP.
fn download(mut url: url::Url) -> Result<Vec<u8>> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("model");
    for _ in 0..=MAX_REDIRECTS {
        let address = check_url(&url)?;
        let mut command = paths::host::command("curl");
        command
            // `-q` першим: без ~/.curlrc. URL — через stdin: у ньому буває підпис доступу.
            .args(["-q", "--silent", "--show-error", "--globoff", "--proto", "=https"])
            .args(["--connect-timeout", "15", "--max-time", TIMEOUT_S])
            .args(["--max-filesize", &MAX_BYTES.to_string()])
            .args(["--user-agent", "slicenv", "--config", "-"])
            .args(["--write-out", "%{http_code} %{redirect_url}", "--output"])
            .arg(&file);
        if let Some(name) = url.domain() {
            let ip = match address.ip() {
                IpAddr::V4(ip) => ip.to_string(),
                IpAddr::V6(ip) => format!("[{ip}]"),
            };
            command.args(["--resolve", &format!("{name}:{}:{ip}", address.port())]);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("не вдалося запустити curl")?;
        // `Url` кодує лапки, пробіли й переноси рядка у шляху; у запиті та фрагменті — теж.
        if let Some(mut stdin) = child.stdin.take() {
            let escaped = url.as_str().replace('\\', "\\\\").replace('"', "\\\"");
            writeln!(stdin, "url = \"{escaped}\"")?;
        }
        let out = child.wait_with_output()?;
        ensure!(
            out.status.success(),
            "не вдалося завантажити модель: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        let reply = String::from_utf8_lossy(&out.stdout).into_owned();
        let (code, redirect) = reply.split_once(' ').unwrap_or((reply.as_str(), ""));
        match code {
            "200" => {
                let size = std::fs::metadata(&file).map_or(0, |m| m.len());
                ensure!(size > 0, "сервер повернув порожній файл");
                ensure!(size <= MAX_BYTES, "модель більша за {} МБ", MAX_BYTES >> 20);
                return Ok(std::fs::read(&file)?);
            }
            "301" | "302" | "303" | "307" | "308" if !redirect.is_empty() => {
                url = url::Url::parse(redirect).context("некоректне переспрямування")?;
            }
            _ => bail!("сервер відповів HTTP {code}"),
        }
    }
    bail!("забагато переспрямувань")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses() {
        for ip in ["140.82.121.3", "8.8.8.8", "2606:4700::1111", "64:ff9b::808:808"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1", "0.0.0.0", "10.1.2.3", "172.16.0.1", "192.168.1.50", "169.254.169.254",
            "100.100.1.1", "224.0.0.1", "255.255.255.255", "198.18.0.1", "::1", "::", "fe80::1",
            "fd7a:115c:a1e0::1", "ff02::1", "::ffff:192.168.1.50", "64:ff9b::c0a8:132",
            "2002:c0a8:132::1", "2001:db8::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn refuses_unsafe_urls_before_any_request() {
        for url in [
            "http://example.com/a.stl",
            "file:///etc/passwd",
            "https://user:pass@example.com/a.stl",
            "https://127.0.0.1/a.stl",
            "https://2130706433/a.stl",
            "https://localhost/a.stl",
            "https://192.168.1.50/a.stl",
            "https://[::1]/a.stl",
        ] {
            assert!(check_url(&url::Url::parse(url).unwrap()).is_err(), "{url}");
        }
    }

    #[test]
    fn names_come_from_the_url() {
        for (url, name) in [
            ("https://e.com/a/Key%20cap+1.stl?x=1", "Key cap+1"),
            ("https://e.com/%D0%BA%D1%83%D0%B1.3mf", "куб"),
            ("https://e.com/", "model"),
        ] {
            assert_eq!(url_name(&url::Url::parse(url).unwrap()), name);
        }
    }

    #[test]
    fn format_comes_from_the_content() {
        assert_eq!(sniff(b"PK\x03\x04rest").unwrap(), "3mf");
        let mut stl = b"solid but binary".to_vec();
        stl.resize(80, 0);
        stl.extend(1u32.to_le_bytes());
        stl.resize(134, 0);
        assert_eq!(sniff(&stl).unwrap(), "stl");
        assert_eq!(sniff(b"solid x\nfacet normal 0 0 1").unwrap(), "stl");
        assert_eq!(sniff(b"# cube\nv 0 0 0\nf 1 2 3\n").unwrap(), "obj");
        assert!(sniff(b"<html>404</html>").is_err());
        assert!(sniff(b"").is_err());
    }
}
