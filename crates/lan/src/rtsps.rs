//! Прототип RTSPS-транспорту для камер X1 / P2S / H2D: синхронний RTSP поверх
//! будь-якого `Read + Write`, interleaved RTP (RFC 2326 §10.12) і депакетизатор H.264
//! за RFC 6184. Без декодера й без GPU/tokio — лише Annex-B кадри.
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustls::{ClientConnection, StreamOwned, pki_types::ServerName};

use crate::{
    error::{LanError, Result},
    mqtt::USERNAME,
    store::AccessCode,
    tls,
};

/// Стартовий код Annex-B, яким розділяються NAL-юніти у [`H264Frame::annexb`].
pub const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Готовий кадр H.264 у форматі Annex-B.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct H264Frame {
    /// NAL-юніти зі стартовими кодами `00 00 00 01`.
    pub annexb: Vec<u8>,
    /// У кадрі є NAL 5 (IDR).
    pub is_keyframe: bool,
    pub timestamp: u32,
}

/// Заголовок RTP-пакета (RFC 3550) і його корисне навантаження.
struct Rtp<'a> {
    marker: bool,
    seq: u16,
    timestamp: u32,
    payload: &'a [u8],
}

fn parse_rtp(packet: &[u8]) -> Option<Rtp<'_>> {
    if packet.len() < 12 || packet[0] >> 6 != 2 {
        return None;
    }
    let marker = packet[1] & 0x80 != 0;
    let seq = u16::from_be_bytes([packet[2], packet[3]]);
    let timestamp = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
    let csrc = usize::from(packet[0] & 0x0f) * 4;
    let mut offset = 12 + csrc;
    if packet[0] & 0x10 != 0 {
        // Розширення: 2 байти профілю, 2 байти довжини в 32-бітних словах.
        let len = packet.get(offset + 2..offset + 4)?;
        offset += 4 + usize::from(u16::from_be_bytes([len[0], len[1]])) * 4;
    }
    if offset > packet.len() {
        return None;
    }
    let mut end = packet.len();
    if packet[0] & 0x20 != 0 {
        // Padding: останній байт — його довжина.
        let pad = usize::from(*packet.last()?);
        if pad == 0 || pad > end - offset {
            return None;
        }
        end -= pad;
    }
    Some(Rtp {
        marker,
        seq,
        timestamp,
        payload: &packet[offset..end],
    })
}

/// Незавершений FU-A: заголовок відновленого NAL і вже зібрані дані.
struct FuBuffer {
    nal_type: u8,
    header: u8,
    data: Vec<u8>,
}

impl FuBuffer {
    fn finish(self) -> Vec<u8> {
        let mut nal = Vec::with_capacity(1 + self.data.len());
        nal.push(self.header);
        nal.extend_from_slice(&self.data);
        nal
    }
}

/// Депакетизатор H.264 RTP → Annex-B кадри.
///
/// Межа кадру — біт M (marker) або зміна timestamp. Втрата пакета (розрив `seq`) відкидає
/// неповний кадр цілком; наступний кадр (зазвичай IDR) знову приймається. SPS/PPS
/// запам’ятовуються й підставляються перед кожним IDR, якщо їх не було в тому ж кадрі.
#[derive(Default)]
pub struct H264Depacketizer {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    last_seq: Option<u16>,
    cur_ts: Option<u32>,
    nals: Vec<Vec<u8>>,
    has_idr: bool,
    has_sps: bool,
    has_pps: bool,
    broken: bool,
    fu: Option<FuBuffer>,
    ready: VecDeque<H264Frame>,
}

impl H264Depacketizer {
    pub fn new() -> Self {
        Self::default()
    }

    /// `sprop-parameter-sets` з SDP: base64(SPS),base64(PPS) через кому.
    pub fn set_sprop_parameter_sets(&mut self, value: &str) -> bool {
        let mut any = false;
        for item in value.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let Some(nal) = b64_decode(item) else { continue };
            if self.remember(&nal) {
                any = true;
            }
        }
        any
    }

    /// Обробляє один RTP-пакет і повертає кадри, що завершилися (зазвичай 0 або 1).
    pub fn push_rtp(&mut self, packet: &[u8]) -> Vec<H264Frame> {
        if let Some(rtp) = parse_rtp(packet) {
            self.push_parsed(rtp);
        }
        self.ready.drain(..).collect()
    }

    /// Завершує поточний кадр, не чекаючи marker (кінець потоку).
    pub fn flush(&mut self) -> Vec<H264Frame> {
        self.finish_frame();
        self.ready.drain(..).collect()
    }

    fn push_parsed(&mut self, rtp: Rtp<'_>) {
        // Зміна timestamp — межа наступного кадру: попередній завершуємо як є.
        if let Some(ts) = self.cur_ts {
            if ts != rtp.timestamp {
                self.finish_frame();
            }
        }
        self.cur_ts = Some(rtp.timestamp);

        // Розрив послідовності RTP → втрата пакета: неповний кадр відкидаємо.
        if let Some(prev) = self.last_seq {
            if rtp.seq != prev.wrapping_add(1) {
                self.fu = None;
                if !self.nals.is_empty() || self.has_idr || self.has_sps || self.has_pps {
                    self.broken = true;
                    self.nals.clear();
                    self.has_idr = false;
                    self.has_sps = false;
                    self.has_pps = false;
                }
            }
        }
        self.last_seq = Some(rtp.seq);

        let payload = rtp.payload;
        let Some(&nal_header) = payload.first() else {
            if rtp.marker {
                self.finish_frame();
            }
            return;
        };
        let nal_type = nal_header & 0x1f;
        match nal_type {
            // Single NAL unit.
            1..=23 => {
                self.push_nal(payload.to_vec());
            }
            // STAP-A: [u16 довжина][NAL]…
            24 => {
                let mut rest = &payload[1..];
                while rest.len() >= 2 {
                    let len = usize::from(u16::from_be_bytes([rest[0], rest[1]]));
                    rest = &rest[2..];
                    if len == 0 || len > rest.len() {
                        self.broken = true;
                        self.nals.clear();
                        self.has_idr = false;
                        self.has_sps = false;
                        self.has_pps = false;
                        break;
                    }
                    self.push_nal(rest[..len].to_vec());
                    rest = &rest[len..];
                }
            }
            // FU-A: [FU indicator][FU header][дані…]
            28 => {
                if payload.len() < 2 {
                    self.broken = true;
                    return;
                }
                let indicator = payload[0];
                let fu_header = payload[1];
                let start = fu_header & 0x80 != 0;
                let end = fu_header & 0x40 != 0;
                let original_type = fu_header & 0x1f;
                let data = &payload[2..];
                if start {
                    if self.fu.is_some() {
                        // Попередній FU-A не завершився — кадр зіпсований.
                        self.fu = None;
                        self.broken = true;
                        self.nals.clear();
                        self.has_idr = false;
                        self.has_sps = false;
                        self.has_pps = false;
                    }
                    let header = (indicator & 0xe0) | original_type;
                    let mut fu = FuBuffer {
                        nal_type: original_type,
                        header,
                        data: Vec::with_capacity(data.len()),
                    };
                    fu.data.extend_from_slice(data);
                    if end {
                        self.push_nal(fu.finish());
                    } else {
                        self.fu = Some(fu);
                    }
                } else {
                    match self.fu.take() {
                        Some(mut fu) if fu.nal_type == original_type => {
                            fu.data.extend_from_slice(data);
                            if end {
                                self.push_nal(fu.finish());
                            } else {
                                self.fu = Some(fu);
                            }
                        }
                        _ => {
                            self.broken = true;
                            self.nals.clear();
                            self.has_idr = false;
                            self.has_sps = false;
                            self.has_pps = false;
                        }
                    }
                }
            }
            // Інші типи (STAP-B, MTAP, FU-B) прототип не підтримує.
            _ => {}
        }

        if rtp.marker {
            self.finish_frame();
        }
    }

    /// Повертає `true`, якщо це SPS (7) або PPS (8) і його запам’ятовано.
    fn remember(&mut self, nal: &[u8]) -> bool {
        match nal.first().map(|b| b & 0x1f) {
            Some(7) => {
                self.sps = Some(nal.to_vec());
                true
            }
            Some(8) => {
                self.pps = Some(nal.to_vec());
                true
            }
            _ => false,
        }
    }

    fn push_nal(&mut self, nal: Vec<u8>) {
        match nal.first().map(|b| b & 0x1f) {
            Some(5) => {
                self.has_idr = true;
                // IDR також запам’ятовується лише як прапорець кадру.
            }
            Some(7) => {
                self.has_sps = true;
                self.sps = Some(nal.clone());
            }
            Some(8) => {
                self.has_pps = true;
                self.pps = Some(nal.clone());
            }
            _ => {}
        }
        self.nals.push(nal);
    }

    fn finish_frame(&mut self) {
        let Some(ts) = self.cur_ts.take() else { return };
        let broken = std::mem::replace(&mut self.broken, false);
        let nals = std::mem::take(&mut self.nals);
        let has_idr = std::mem::replace(&mut self.has_idr, false);
        let has_sps = std::mem::replace(&mut self.has_sps, false);
        let has_pps = std::mem::replace(&mut self.has_pps, false);
        self.fu = None;
        if broken || nals.is_empty() {
            return;
        }
        let mut annexb = Vec::new();
        if has_idr {
            if !has_sps {
                if let Some(sps) = &self.sps {
                    annexb.extend_from_slice(&START_CODE);
                    annexb.extend_from_slice(sps);
                }
            }
            if !has_pps {
                if let Some(pps) = &self.pps {
                    annexb.extend_from_slice(&START_CODE);
                    annexb.extend_from_slice(pps);
                }
            }
        }
        for nal in nals {
            annexb.extend_from_slice(&START_CODE);
            annexb.extend_from_slice(&nal);
        }
        self.ready.push_back(H264Frame {
            annexb,
            is_keyframe: has_idr,
            timestamp: ts,
        });
    }
}

/// Мінімальний base64 (RFC 4648), щоб не тягнути крейт у `lan`.
fn b64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        if byte == b'=' {
            break;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}


/// Відповідь RTSP (RFC 2326): статус, заголовки (як є, пошук без регістру), тіло.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RtspResponse {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl RtspResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Що прийшло в TCP-потоці RTSP: відповідь на запит або interleaved-пакет RTP/RTCP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RtspItem {
    Response(RtspResponse),
    Interleaved { channel: u8, payload: Vec<u8> },
}

const MAX_INTERLEAVED: usize = 4 << 20;
const MAX_RTSP_BODY: usize = 1 << 20;

/// Читає наступний елемент з інтерлеведного потоку: `$` + канал + довжина u16 + дані
/// (RFC 2326 §10.12) або RTSP-відповідь. `Ok(None)` — чистий кінець потоку.
pub fn read_item<R: BufRead>(reader: &mut R) -> std::io::Result<Option<RtspItem>> {
    let first = match reader.fill_buf()? {
        [] => return Ok(None),
        buf => buf[0],
    };
    if first == b'$' {
        reader.consume(1);
        let mut header = [0u8; 3];
        reader.read_exact(&mut header)?;
        let channel = header[0];
        let len = usize::from(u16::from_be_bytes([header[1], header[2]]));
        if len > MAX_INTERLEAVED {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "завеликий interleaved-пакет",
            ));
        }
        let mut payload = vec![0u8; len];
        reader.read_exact(&mut payload)?;
        return Ok(Some(RtspItem::Interleaved { channel, payload }));
    }

    let status_line = read_line_bytes(reader)?;
    let status_line = String::from_utf8_lossy(&status_line);
    let mut parts = status_line.trim_end_matches(['\r', '\n']).splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    let status = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|_| version.starts_with("RTSP/"))
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "некоректний рядок статусу RTSP")
        })?;
    let reason = parts.next().unwrap_or_default().to_owned();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    loop {
        let line = read_line_bytes(reader)?;
        if line.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "обрив заголовків RTSP",
            ));
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim();
            let value = value.trim();
            if name.eq_ignore_ascii_case("Content-Length") {
                content_length = value.parse().map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "некоректний Content-Length RTSP",
                    )
                })?;
            }
            headers.push((name.to_owned(), value.to_owned()));
        }
    }
    if content_length > MAX_RTSP_BODY {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "завелике тіло RTSP",
        ));
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body)?;
    Ok(Some(RtspItem::Response(RtspResponse {
        status,
        reason,
        headers,
        body,
    })))
}

fn read_line_bytes<R: BufRead>(reader: &mut R) -> std::io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let n = reader.read_until(b'\n', &mut line)?;
    if n == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "обрив RTSP-потоку",
        ));
    }
    Ok(line)
}


/// Розібрана відеочастина SDP з відповіді `DESCRIBE`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SdpMedia {
    /// `a=control` відеодоріжки (або сесії, якщо в доріжки немає).
    pub control: Option<String>,
    /// `sprop-parameter-sets` із `a=fmtp` (base64 SPS,PPS).
    pub sprop_parameter_sets: Option<String>,
    /// `packetization-mode` із `a=fmtp`.
    pub packetization_mode: Option<u8>,
}

/// Розбирає SDP: бере першу відеодоріжку (`m=video`), її `a=control` і `a=fmtp`.
pub fn parse_sdp(sdp: &str) -> SdpMedia {
    let mut media = SdpMedia::default();
    let mut session_control = None;
    let mut media_control = None;
    let mut seen_media = false;
    let mut in_video = false;
    for raw in sdp.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("m=") {
            seen_media = true;
            in_video = rest.starts_with("video");
            continue;
        }
        let Some(attr) = line.strip_prefix("a=") else { continue };
        if let Some(control) = attr.strip_prefix("control:") {
            let control = control.trim();
            if in_video && media_control.is_none() {
                media_control = Some(control.to_owned());
            } else if !seen_media && session_control.is_none() {
                session_control = Some(control.to_owned());
            }
            continue;
        }
        if let Some(fmtp) = attr.strip_prefix("fmtp:") {
            if !in_video {
                continue;
            }
            let params = fmtp.split_once(' ').map_or("", |(_, p)| p);
            for param in params.split(';') {
                let Some((key, value)) = param.split_once('=') else { continue };
                let key = key.trim();
                let value = value.trim();
                if key.eq_ignore_ascii_case("sprop-parameter-sets") && !value.is_empty() {
                    media.sprop_parameter_sets = Some(value.to_owned());
                } else if key.eq_ignore_ascii_case("packetization-mode") {
                    media.packetization_mode = value.parse().ok();
                }
            }
        }
    }
    media.control = media_control.or(session_control);
    media
}

/// Повний URL керування доріжкою для `SETUP`: абсолютний `a=control` береться як є,
/// відносний дописується до URL потоку.
pub fn control_url(base: &str, control: Option<&str>) -> String {
    let Some(control) = control.map(str::trim).filter(|c| !c.is_empty() && *c != "*") else {
        return base.to_owned();
    };
    if control.starts_with("rtsp://") || control.starts_with("rtsps://") {
        return control.to_owned();
    }
    format!("{}/{}", base.trim_end_matches('/'), control.trim_start_matches('/'))
}


/// Рядок `Session: <id>;timeout=<сек>` → ідентифікатор сесії й таймаут.
fn parse_session_header(value: &str) -> (String, Option<u64>) {
    let mut parts = value.split(';');
    let id = parts.next().unwrap_or_default().trim().to_owned();
    let mut timeout = None;
    for part in parts {
        if let Some((key, val)) = part.split_once('=') {
            if key.trim().eq_ignore_ascii_case("timeout") {
                timeout = val.trim().parse().ok();
            }
        }
    }
    (id, timeout)
}

/// Виклик автентифікації з `WWW-Authenticate`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum AuthChallenge {
    Basic,
    Digest {
        realm: String,
        nonce: String,
        qop: Option<String>,
        opaque: Option<String>,
        algorithm: Option<String>,
    },
}

fn parse_challenge(value: &str) -> Option<AuthChallenge> {
    let value = value.trim();
    let (scheme, rest) = value.split_once(char::is_whitespace).unwrap_or((value, ""));
    if scheme.eq_ignore_ascii_case("basic") {
        return Some(AuthChallenge::Basic);
    }
    if !scheme.eq_ignore_ascii_case("digest") {
        return None;
    }
    let mut params: Vec<(String, String)> = Vec::new();
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        let key = rest[key_start..i].trim().to_ascii_lowercase();
        if i >= bytes.len() || bytes[i] != b'=' {
            break;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let mut val = String::new();
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                }
                let ch = rest[i..].chars().next()?;
                val.push(ch);
                i += ch.len_utf8();
            }
            if i < bytes.len() {
                i += 1;
            }
            val
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            rest[start..i].trim().to_owned()
        };
        params.push((key, val));
    }
    let get = |name: &str| {
        params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    Some(AuthChallenge::Digest {
        realm: get("realm")?,
        nonce: get("nonce")?,
        qop: get("qop"),
        opaque: get("opaque"),
        algorithm: get("algorithm"),
    })
}

fn md5_hex(input: &str) -> String {
    use md5::Digest as _;
    let digest = md5::Md5::digest(input.as_bytes());
    let mut out = String::with_capacity(32);
    for byte in digest.iter() {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn quote(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn cnonce() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{:08x}{:08x}", nanos, n as u32)
}

/// Заголовок `Authorization` для Basic або Digest (RFC 2617, MD5).
fn authorization(
    challenge: &AuthChallenge,
    method: &str,
    uri: &str,
    username: &str,
    password: &str,
    nonce_count: u32,
) -> String {
    match challenge {
        AuthChallenge::Basic => {
            format!("Basic {}", b64_encode(format!("{username}:{password}").as_bytes()))
        }
        AuthChallenge::Digest {
            realm,
            nonce,
            qop,
            opaque,
            algorithm,
        } => {
            let ha1 = md5_hex(&format!("{username}:{realm}:{password}"));
            let ha2 = md5_hex(&format!("{method}:{uri}"));
            let mut out = format!(
                "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\"",
                quote(username),
                quote(realm),
                quote(nonce),
                quote(uri)
            );
            let use_qop = qop
                .as_deref()
                .is_some_and(|q| q.split(',').any(|part| part.trim().eq_ignore_ascii_case("auth")));
            if use_qop {
                let nc = format!("{nonce_count:08x}");
                let cn = cnonce();
                let response = md5_hex(&format!("{ha1}:{nonce}:{nc}:{cn}:auth:{ha2}"));
                out.push_str(&format!(
                    ", qop=auth, nc={nc}, cnonce=\"{cn}\", response=\"{response}\""
                ));
            } else {
                let response = md5_hex(&format!("{ha1}:{nonce}:{ha2}"));
                out.push_str(&format!(", response=\"{response}\""));
            }
            if let Some(opaque) = opaque {
                out.push_str(&format!(", opaque=\"{}\"", quote(opaque)));
            }
            if let Some(algorithm) = algorithm {
                out.push_str(&format!(", algorithm={algorithm}"));
            }
            out
        }
    }
}

fn map_io(error: std::io::Error) -> LanError {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => LanError::Timeout("RTSPS"),
        std::io::ErrorKind::UnexpectedEof
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::BrokenPipe => LanError::Io("RTSP-з’єднання закрито".into()),
        _ => LanError::Io(error.to_string()),
    }
}

fn check_ok(resp: &RtspResponse, what: &str) -> Result<()> {
    if (200..300).contains(&resp.status) {
        Ok(())
    } else {
        // Ні URL, ні заголовків у помилці — лише статус.
        Err(LanError::Protocol(format!("RTSP {what}: {}", resp.status)))
    }
}

fn url_has_credentials(url: &str) -> bool {
    url.split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or_default())
        .is_some_and(|authority| authority.contains('@'))
}

/// Синхронна RTSP-сесія поверх будь-якого `Read + Write` (TLS-потік інжектується).
/// Послідовність: `OPTIONS` → `DESCRIBE` → `SETUP` → `PLAY`, далі [`Self::next_frame`].
pub struct RtspsSession<S: Read + Write> {
    stream: BufReader<S>,
    url: String,
    code: AccessCode,
    cseq: u32,
    challenge: Option<AuthChallenge>,
    nonce_count: u32,
    session_id: Option<String>,
    session_timeout: Option<Duration>,
    last_activity: Instant,
    depacketizer: H264Depacketizer,
    pending: VecDeque<H264Frame>,
}

impl<S: Read + Write> RtspsSession<S> {
    /// Запускає RTSP-діалог поверх готового потоку. `url` — без облікових даних;
    /// пароль береться з [`AccessCode`] і потрапляє лише в заголовок `Authorization`.
    pub fn connect_stream(stream: S, url: &str, code: &AccessCode) -> Result<Self> {
        if url_has_credentials(url) {
            return Err(LanError::Invalid("URL RTSPS без облікових даних"));
        }
        let mut session = Self {
            stream: BufReader::new(stream),
            url: url.to_owned(),
            code: code.clone(),
            cseq: 0,
            challenge: None,
            nonce_count: 0,
            session_id: None,
            session_timeout: None,
            last_activity: Instant::now(),
            depacketizer: H264Depacketizer::new(),
            pending: VecDeque::new(),
        };
        session.handshake()?;
        Ok(session)
    }

    fn handshake(&mut self) -> Result<()> {
        let url = self.url.clone();
        let resp = self.request("OPTIONS", &url, &[])?;
        check_ok(&resp, "OPTIONS")?;

        let resp = self.request(
            "DESCRIBE",
            &url,
            &[("Accept", "application/sdp".to_owned())],
        )?;
        check_ok(&resp, "DESCRIBE")?;
        let sdp = String::from_utf8_lossy(&resp.body);
        let media = parse_sdp(&sdp);
        if let Some(sprop) = &media.sprop_parameter_sets {
            self.depacketizer.set_sprop_parameter_sets(sprop);
        }
        let track = control_url(&url, media.control.as_deref());

        let resp = self.request(
            "SETUP",
            &track,
            &[(
                "Transport",
                "RTP/AVP/TCP;unicast;interleaved=0-1".to_owned(),
            )],
        )?;
        check_ok(&resp, "SETUP")?;
        self.take_session(&resp);

        let mut play_headers = Vec::new();
        if let Some(id) = &self.session_id {
            play_headers.push(("Session", id.clone()));
        }
        play_headers.push(("Range", "npt=0.000-".to_owned()));
        let resp = self.request("PLAY", &url, &play_headers)?;
        check_ok(&resp, "PLAY")?;
        self.take_session(&resp);
        self.last_activity = Instant::now();
        Ok(())
    }

    fn take_session(&mut self, resp: &RtspResponse) {
        if let Some(value) = resp.header("Session") {
            let (id, timeout) = parse_session_header(value);
            if !id.is_empty() {
                self.session_id = Some(id);
            }
            if let Some(secs) = timeout {
                self.session_timeout = Some(Duration::from_secs(secs));
            }
        }
    }

    /// Надсилає запит; на `401` один раз бере `WWW-Authenticate`, будує `Authorization`
    /// і повторює. Другий `401` — [`LanError::BadAccessCode`] без жодних заголовків.
    fn request(
        &mut self,
        method: &str,
        uri: &str,
        headers: &[(&str, String)],
    ) -> Result<RtspResponse> {
        let mut retried = false;
        loop {
            self.cseq = self.cseq.wrapping_add(1);
            let cseq = self.cseq;
            let mut message = format!(
                "{method} {uri} RTSP/1.0\r\nCSeq: {cseq}\r\nUser-Agent: Slicenv\r\n"
            );
            for (name, value) in headers {
                message.push_str(&format!("{name}: {value}\r\n"));
            }
            if let Some(challenge) = &self.challenge {
                self.nonce_count = self.nonce_count.wrapping_add(1);
                let auth = authorization(
                    challenge,
                    method,
                    uri,
                    USERNAME,
                    self.code.expose(),
                    self.nonce_count,
                );
                message.push_str(&format!("Authorization: {auth}\r\n"));
            }
            message.push_str("\r\n");
            let written = {
                let stream = self.stream.get_mut();
                stream
                    .write_all(message.as_bytes())
                    .and_then(|()| stream.flush())
            };
            written.map_err(map_io)?;

            let resp = self.read_response()?;
            if resp.status == 401 {
                if retried {
                    return Err(LanError::BadAccessCode);
                }
                let challenge = resp.header("WWW-Authenticate").and_then(parse_challenge);
                match challenge {
                    Some(challenge) => {
                        self.challenge = Some(challenge);
                        retried = true;
                        continue;
                    }
                    None => return Err(LanError::BadAccessCode),
                }
            }
            return Ok(resp);
        }
    }

    fn read_response(&mut self) -> Result<RtspResponse> {
        loop {
            match read_item(&mut self.stream) {
                Ok(Some(RtspItem::Response(resp))) => return Ok(resp),
                Ok(Some(RtspItem::Interleaved { channel, payload })) => {
                    self.on_interleaved(channel, &payload);
                }
                Ok(None) => return Err(LanError::Io("RTSP-з’єднання закрито".into())),
                Err(error) => return Err(map_io(error)),
            }
        }
    }

    fn on_interleaved(&mut self, channel: u8, payload: &[u8]) {
        if channel == 0 {
            for frame in self.depacketizer.push_rtp(payload) {
                self.pending.push_back(frame);
            }
        }
    }

    fn keepalive(&mut self) -> Result<()> {
        let Some(timeout) = self.session_timeout else {
            return Ok(());
        };
        let interval = Duration::from_secs((timeout.as_secs() / 2).max(1));
        if self.last_activity.elapsed() < interval {
            return Ok(());
        }
        let url = self.url.clone();
        let mut headers = Vec::new();
        if let Some(id) = &self.session_id {
            headers.push(("Session", id.clone()));
        }
        let resp = self.request("GET_PARAMETER", &url, &headers)?;
        check_ok(&resp, "GET_PARAMETER")?;
        self.last_activity = Instant::now();
        Ok(())
    }

    /// Наступний готовий кадр H.264 (Annex-B). Відповіді RTSP і RTCP-канал 1
    /// пропускаються; за таймером сесії надсилається `GET_PARAMETER`.
    pub fn next_frame(&mut self) -> Result<H264Frame> {
        loop {
            if let Some(frame) = self.pending.pop_front() {
                return Ok(frame);
            }
            self.keepalive()?;
            match read_item(&mut self.stream) {
                Ok(Some(RtspItem::Interleaved { channel, payload })) => {
                    self.on_interleaved(channel, &payload);
                    self.last_activity = Instant::now();
                }
                Ok(Some(RtspItem::Response(_))) => {
                    self.last_activity = Instant::now();
                }
                Ok(None) => return Err(LanError::Io("RTSP-з’єднання закрито".into())),
                Err(error) => return Err(map_io(error)),
            }
        }
    }
}

/// Мінімальний base64 (RFC 4648), щоб не тягнути крейт у `lan`.
fn b64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).map_or(0, |&b| u32::from(b));
        let b2 = chunk.get(2).map_or(0, |&b| u32::from(b));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(n >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[n as usize & 63] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Порт RTSPS камер X1 / P2S / H2D.
pub const RTSPS_PORT: u16 = 322;
/// Шлях потоку живої камери.
pub const STREAM_PATH: &str = "/streaming/live/1";

/// TLS-потік принтера, поверх якого працює [`RtspsSession`].
pub type TlsStream = StreamOwned<ClientConnection, TcpStream>;

/// Підключається до RTSPS-камери на порту 322 із перевіркою сертифіката
/// [`tls::PrinterVerifier`] (CN = серійний номер, ланцюжок до BBL CA). URL без коду:
/// пароль передається лише в `Authorization`. Прототип: у тестах не запускається.
pub fn connect(
    ip: IpAddr,
    serial: &str,
    code: &AccessCode,
) -> Result<RtspsSession<TlsStream>> {
    let addr = SocketAddr::new(ip, RTSPS_PORT);
    let (config, problem) = tls::client_config(serial);
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(8))
        .map_err(|e| LanError::connect(RTSPS_PORT, &e))?;
    tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(10)))?;
    let connection = ClientConnection::new(config, ServerName::IpAddress(ip.into()))
        .map_err(|e| LanError::Protocol(e.to_string()))?;
    let mut stream = StreamOwned::new(connection, tcp);
    while stream.conn.is_handshaking() {
        if let Err(error) = stream.conn.complete_io(&mut stream.sock) {
            return Err(problem
                .take()
                .map(LanError::from_tls)
                .unwrap_or_else(|| LanError::connect(RTSPS_PORT, &error)));
        }
    }
    let host = match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    };
    let url = format!("rtsps://{host}:{RTSPS_PORT}{STREAM_PATH}");
    RtspsSession::connect_stream(stream, &url, code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    /// RTP-пакет версії 2 без розширень/CSRC: заголовок 12 байт + payload.
    fn rtp(marker: bool, seq: u16, ts: u32, payload: &[u8]) -> Vec<u8> {
        let mut p = Vec::with_capacity(12 + payload.len());
        p.push(0x80);
        p.push((if marker { 0x80 } else { 0x00 }) | 96);
        p.extend_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&ts.to_be_bytes());
        p.extend_from_slice(&0x1234_5678u32.to_be_bytes());
        p.extend_from_slice(payload);
        p
    }

    fn stap_a(nals: &[&[u8]]) -> Vec<u8> {
        let mut payload = vec![24];
        for nal in nals {
            payload.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            payload.extend_from_slice(nal);
        }
        payload
    }

    fn fu_a(indicator: u8, nal_type: u8, start: bool, end: bool, data: &[u8]) -> Vec<u8> {
        let fu = (if start { 0x80 } else { 0 }) | (if end { 0x40 } else { 0 }) | nal_type;
        let mut payload = vec![indicator, fu];
        payload.extend_from_slice(data);
        payload
    }

    fn annexb_nals(frame: &H264Frame) -> Vec<&[u8]> {
        let mut out = Vec::new();
        let mut i = 0;
        let sc = START_CODE;
        while i + 4 <= frame.annexb.len() {
            if frame.annexb[i..i + 4] == sc {
                let start = i + 4;
                let mut end = frame.annexb.len();
                for j in start..frame.annexb.len().saturating_sub(3) {
                    if frame.annexb[j..j + 4] == sc {
                        end = j;
                        break;
                    }
                }
                out.push(&frame.annexb[start..end]);
                i = end;
            } else {
                i += 1;
            }
        }
        out
    }


    #[test]
    fn digest_matches_rfc2617_vector() {
        // RFC 2617 §3.5 (з виправленням erratum): незалежна перевірка формули, бо
        // фейковий сервер нижче рахує Digest тією самою формулою, що й клієнт.
        let ha1 = md5_hex("Mufasa:testrealm@host.com:Circle Of Life");
        let ha2 = md5_hex("GET:/dir/index.html");
        assert_eq!(ha1, "939e7578ed9e3c518a452acee763bce9");
        assert_eq!(ha2, "39aff3a2bab6126f332b942af96d3366");
        let response = md5_hex(&format!(
            "{ha1}:dcd98b7102dd2f0e8b11d0f600bfb0c093:00000001:0a4f113b:auth:{ha2}"
        ));
        assert_eq!(response, "6629fae49393a05397450978507c4ef1");
        let header = authorization(
            &AuthChallenge::Digest {
                realm: "testrealm@host.com".into(),
                nonce: "dcd98b7102dd2f0e8b11d0f600bfb0c093".into(),
                qop: None,
                opaque: None,
                algorithm: None,
            },
            "GET",
            "/dir/index.html",
            "Mufasa",
            "Circle Of Life",
            1,
        );
        let legacy = md5_hex(&format!("{ha1}:dcd98b7102dd2f0e8b11d0f600bfb0c093:{ha2}"));
        assert!(header.ends_with(&format!("response=\"{legacy}\"")), "{header}");
    }
    #[test]
    fn single_nal_frame() {
        let mut dep = H264Depacketizer::new();
        let nal = [0x41u8, 0x9a, 0x11, 0x22];
        // Marker на єдиному пакеті одразу завершує кадр.
        let frames = dep.push_rtp(&rtp(true, 1, 100, &nal));
        assert_eq!(frames.len(), 1);
        let f = &frames[0];
        assert_eq!(f.timestamp, 100);
        assert!(!f.is_keyframe);
        assert_eq!(f.annexb, [START_CODE.as_slice(), nal.as_slice()].concat());
    }

    #[test]
    fn stap_a_frame_and_sps_pps_insertion() {
        let mut dep = H264Depacketizer::new();
        let sps = [0x67u8, 0x42, 0x00, 0x1f];
        let pps = [0x68u8, 0xce, 0x3c, 0x80];
        let idr = [0x65u8, 0x88, 0x84, 0x00];
        // Кадр із SPS+PPS (STAP-A), marker ставимо одразу.
        let frame = dep.push_rtp(&rtp(true, 1, 1000, &stap_a(&[&sps, &pps])));
        assert_eq!(frame.len(), 1);
        assert!(!frame[0].is_keyframe);
        // IDR без SPS/PPS у тому ж кадрі: депакетизатор має підставити їх.
        let frame = dep.push_rtp(&rtp(true, 2, 2000, &stap_a(&[&idr])));
        assert_eq!(frame.len(), 1);
        assert!(frame[0].is_keyframe);
        let nals = annexb_nals(&frame[0]);
        assert_eq!(nals, vec![sps.as_slice(), pps.as_slice(), idr.as_slice()]);

        // Якщо SPS/PPS прийшли в тому ж кадрі — не дублюємо.
        let frame = dep.push_rtp(&rtp(true, 3, 3000, &stap_a(&[&sps, &pps, &idr])));
        let nals = annexb_nals(&frame[0]);
        assert_eq!(nals.len(), 3);
    }

    #[test]
    fn fu_a_reassembles_start_middle_end() {
        let mut dep = H264Depacketizer::new();
        let sps = [0x67u8, 0x42, 0x00, 0x1f];
        let pps = [0x68u8, 0xce, 0x3c, 0x80];
        dep.set_sprop_parameter_sets(&format!(
            "{},{}",
            b64_encode(&sps),
            b64_encode(&pps)
        ));
        // NAL 5: заголовок + 6 байт даних.
        let body = [0x88u8, 0x84, 0x01, 0x02, 0x03, 0x04];
        let parts: [&[u8]; 3] = [&body[..2], &body[2..4], &body[4..]];
        assert!(dep.push_rtp(&rtp(false, 10, 500, &fu_a(0x7c, 5, true, false, parts[0]))).is_empty());
        assert!(dep.push_rtp(&rtp(false, 11, 500, &fu_a(0x7c, 5, false, false, parts[1]))).is_empty());
        let frames = dep.push_rtp(&rtp(true, 12, 500, &fu_a(0x7c, 5, false, true, parts[2])));
        assert_eq!(frames.len(), 1);
        assert!(frames[0].is_keyframe);
        let nals = annexb_nals(&frames[0]);
        assert_eq!(nals[0], sps);
        assert_eq!(nals[1], pps);
        assert_eq!(nals[2], [0x65u8, 0x88, 0x84, 0x01, 0x02, 0x03, 0x04]);
    }

    #[test]
    fn lost_fragment_drops_frame_then_next_idr_accepted() {
        let mut dep = H264Depacketizer::new();
        let body = [0x88u8, 0x84, 0x01, 0x02, 0x03, 0x04];
        // FU-A seq 20 (start), 22 (end) — пакет 21 загубився.
        assert!(dep.push_rtp(&rtp(false, 20, 700, &fu_a(0x7c, 5, true, false, &body[..2]))).is_empty());
        let frames = dep.push_rtp(&rtp(true, 22, 700, &fu_a(0x7c, 5, false, true, &body[4..])));
        assert!(frames.is_empty(), "пошкоджений кадр не мав вийти");
        // Наступний IDR (усі фрагменти підряд) приймається.
        assert!(dep.push_rtp(&rtp(false, 23, 800, &fu_a(0x7c, 5, true, false, &body[..2]))).is_empty());
        assert!(dep.push_rtp(&rtp(false, 24, 800, &fu_a(0x7c, 5, false, false, &body[2..4]))).is_empty());
        let frames = dep.push_rtp(&rtp(true, 25, 800, &fu_a(0x7c, 5, false, true, &body[4..])));
        assert_eq!(frames.len(), 1);
        assert!(frames[0].is_keyframe);
        assert_eq!(frames[0].timestamp, 800);
    }

    #[test]
    fn timestamp_change_closes_previous_frame() {
        let mut dep = H264Depacketizer::new();
        let nal = [0x41u8, 0x01];
        assert!(dep.push_rtp(&rtp(false, 1, 100, &nal)).is_empty());
        // Без marker, але новий timestamp — попередній кадр завершений.
        let frames = dep.push_rtp(&rtp(true, 2, 200, &nal));
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].timestamp, 100);
        assert_eq!(frames[1].timestamp, 200);
    }

    #[test]
    fn sdp_sprop_and_base64_roundtrip() {
        let sps = [0x67u8, 0x42, 0xc0, 0x1f];
        let pps = [0x68u8, 0xce, 0x3c, 0x80];
        let mut dep = H264Depacketizer::new();
        assert!(dep.set_sprop_parameter_sets(&format!("{},{}", b64_encode(&sps), b64_encode(&pps))));
        assert_eq!(b64_decode(&b64_encode(&sps)).unwrap(), sps);
        assert_eq!(b64_decode(&b64_encode(&pps)).unwrap(), pps);
        let idr = [0x65u8, 0x01];
        let frame = dep.push_rtp(&rtp(true, 1, 1, &idr));
        assert_eq!(annexb_nals(&frame[0]), vec![sps.as_slice(), pps.as_slice(), idr.as_slice()]);
    }


    #[test]
    fn interleaved_and_rtsp_responses_can_interleave() {
        let mut wire = Vec::new();
        wire.extend_from_slice(&[b'$', 0, 0, 4, 1, 2, 3, 4]);
        let response = b"RTSP/1.0 200 OK\r\nCSeq: 3\r\nContent-Length: 4\r\n\r\nabcd";
        wire.extend_from_slice(response);
        wire.extend_from_slice(&[b'$', 1, 0, 3, 9, 9, 9]);
        let mut reader = std::io::BufReader::new(std::io::Cursor::new(wire));
        assert_eq!(
            read_item(&mut reader).unwrap(),
            Some(RtspItem::Interleaved { channel: 0, payload: vec![1, 2, 3, 4] })
        );
        match read_item(&mut reader).unwrap().unwrap() {
            RtspItem::Response(r) => {
                assert_eq!(r.status, 200);
                assert_eq!(r.reason, "OK");
                assert_eq!(r.header("cseq"), Some("3"));
                assert_eq!(r.body, b"abcd");
            }
            other => panic!("очікували Response, отримали {other:?}"),
        }
        assert_eq!(
            read_item(&mut reader).unwrap(),
            Some(RtspItem::Interleaved { channel: 1, payload: vec![9, 9, 9] })
        );
        assert_eq!(read_item(&mut reader).unwrap(), None);
    }

    #[test]
    fn interleaved_parser_rejects_garbage_and_truncation() {
        let mut garbage = std::io::BufReader::new(std::io::Cursor::new(b"HTTP/1.1 200 OK\r\n\r\n".to_vec()));
        assert!(read_item(&mut garbage).is_err());
        let mut truncated = std::io::BufReader::new(std::io::Cursor::new(vec![b'$', 0, 0, 5, 1, 2]));
        assert!(read_item(&mut truncated).is_err());
    }


    #[test]
    fn sdp_parses_control_and_fmtp() {
        let sdp = "v=0\r\n\
o=- 1 1 IN IP4 127.0.0.1\r\n\
s=Media Presentation\r\n\
a=control:*\r\n\
m=video 0 RTP/AVP 96\r\n\
a=rtpmap:96 H264/90000\r\n\
a=fmtp:96 packetization-mode=1; sprop-parameter-sets=Z0IAHw==,aM48gA==\r\n\
a=control:trackID=0\r\n";
        let media = parse_sdp(sdp);
        assert_eq!(media.control.as_deref(), Some("trackID=0"));
        assert_eq!(media.packetization_mode, Some(1));
        assert_eq!(
            media.sprop_parameter_sets.as_deref(),
            Some("Z0IAHw==,aM48gA==")
        );
        assert_eq!(
            control_url("rtsp://127.0.0.1:322/streaming/live/1", media.control.as_deref()),
            "rtsp://127.0.0.1:322/streaming/live/1/trackID=0"
        );
        assert_eq!(
            control_url("rtsp://h:322/s", Some("rtsp://h:322/other")),
            "rtsp://h:322/other"
        );
        assert_eq!(control_url("rtsp://h:322/s/", None), "rtsp://h:322/s/");
        // Сесійний control, якщо у відеодоріжки його немає.
        let media = parse_sdp("v=0\r\na=control:streamid=0\r\nm=video 0 RTP/AVP 96\r\n");
        assert_eq!(media.control.as_deref(), Some("streamid=0"));
        assert_eq!(media.packetization_mode, None);
    }


    #[derive(Clone, Copy)]
    enum FakeAuth {
        Basic,
        Digest,
    }

    #[derive(Default, Debug)]
    struct ServerSummary {
        challenge_sent: bool,
        auth_valid: bool,
        auth_attempts: u32,
        setup_transport_ok: bool,
        play_session_ok: bool,
        uri_clean: bool,
    }

    fn test_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn test_md5_hex(input: &str) -> String {
        use md5::Digest as _;
        let digest = md5::Md5::digest(input.as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn parse_auth_header(header: &str) -> Option<Vec<(String, String)>> {
        let (scheme, rest) = header.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("digest") {
            return None;
        }
        let mut params = Vec::new();
        for part in rest.split(',') {
            let (key, value) = part.split_once('=')?;
            params.push((
                key.trim().to_ascii_lowercase(),
                value.trim().trim_matches('"').to_owned(),
            ));
        }
        Some(params)
    }

    fn param<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
        params
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn verify_auth(
        auth: FakeAuth,
        expected_code: &str,
        method: &str,
        uri: &str,
        header: &str,
    ) -> bool {
        match auth {
            FakeAuth::Basic => {
                header == format!("Basic {}", b64_encode(format!("bblp:{expected_code}").as_bytes()))
            }
            FakeAuth::Digest => {
                let Some(params) = parse_auth_header(header) else {
                    return false;
                };
                let (Some(username), Some(realm), Some(nonce), Some(auth_uri), Some(response)) = (
                    param(&params, "username"),
                    param(&params, "realm"),
                    param(&params, "nonce"),
                    param(&params, "uri"),
                    param(&params, "response"),
                ) else {
                    return false;
                };
                if username != "bblp"
                    || realm != "bambu"
                    || nonce != "n0nce42"
                    || auth_uri != uri
                {
                    return false;
                }
                let ha1 = test_md5_hex(&format!("bblp:{realm}:{expected_code}"));
                let ha2 = test_md5_hex(&format!("{method}:{auth_uri}"));
                let expected = match param(&params, "qop") {
                    Some(qop) => {
                        let (Some(nc), Some(cnonce)) =
                            (param(&params, "nc"), param(&params, "cnonce"))
                        else {
                            return false;
                        };
                        if qop != "auth" {
                            return false;
                        }
                        test_md5_hex(&format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"))
                    }
                    None => test_md5_hex(&format!("{ha1}:{nonce}:{ha2}")),
                };
                expected == response
            }
        }
    }

    fn test_read_request(
        reader: &mut BufReader<TcpStream>,
    ) -> Option<(String, String, Vec<(String, String)>)> {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let mut parts = line.split_whitespace();
        let method = parts.next()?.to_owned();
        let uri = parts.next()?.to_owned();
        let mut headers = Vec::new();
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).ok()? == 0 {
                return None;
            }
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            if let Some((key, value)) = header.split_once(':') {
                headers.push((key.trim().to_ascii_lowercase(), value.trim().to_owned()));
            }
        }
        let content_length = headers
            .iter()
            .find(|(key, _)| key == "content-length")
            .and_then(|(_, value)| value.parse::<usize>().ok())
            .unwrap_or(0);
        if content_length > 0 {
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).ok()?;
        }
        Some((method, uri, headers))
    }

    fn send_response(
        stream: &mut TcpStream,
        status: u16,
        reason: &str,
        headers: &[(&str, String)],
        body: &[u8],
    ) {
        let mut out = format!("RTSP/1.0 {status} {reason}\r\n");
        for (key, value) in headers {
            out.push_str(&format!("{key}: {value}\r\n"));
        }
        if !body.is_empty() {
            out.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        out.push_str("\r\n");
        stream.write_all(out.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        stream.flush().unwrap();
    }

    fn send_interleaved(stream: &mut TcpStream, channel: u8, payload: &[u8]) {
        let mut out = Vec::with_capacity(4 + payload.len());
        out.push(b'$');
        out.push(channel);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        out.extend_from_slice(payload);
        stream.write_all(&out).unwrap();
        stream.flush().unwrap();
    }

    fn send_synthetic_stream(stream: &mut TcpStream) {
        // FU-A несе лише дані NAL після заголовка; заголовок відновлюється з FU header.
        let idr_payload = [0x88u8, 0x11, 0x22, 0x33, 0x44, 0x55];
        send_interleaved(
            stream,
            0,
            &rtp(false, 1, 90_000, &fu_a(0x7c, 5, true, false, &idr_payload[..2])),
        );
        send_interleaved(
            stream,
            0,
            &rtp(false, 2, 90_000, &fu_a(0x7c, 5, false, false, &idr_payload[2..4])),
        );
        send_interleaved(
            stream,
            0,
            &rtp(true, 3, 90_000, &fu_a(0x7c, 5, false, true, &idr_payload[4..])),
        );
        // RTCP каналом 1 між кадрами — його треба пропустити.
        send_interleaved(stream, 1, &[0x80, 0xc8, 0x00, 0x06, 0, 0, 0, 1]);
        let p = [0x41u8, 0x9a, 0x01, 0x02];
        send_interleaved(stream, 0, &rtp(true, 4, 93_000, &p));
    }

    /// Фейковий RTSP-сервер на 127.0.0.1:0 (без TLS): виклик на DESCRIBE, перевірка
    /// Digest/Basic власним MD5, SDP зі sprop, SETUP/PLAY і синтетичний H.264.
    fn fake_server(
        listener: TcpListener,
        expected_code: &'static str,
        auth: FakeAuth,
    ) -> std::thread::JoinHandle<ServerSummary> {
        std::thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(tcp);
            let mut summary = ServerSummary {
                auth_valid: true,
                uri_clean: true,
                ..Default::default()
            };
            let sps = [0x67u8, 0x42, 0x00, 0x1f];
            let pps = [0x68u8, 0xce, 0x3c, 0x80];
            let challenge = match auth {
                FakeAuth::Basic => "Basic realm=\"bambu\"".to_owned(),
                FakeAuth::Digest => {
                    "Digest realm=\"bambu\", nonce=\"n0nce42\", qop=\"auth\", opaque=\"op4que\", algorithm=MD5"
                        .to_owned()
                }
            };
            while let Some((method, uri, headers)) = test_read_request(&mut reader) {
                let cseq = test_header(&headers, "cseq").unwrap_or("0").to_owned();
                if uri.contains("bblp") || uri.contains(expected_code) || uri.contains('@') {
                    summary.uri_clean = false;
                }
                if method == "OPTIONS" {
                    send_response(
                        reader.get_mut(),
                        200,
                        "OK",
                        &[
                            ("CSeq", cseq),
                            (
                                "Public",
                                "OPTIONS, DESCRIBE, SETUP, PLAY, GET_PARAMETER".into(),
                            ),
                        ],
                        b"",
                    );
                    continue;
                }
                let auth_header = test_header(&headers, "authorization");
                let valid = auth_header
                    .is_some_and(|h| verify_auth(auth, expected_code, &method, &uri, h));
                if !valid {
                    if auth_header.is_none() {
                        summary.challenge_sent = true;
                    } else {
                        summary.auth_attempts += 1;
                        summary.auth_valid = false;
                    }
                    send_response(
                        reader.get_mut(),
                        401,
                        "Unauthorized",
                        &[("CSeq", cseq), ("WWW-Authenticate", challenge.clone())],
                        b"",
                    );
                    continue;
                }
                summary.auth_attempts += 1;
                match method.as_str() {
                    "DESCRIBE" => {
                        let sprop = format!("{},{}", b64_encode(&sps), b64_encode(&pps));
                        let sdp = format!(
                            "v=0\r\n\
o=- 0 0 IN IP4 127.0.0.1\r\n\
s=Media Presentation\r\n\
m=video 0 RTP/AVP 96\r\n\
a=rtpmap:96 H264/90000\r\n\
a=fmtp:96 packetization-mode=1; sprop-parameter-sets={sprop}\r\n\
a=control:trackID=0\r\n"
                        );
                        send_response(
                            reader.get_mut(),
                            200,
                            "OK",
                            &[("CSeq", cseq), ("Content-Type", "application/sdp".into())],
                            sdp.as_bytes(),
                        );
                    }
                    "SETUP" => {
                        summary.setup_transport_ok = test_header(&headers, "transport")
                            == Some("RTP/AVP/TCP;unicast;interleaved=0-1");
                        send_response(
                            reader.get_mut(),
                            200,
                            "OK",
                            &[
                                ("CSeq", cseq),
                                ("Session", "12345678;timeout=60".into()),
                                ("Transport", "RTP/AVP/TCP;unicast;interleaved=0-1".into()),
                            ],
                            b"",
                        );
                    }
                    "PLAY" => {
                        summary.play_session_ok =
                            test_header(&headers, "session") == Some("12345678");
                        send_response(
                            reader.get_mut(),
                            200,
                            "OK",
                            &[("CSeq", cseq), ("Session", "12345678;timeout=60".into())],
                            b"",
                        );
                        send_synthetic_stream(reader.get_mut());
                    }
                    "GET_PARAMETER" => {
                        send_response(
                            reader.get_mut(),
                            200,
                            "OK",
                            &[("CSeq", cseq), ("Session", "12345678".into())],
                            b"",
                        );
                    }
                    _ => send_response(
                        reader.get_mut(),
                        405,
                        "Method Not Allowed",
                        &[("CSeq", cseq)],
                        b"",
                    ),
                }
            }
            summary
        })
    }

    fn run_streaming_session(auth: FakeAuth, client_code: &'static str) -> ServerSummary {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = fake_server(listener, "RIGHTCODE", auth);
        let stream = TcpStream::connect(addr).unwrap();
        let code = AccessCode::new(client_code).unwrap();
        let url = format!("rtsp://127.0.0.1:{}/streaming/live/1", addr.port());
        let mut session = RtspsSession::connect_stream(stream, &url, &code).unwrap();
        let sps = [0x67u8, 0x42, 0x00, 0x1f];
        let pps = [0x68u8, 0xce, 0x3c, 0x80];
        let idr = [0x65u8, 0x88, 0x11, 0x22, 0x33, 0x44, 0x55];
        let first = session.next_frame().unwrap();
        assert!(first.is_keyframe);
        assert_eq!(first.timestamp, 90_000);
        assert_eq!(
            annexb_nals(&first),
            vec![sps.as_slice(), pps.as_slice(), idr.as_slice()]
        );
        let second = session.next_frame().unwrap();
        assert!(!second.is_keyframe);
        assert_eq!(second.timestamp, 93_000);
        assert_eq!(annexb_nals(&second), vec![[0x41u8, 0x9a, 0x01, 0x02].as_slice()]);
        drop(session);
        handle.join().unwrap()
    }

    #[test]
    fn digest_auth_streams_expected_frames() {
        let summary = run_streaming_session(FakeAuth::Digest, "RIGHTCODE");
        assert!(summary.challenge_sent, "сервер мав надіслати 401-виклик");
        assert!(summary.auth_valid, "Digest-відповідь має збігтися");
        assert!(summary.auth_attempts >= 3, "Authorization у DESCRIBE, SETUP і PLAY");
        assert!(summary.setup_transport_ok);
        assert!(summary.play_session_ok);
        assert!(summary.uri_clean, "URL у запитах без облікових даних");
    }

    #[test]
    fn basic_auth_streams_expected_frames() {
        let summary = run_streaming_session(FakeAuth::Basic, "RIGHTCODE");
        assert!(summary.challenge_sent);
        assert!(summary.auth_valid);
        assert!(summary.setup_transport_ok);
        assert!(summary.play_session_ok);
        assert!(summary.uri_clean);
    }

    #[test]
    fn bad_access_code_error_never_contains_secret_or_authorization() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = fake_server(listener, "RIGHTCODE", FakeAuth::Digest);
        let stream = TcpStream::connect(addr).unwrap();
        let secret = "WR0NG999";
        let code = AccessCode::new(secret).unwrap();
        let url = format!("rtsp://127.0.0.1:{}/streaming/live/1", addr.port());
        let err = RtspsSession::connect_stream(stream, &url, &code)
            .err()
            .expect("невірний код має дати помилку");
        assert_eq!(err, LanError::BadAccessCode);
        let text = format!("{err} {err:?} {}", err.detail());
        assert!(!text.contains(secret), "помилка містить код: {text}");
        assert!(
            !text.to_ascii_lowercase().contains("authorization"),
            "помилка містить заголовок Authorization: {text}"
        );
        assert!(!text.contains("bblp"));
        let summary = handle.join().unwrap();
        assert!(!summary.auth_valid, "сервер мав відхилити неправильний Digest");
    }

    #[test]
    fn challenge_and_session_headers_parse() {
        let challenge = parse_challenge(
            "Digest realm=\"bambu\", nonce=\"abc\", qop=\"auth\", opaque=\"xyz\", algorithm=MD5",
        )
        .unwrap();
        assert_eq!(
            challenge,
            AuthChallenge::Digest {
                realm: "bambu".into(),
                nonce: "abc".into(),
                qop: Some("auth".into()),
                opaque: Some("xyz".into()),
                algorithm: Some("MD5".into()),
            }
        );
        assert_eq!(parse_challenge("Basic realm=\"bambu\""), Some(AuthChallenge::Basic));
        assert_eq!(parse_challenge("Bearer x"), None);
        assert_eq!(
            parse_session_header("12345678;timeout=60"),
            ("12345678".into(), Some(60))
        );
        assert_eq!(parse_session_header("abc"), ("abc".into(), None));
        assert!(url_has_credentials("rtsps://bblp:secret@1.2.3.4:322/x"));
        assert!(!url_has_credentials("rtsps://1.2.3.4:322/x"));
    }

}
