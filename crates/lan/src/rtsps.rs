//! Прототип RTSPS-транспорту для камер X1 / P2S / H2D: синхронний RTSP поверх
//! будь-якого `Read + Write`, interleaved RTP (RFC 2326 §10.12) і депакетизатор H.264
//! за RFC 6184. Без декодера й без GPU/tokio — лише Annex-B кадри.
use std::collections::VecDeque;
use std::io::BufRead;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
