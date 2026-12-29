//! Додавання сертифіката CA користувача у [`crate::tls::USER_CA_FILE`]: прочитати вибраний файл,
//! показати людині назву й відбиток, а після згоди дописати. Сам файл діє з наступного з’єднання.
use std::path::Path;

use rustls::pki_types::{CertificateDer, pem::PemObject as _};
use sha2::{Digest as _, Sha256};
use x509_parser::{certificate::X509Certificate, prelude::FromDer as _};

use crate::tls::{is_ca, parse_pem, user_ca_path};

/// Сертифікати важать кілька кілобайтів; більший файл вибрано помилково.
const MAX_FILE: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaFileError {
    Unreadable(String),
    /// У файлі немає жодного сертифіката PEM.
    NoCertificate,
    /// Сертифікат є, але це не CA: наприклад, сертифікат самого принтера.
    NotCa,
    Expired,
}

impl CaFileError {
    /// Стала фраза для користувача (ключ перекладу).
    pub fn key(&self) -> &'static str {
        match self {
            Self::Unreadable(_) => "Файл сертифіката не вдалося прочитати",
            Self::NoCertificate => "У цьому файлі немає сертифіката у форматі PEM",
            Self::NotCa => "Цей файл не містить сертифіката CA. Потрібен саме сертифікат CA, а не сертифікат принтера",
            Self::Expired => "Термін дії цього сертифіката CA минув",
        }
    }
}

/// Один сертифікат CA з вибраного файлу; довіри ще не має.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaCertificate {
    pub name: String,
    /// SHA-256 сертифіката: `AB:CD:…`, як його показують Bambuddy й openssl.
    pub fingerprint: String,
    der: Vec<u8>,
}

/// Усі чинні CA з файлу. Приватний ключ чи інші блоки PEM поруч ігноруються й нікуди не пишуться.
pub fn read_file(path: &Path) -> Result<Vec<CaCertificate>, CaFileError> {
    let unreadable = |e: std::io::Error| CaFileError::Unreadable(e.to_string());
    if std::fs::metadata(path).map_err(unreadable)?.len() > MAX_FILE {
        return Err(CaFileError::NoCertificate);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    read(&std::fs::read(path).map_err(unreadable)?, now)
}

fn read(pem: &[u8], now: i64) -> Result<Vec<CaCertificate>, CaFileError> {
    let mut problem = CaFileError::NoCertificate;
    let mut found: Vec<CaCertificate> = Vec::new();
    for der in parse_pem(pem) {
        let Ok((_, cert)) = X509Certificate::from_der(&der) else {
            continue;
        };
        if !is_ca(&cert) {
            problem = CaFileError::NotCa;
            continue;
        }
        if now > cert.validity().not_after.timestamp() {
            problem = CaFileError::Expired;
            continue;
        }
        let name = cert.subject().iter_common_name().next().and_then(|cn| cn.as_str().ok());
        let ca = CaCertificate {
            name: name.map_or_else(|| cert.subject().to_string(), str::to_owned),
            fingerprint: fingerprint(&der),
            der: der.to_vec(),
        };
        if !found.contains(&ca) {
            found.push(ca);
        }
    }
    if found.is_empty() { Err(problem) } else { Ok(found) }
}

fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

/// Дописує CA до файлу користувача. Уже додані не повторюються; файл, у якому не було жодного
/// сертифіката, замінюється, а його копія лишається поруч (`lan-ca.pem.broken`).
pub fn trust(certificates: &[CaCertificate]) -> std::io::Result<()> {
    let path = user_ca_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    trust_in(&path, certificates)
}

fn trust_in(path: &Path, certificates: &[CaCertificate]) -> std::io::Result<()> {
    let has_certificate = |bytes: &[u8]| !parse_pem(bytes).is_empty();
    paths::atomic::keep_unreadable(path, has_certificate)?;
    let mut text = match std::fs::read(path) {
        Ok(bytes) if has_certificate(&bytes) => bytes,
        Ok(_) => Vec::new(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    let known = parse_pem(&text);
    let mut changed = false;
    for ca in certificates.iter().filter(|ca| !known.iter().any(|der| der.as_ref() == ca.der)) {
        if !text.is_empty() && !text.ends_with(b"\n") {
            text.push(b'\n');
        }
        text.extend_from_slice(encode(&ca.der).as_bytes());
        changed = true;
    }
    // Обірваний блок у кінці старого файлу міг би проковтнути дописане.
    let all_present = |text: &[u8]| {
        certificates.iter().all(|ca| {
            CertificateDer::pem_slice_iter(text).filter_map(Result::ok).any(|der| der.as_ref() == ca.der)
        })
    };
    if !all_present(&text) {
        text = known.iter().map(|der| encode(der)).chain(certificates.iter().map(|ca| encode(&ca.der))).collect::<String>().into_bytes();
        changed = true;
    }
    if changed { paths::atomic::write_private(path, &text) } else { Ok(()) }
}

fn encode(der: &[u8]) -> String {
    use base64::Engine as _;
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in body.as_bytes().chunks(64) {
        pem.extend(line.iter().map(|b| *b as char));
        pem.push('\n');
    }
    pem + "-----END CERTIFICATE-----\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    const CA: &[u8] = include_bytes!("../tests/fixtures/ca.pem");
    const ROGUE: &[u8] = include_bytes!("../tests/fixtures/rogue.pem");
    const LEAF: &[u8] = include_bytes!("../tests/fixtures/leaf.pem");
    /// 2030-01-01: усередині терміну дії фікстур.
    const NOW: i64 = 1_893_456_000;

    #[test]
    fn a_ca_is_shown_with_the_same_fingerprint_as_openssl() {
        let found = read(CA, NOW).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Test BBL CA");
        assert_eq!(
            found[0].fingerprint,
            "8B:13:EC:D7:9B:CF:86:65:AE:53:8C:B1:D8:12:CC:8B:BC:98:D7:97:BE:EF:7C:5F:4A:3F:67:C3:E3:20:D1:5A"
        );
    }

    #[test]
    fn wrong_files_are_refused_with_a_reason() {
        assert_eq!(read(b"not a certificate", NOW), Err(CaFileError::NoCertificate));
        assert_eq!(read(LEAF, NOW), Err(CaFileError::NotCa));
        assert_eq!(read(CA, i64::MAX), Err(CaFileError::Expired));
        // Сертифікат принтера поруч із CA не заважає.
        assert_eq!(read(&[LEAF, CA].concat(), NOW).unwrap().len(), 1);
    }

    #[test]
    fn trusting_appends_once_and_keeps_what_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lan-ca.pem");
        let (ca, rogue) = (read(CA, NOW).unwrap(), read(ROGUE, NOW).unwrap());
        trust_in(&path, &ca).unwrap();
        trust_in(&path, &ca).unwrap();
        assert_eq!(parse_pem(&std::fs::read(&path).unwrap()), parse_pem(CA));
        // Чужий CA у файлі, без переносу рядка наприкінці, лишається.
        std::fs::write(&path, String::from_utf8_lossy(ROGUE).trim_end()).unwrap();
        trust_in(&path, &ca).unwrap();
        assert_eq!(read(&std::fs::read(&path).unwrap(), NOW).unwrap(), [rogue.clone(), ca.clone()].concat());
        // Обірваний блок не ковтає доданий сертифікат.
        let torn = [ROGUE, b"\n-----BEGIN CERTIFICATE-----\nMIIB"].concat();
        std::fs::write(&path, torn).unwrap();
        trust_in(&path, &ca).unwrap();
        assert_eq!(read(&std::fs::read(&path).unwrap(), NOW).unwrap(), [rogue, ca].concat());
    }

    #[test]
    fn a_file_without_certificates_is_replaced_but_copied_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lan-ca.pem");
        std::fs::write(&path, b"my notes").unwrap();
        trust_in(&path, &read(CA, NOW).unwrap()).unwrap();
        assert_eq!(read(&std::fs::read(&path).unwrap(), NOW).unwrap().len(), 1);
        assert_eq!(std::fs::read(paths::atomic::broken_path(&path)).unwrap(), b"my notes");
    }
}
