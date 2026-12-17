# Дослідження: RTSPS-камери Bambu Lab (X1 / P2S / H2D / H2S)

Дата: 2026-12-17. Задача: аудит `docs/IDEAS.md`, пункт III.6 (залишок після JPEG-камер A1/P1 у `crates/lan/src/camera.rs` і MJPEG для Klipper у `crates/app/src/device/klipper.rs`).  
Метод: аналіз коду Slicenv, офіційної документації Bambu Lab і відкритих проєктів (`OpenBambuAPI`, `ha-bambulab`, `go2rtc`, `OrcaSlicer`, `retina`, `openh264-rs`, `ffmpeg-next`/`ffmpeg-the-third`). **Жодних підключень до реальних принтерів не виконувалося.**

---

## 1. Протокол камер X1 / P2S / H2D / H2S

### Транспорт, URL і кодек
- **URL потоку:** `rtsps://bblp:<access_code>@<ip>:322/streaming/live/1` — RTSP 1.0 (RFC 2326) поверх TLS (порт TCP **322**), фіксований логін `bblp`, пароль — 8-символьний LAN Access Code з екрана принтера ([Bambu Lab Wiki — Printer Network Ports](https://wiki.bambulab.com/en/general/printer-network-ports), [OpenBambuAPI](https://github.com/Doridian/OpenBambuAPI), [ha-bambulab](https://github.com/greghesp/ha-bambulab)).
- **Медіапотік:** відео **H.264** (RTP interleaved поверх того ж TCP/TLS-з’єднання, без окремого UDP), роздільність **1920×1080**, частота до **30 fps** на X1C, X1E, P2S і H2D/H2S ([Bambu Lab X1C/P2S/H2D specs](https://wiki.bambulab.com/), [Bambuddy](https://bambuddy.cool/)). На практиці через мережеві й прошивкові обмеження реальний fps може коливатися, а одночасно принтер зазвичай тримає **одного** активного RTSPS-клієнта (другий отримує відмову або обрив — [go2rtc / Bambu forum](https://github.com/AlexxIT/go2rtc)).
- **TLS-сертифікат:** у документації спільноти його часто називають «самопідписаним» ([SimplyPrint](https://simplyprint.io/), [go2rtc](https://github.com/AlexxIT/go2rtc)), однак живі перевірки Slicenv (`docs/LAN.md`, `crates/lan/src/tls.rs`) показали, що Bambu видає сертифікати від власного **BBL CA** (`CN=<SN>`, без SAN; на A1 — X.509 v1, на P2S — v3 від проміжного «BBL Device CA N7-V2»). Проблема для стандартних клієнтів (VLC, браузери, `webpki`) — саме відсутність SAN/IP і нестандартний CA, а не обов’язково самопідписаність. Який саме ланцюжок віддає порт **322** на P2S/X1/H2D (чи з проміжним CA, чи лише лист, як на порту 6000 P2S), **наживо ще не перевірено**.

### Перемикачі прошивки: LAN Only Liveview, LAN Mode, Developer Mode
- **X1C / X1E:** RTSPS працює після ввімкнення **LAN Only Liveview** (або **LAN Only Mode** на старіших прошивках) у налаштуваннях принтера ([Bambu Lab Wiki](https://wiki.bambulab.com/en/knowledge-sharing/enable-lan-mode)).
- **H2D / H2S:** за замовчуванням порт 322 **закритий**, а в MQTT-звіті `push_status` приходить `ipcam.rtsp_url = "disable"` ([OpenBambuAPI](https://github.com/Doridian/OpenBambuAPI), `docs/LAN.md`). Щоб відкрити потік, на екрані принтера вмикають **Settings → General / Network → LAN Only Liveview**. Повний **LAN Only Mode** і **Developer Mode** для самого відеопотоку на H2 **не обов’язкові** — принтер може лишатися в хмарі й одночасно віддавати RTSPS локально ([ha-bambulab](https://github.com/greghesp/ha-bambulab), [Matt Charlton](https://mattcharlton.co.uk/)).
- **H2D — друга камера (сопла/голівки):** у H2D є камерна і соплова камери; окремі обговорення згадують `/streaming/live/2` для альтернативних потоків, але в `ha-bambulab` і `OpenBambuAPI` стабільно задокументовано лише `/streaming/live/1` (потрібна перевірка на живому H2D).

### Суперечності джерел щодо P2S
Джерела прямо розходяться:
1. **Порт 322 (RTSPS):** `OpenBambuAPI`, `ha-bambulab` (`pybambu` з `CAMERA_RTSP`), `go2rtc` і `Bambuddy` відносять **P2S (модель `N7`)** до RTSPS-принтерів (1080p, 30 fps, порт 322, `/streaming/live/1`, потрібен «LAN Only Liveview»).
2. **Порт 6000 (JPEG):** частина сторонніх гайдів (зокрема [SimplyPrint](https://simplyprint.io/)) об’єднує P2S із P1P/P1S у групу «порт 6000». Водночас у живій перевірці Slicenv (`docs/LAN.md`, прошивка P2S `01.03.00.00`, режим cloud) **порт 6000 був відкритий і пройшов TLS**, а **порт 322 був закритий** (ймовірно, через вимкнений «LAN Only Liveview»). Чи віддає P2S на 6000 JPEG-кадри (як резервний канал) чи лише службовий протокол, і чи відкриває 322 після ввімкнення «LAN Only Liveview» — **відкрите питання для живої перевірки** (розділ 5).

---

## 2. Як роблять інші проєкти

| Проєкт | Транспорт RTSPS | Декодування H.264 | Відомі проблеми й уроки для Slicenv |
|---|---|---|---|
| **Bambu Studio / OrcaSlicer** ([OrcaSlicer](https://github.com/OrcaSlicer/OrcaSlicer)) | Закритий плагін `BambuSource` (`.dll`/`.dylib`/`.so`) через `MediaPlayCtrl` (підтримує TUTK/Agora у хмарі й локальний потік) | Windows: DirectShow + `BambuSource.dll` (потребує реєстрації `regsvr32` і Windows Media Player). Linux: GStreamer (`wxMediaCtrl2` + `gtksink`). macOS: AVFoundation / плагін | На Linux AppImage постійні злами через відсутні системні плагіни GStreamer (`gst-plugins-good/bad/ugly`, `libav`, `gtksink` на Wayland). Flatpak це частково ховає рантаймом, але залежність від закритого `BambuSource` неприйнятна для `crates/lan`. |
| **ha-bambulab (`pybambu`)** ([github](https://github.com/greghesp/ha-bambulab)) | Бере `ipcam.rtsp_url` з MQTT, підставляє `bblp:<access_code>` і віддає URL у компонент `stream` Home Assistant | `PyAV` / **FFmpeg** (`libavformat` + `libavcodec`) усередині Home Assistant | На P2S/H2D користувачі фіксують `Timestamp discontinuity detected` і `Error demuxing stream (I/O Error)` — штатний FFmpeg-воркер чутливий до нестабільних таймстемпів прошивки; часто радять проксі через `go2rtc`. |
| **go2rtc** ([github](https://github.com/AlexxIT/go2rtc)) | Власний Go-клієнт RTSP поверх TLS (`rtsps://` та `rtspx://` для обходу особливостей TLS-рукостискання) | Не декодує без потреби (ремуксить H.264 у WebRTC/MSE/RTSP) або викликає `ffmpeg` як підпроцес | Доводить, що власний легкий клієнт RTSP-over-TLS + H.264 RTP депакетизатор надійніший за «чорну скриньку» для нестандартних прошивок Bambu. |

---

## 3. Варіанти реалізації в Rust (без GPU-залежностей у `crates/lan`)

Правило гігієни крейтів (`CLAUDE.md`): `crates/lan` **не може** залежати від `wgpu`/GPUI. Крім того, `crates/lan` зараз повністю синхронний (`std::net::TcpStream` + `rustls::StreamOwned`, без `tokio`) і вже має чесний верифікатор `tls::PrinterVerifier` (`crates/lan/src/tls.rs`) із кешем проміжних CA для P2S. `crates/app` очікує готові кадри `BGRA` (`CloudMsg::CameraFrame`).

### 3.1. RTSPS-клієнт (у `crates/lan`)
- **`retina` (0.4.x, [crates.io/crates/retina](https://crates.io/crates/retina)):** активно підтримуваний pure-Rust RTSP-клієнт (використовується в Moonfire NVR), підтримує TCP interleaved і депакетизацію H.264, Basic/Digest-автентифікацію. **Критичний блокер:** `retina` **не має нативної підтримки `rtsps://` (TLS / `rustls`)** і жорстко прив’язана до асинхронного `tokio` ([scottlamb/retina](https://github.com/scottlamb/retina)). Щоб використати її з нашим `PrinterVerifier`, довелося б форкати або проксіювати через локальний сокет — це зайва складність і `tokio` у `crates/lan`.
- **Власний мінімальний клієнт поверх `rustls::StreamOwned` (+ опційно `rtsp-types`):** за тим самим принципом, що вже спрацював для `crates/lan/src/ftps.rs` (429 рядків замість `suppaftp`). Для Bambu потрібен вузький піднабір RFC 2326 + RFC 6184:
  - RTSP-діалог: `OPTIONS` → `DESCRIBE` (парсинг `sprop-parameter-sets` SPS/PPS і `a=control` з SDP) → `SETUP` (`Transport: RTP/AVP/TCP;unicast;interleaved=0-1`) → `PLAY` → періодичний `GET_PARAMETER`/`OPTIONS` keep-alive → `TEARDOWN`;
  - автентифікація: `Authorization: Basic` (і Digest на випадок `401 WWW-Authenticate: Digest`);
  - депакетизація RTP-фреймів `$` (4-байтний interleaved-заголовок + 12-байтний RTP-заголовок) і H.264 NAL (Single NAL 1–23, STAP-A 24, FU-A 28) → потік Annex-B (`00 00 00 01` + NAL).
  - **Плюси:** ~350–500 рядків чистого Rust, нуль нових рантаймів, повторне використання `tls::client_config(&printer.serial)` (включно з кешем проміжного CA P2S), повний контроль над помилками (401 → `BadAccessCode`), нуль ризику витоку коду в URL.

### 3.2. Декодер H.264 (у `crates/lan` або окремому/прикладному шарі `crates/app`)
Ліцензія Slicenv — **AGPL-3.0-or-later** (`LICENSE`, `Cargo.toml`).

1. **`openh264` (`ralfbiedert/openh264-rs`, `openh264-sys2`, [crates.io/crates/openh264](https://crates.io/crates/openh264)):**
   - **Ліцензія й патенти:** код — **BSD-2-Clause** (повністю сумісна з AGPL-3.0-or-later). **Патентний нюанс:** Cisco покриває відрахування MPEG LA **лише для офіційних бінарників Cisco**, завантажених у рантаймі (`libloading`), а **не** для збірки з джерел (`source`) ([openh264.org](https://www.openh264.org/faq.html)). У Flatpak рантайм `org.gnome.Platform` вже має розширення `org.freedesktop.Platform.openh264` (офіційний бінарник Cisco).
   - **Збірка і розмір:** у режимі `source` вендорить C++ усередині крейта, збирається через `cc` на Linux, Windows, macOS, Flatpak (офлайн!) і AUR без жодних системних бібліотек; додає **~1–3 МБ** до бінарника. З `nasm` (SIMD на x86_64) декодує у 2–3× швидше; без `nasm` працює повільніший C-фолбек. У режимі `libloading` бінарник Slicenv майже не росте, але треба шукати/завантажувати `libopenh264`.
   - **Технічний ризик:** OpenH264 історично проєктувався під Constrained Baseline; сучасні версії декодують Main і частину High Profile, але складні профілі (наприклад, специфічні матриці квантування або B-кадри) іноді дають збій ([cisco/openh264](https://github.com/cisco/openh264)). Потрібна перевірка на реальному дампі H.264 з P2S/X1.

2. **`ffmpeg-next` / `ffmpeg-the-third` (`libavcodec` + `libswscale`):**
   - **Ліцензія:** сам крейт — WTFPL, але лінкується з FFmpeg (**LGPL-2.1-or-later** без `--enable-gpl`, або **GPL-3.0-or-later** з ним). Обидві **сумісні з AGPL-3.0-or-later** (AGPL-3.0 §13 дозволяє комбінування з GPLv3, а LGPL-2.1+ оновлюється до GPLv3). Неприпустимий лише `--enable-nonfree`.
   - **Якість:** еталонний декодер, підтримує всі профілі H.264 (Baseline/Main/High) і вміє опційний hwaccel (VA-API / VideoToolbox / D3D11VA).
   - **Збірка й пакування:** **найдорожчий варіант для дистрибуції**. AUR (`slicenv-git`) отримає залежність `ffmpeg`; у Windows-zip доведеться класти DLL FFmpeg (BtbN `lgpl-shared`, **+15–30 МБ**) і підтримувати `LIBAV_DIR` у CI; на macOS — бандлити `.dylib` з `@rpath`; у Flatpak (`org.gnome.Platform` 51) є FFmpeg 8 у рантаймі (наш `ffmpeg7-libs` у маніфесті зібрано з `--disable-everything` лише для рушіїв, його чіпати не треба), але треба узгодити заголовки/ABI при збірці.

3. **Апаратний VA-API (`cros-codecs` / `cros-libva`) і нативні ОС-декодери (VideoToolbox / Media Foundation / GStreamer):**
   - `cros-codecs` + `libva` працює лише на Linux (Intel/AMD Mesa; на NVIDIA потрібен прошарок `nvidia-vaapi-driver` або NVDEC) і тягне DRM/GPU-стек, тож **не може жити в `crates/lan`** (порушить перевірку `cargo tree`).
   - Три нативні бекенди (VA-API або GStreamer `vah264dec` + VideoToolbox + Media Foundation) — це потрійна підтримка і ризик повторити проблеми OrcaSlicer AppImage із системними плагінами GStreamer. Має сенс лише як майбутнє прискорення в `crates/app` за спільним трейтом `H264Decoder`.

### 3.3. Дешевий режим: лише ключові кадри (IDR) або знижений fps
У H.264 P/B-кадри посилаються на попередні, тому не можна декодувати «кожен 10-й кадр» довільно. Працюють два дешеві режими:
- **Режим «лише IDR» (ключові кадри):** у потоці NAL-юнітів пропускати всі не-IDR зрізи (NAL type 1), передаючи декодеру лише SPS (7), PPS (8) та IDR (5). За типового GOP 30–60 кадрів при 30 fps це дає **0,5–1 fps** (на рівні JPEG-камер A1/P1), знижує CPU у **15–30 разів**, усуває проблеми з B-кадрами й чудово працює навіть на OpenH264 без `nasm`.
- **Плавний режим зі зниженим UI-fps:** декодувати всі кадри (щоб тримати референсний стан H.264), але робити конвертацію YUV420→BGRA і пересилання `CloudMsg::CameraFrame` у GPUI не частіше **5–10 разів/с** (економить копіювання пам’яті й перемальовки GPUI).

---

## 4. Безпека (захист Access Code)

Access code — секрет (`CLAUDE.md`, `crates/lan/src/store.rs`): він дає повний локальний доступ до MQTT/FTPS/камери. У `crates/lan` уже діє інваріант: `AccessCode` не реалізує `Display`, `Debug` друкує `AccessCode(***)`, а `LanError` гарантовано не містить коду доступу (`crates/lan/src/error.rs`).

**Головний вектор витоку в RTSPS:** багато бібліотек (FFmpeg, GStreamer, `url`, `retina`) приймають URL вигляду `rtsps://bblp:<access_code>@<ip>:322/...` і **друкують цей URL у повідомленнях про помилки** (як у лозі `ha-bambulab`: `Error demuxing stream (I/O Error, rtsps://bblp:SECRET@...)`), а також у debug-логах або аргументах дочірнього процесу (`ps aux`).

**Як повністю усунути витік у Slicenv:**
1. **Не будувати URL із паролем.** У власному RTSPS-клієнті URL у запитах `DESCRIBE`/`SETUP`/`PLAY` завжди чистий: `rtsps://<ip>:322/streaming/live/1`. Секрет передається **лише** у заголовку `Authorization` (сформованому з `printer.access_code.expose()` прямо перед записом у TLS-сокет) і ніколи не зберігається в структурах стану чи помилок.
2. **Не передавати секрет через CLI-аргументи чи змінні середовища** дочірнім процесам (якби коли-небудь використовувався зовнішній процес `ffmpeg`, секрет у argv видно через `/proc/<pid>/cmdline`).
3. **Запобіжник редагування (`redact_secrets`)** на межі будь-якої зовнішньої бібліотеки (якщо оберемо `ffmpeg-the-third`): перетворювати її помилки на типізовані варіанти `LanError` (`BadAccessCode`, `Unreachable`, `Protocol`, `Timeout`), а будь-яку технічну деталь перед поверненням пропускати через заміну `printer.access_code.expose()` → `***` (і не логувати сирі RTSP-заголовки `Authorization` навіть при `SLICENV_DEBUG=1`).
4. **Серійний номер у логах:** як і в решті `crates/lan`, лише через `store::redact(&printer.serial)` (останні 4 символи).

---

## 5. Рекомендація та план живої перевірки

### Порівняння варіантів

| Варіант | RTSPS-клієнт (`crates/lan`) | Декодер H.264 | Збірка (Linux / Win / macOS / Flatpak / AUR) | Розмір бінарника | Ліцензія (проти AGPL-3.0) | Оцінка | Головні ризики |
|---|---|---|---|---|---|---|---|
| **A. Власний RTSPS + `openh264` (`source` або `libloading`)** | Власний sync RTSP+RTP поверх `rustls` і `PrinterVerifier` | `openh264` за трейтом `H264Decoder` (+ режим IDR-only) | Проста скрізь, офлайн-Flatpak без системних залежностей | +1–3 МБ (`source`) або ~0 (`libloading`) | BSD-2-Clause (сумісна); патенти MPEG LA покриває лише бінарник Cisco (`libloading`) | **4–6 д** | Чи декодує OpenH264 реальний H.264-профіль Bambu (High/CABAC)? Потрібна перевірка на живому потоці P2S/X1. |
| **B. Власний RTSPS + `ffmpeg-the-third` (`libavcodec`)** | Той самий власний sync RTSP+RTP у `crates/lan` | `libavcodec` (опційно в `crates/app` або за feature-прапором) | Важка: DLL на Win, dylib/@rpath на macOS, системний `ffmpeg` в AUR і Flatpak | +15–30 МБ (Win/macOS) або системний | LGPL-2.1+ / GPL-3.0+ (сумісна з AGPL-3.0 §13; без `nonfree`) | **6–9 д** | Витрати на CI й пакування 4 платформ; ABI-версії FFmpeg 7 vs 8 між дистрибутивами. |
| **C. Нативні ОС-декодери (VA-API / VideoToolbox / Media Foundation)** | Той самий власний sync RTSP+RTP у `crates/lan` | 3 окремі бекенди в `crates/app` | Складна: різні SDK, драйвери VA-API на NVIDIA/Linux | Мінімальний | Сумісні (системні API) | **10–15 д** | Потрійна кодова база, баги драйверів, неможливість тестувати всі ОС одночасно. |

### Рекомендований шлях
1. **Перший крок (основа для будь-якого варіанту):** реалізувати в `crates/lan` **власний синхронний RTSPS-клієнт + RTP/H.264 депакетизатор** поверх наявного `tls::client_config` (`rustls`), який віддає сирі Annex-B кадри (`H264Frame { nal_units, is_keyframe }`) — без залежностей від GPU, `tokio` чи FFmpeg.
2. **Декодер — починати з Варіанту A (`openh264`) за абстрактним трейтом `H264Decoder`:**
   - спочатку перевірити реальний дамп H.264 із P2S у `openh264` (для збірок із патентним захистом на Linux Flatpak — `libloading` проти системного `org.freedesktop.Platform.openh264`; для Windows/macOS/AUR — `source` або опційне завантаження офіційного бінарника Cisco за згодою, подібно до політики плагінів у `CLAUDE.md`);
   - закласти перемикач режиму **IDR-only** (економний ~1 fps) і повного декодування зі зниженим UI-fps (5–10 fps);
   - якщо на живому P2S/X1/H2D виявиться H.264-профіль, який `openh264` не декодує стабільно — перемкнутися на **Варіант B (`ffmpeg-the-third`)** без переписування RTSPS-транспорту.

### Що потребує живого принтера (покроковий план перевірки на P2S для власника)
Виконує **лише людина** на власному P2S; нічого на принтері не змінюється, крім перемикача Liveview:

1. **Перевірити поточний стан (cloud-режим, Liveview вимкнено):**
   - упевнитися, що на екрані P2S у **Settings → Network / LAN** видно IP та 8-символьний Access Code;
   - перевірити у звіті MQTT (`cargo run -p lan --example probe -- --model N7` із `SLICENV_LAN_CODE_FILE`), що приходить у полі `ipcam.rtsp_url` (очікуємо `"disable"`).
2. **Увімкнути «LAN Only Liveview» на екрані P2S** (не обов’язково вмикати повний LAN Only Mode — заодно перевіримо, чи це працює в хмарному режимі, як на H2D).
3. **Перевірити TCP і TLS на порту 322** (без виводу коду доступу):
   - `openssl s_client -connect <IP>:322 -showcerts </dev/null` — зафіксувати: чи порт 322 відкрився, чи сертифікат має `CN=<SN>`, і **чи надсилає порт 322 проміжний CA** (`BBL Device CA N7-V2`), чи лише лист (як порт 6000 P2S у `docs/LAN.md`).
4. **Перевірити, чи порт 6000 на P2S віддає JPEG:**
   - запустити `SLICENV_LAN_CODE_FILE=<файл> cargo run -p lan --example probe -- --model N7 --camera` (знімає 1 кадр на 6000) — остаточно закриє суперечність між SimplyPrint і `OpenBambuAPI`.
5. **Зняти технічні параметри H.264-потоку на порту 322** (без збереження пароля в історії shell — читати з файлу):
   - `CODE=$(cat <файл>); ffprobe -v error -rtsp_transport tcp -show_streams "rtsps://bblp:${CODE}@<IP>:322/streaming/live/1"` (запускати з пробілом на початку або в підпроцесі з `HISTFILE=/dev/null`, щоб код не осів у `~/.bash_history`/`~/.zsh_history`);
   - **застереження (рецензія Opus):** URL з кодом у argv видно іншим процесам (`ps`, `/proc/<pid>/cmdline`) на час роботи `ffprobe`/`ffmpeg`. Для одноразової перевірки на власній машині це прийнятно, але в Slicenv так робити не можна (див. розділ 4): лише заголовок `Authorization` у власному клієнті;
   - зафіксувати: `codec_name`, **`profile`** (Baseline / Main / High), `level`, `pix_fmt`, `width×height`, `r_frame_rate`, наявність аудіодоріжки, чи є `has_b_frames`.
6. **Зняти 5-секундний сирий дамп H.264** (`ffmpeg -rtsp_transport tcp -i ... -t 5 -c:v copy -an /tmp/p2s-sample.h264`, видалити після тесту) і прогнати його через юніт-тест `openh264` — це дасть 100 % відповідь, чи підходить Варіант A без жодних здогадок.
7. **Перевірити ліміт одночасних клієнтів і keep-alive:** відкрити потік у двох клієнтах одночасно (або тримати 2+ хвилини) і зафіксувати поведінку (обрив першого, відмова другого, таймаут без `OPTIONS`/`GET_PARAMETER`).

---

## Джерела

1. Bambu Lab Wiki — Printer Network Ports (порти 322/6000, 8883, 990): https://wiki.bambulab.com/en/general/printer-network-ports
2. Bambu Lab Wiki — Enable LAN Only Mode / LAN Only Liveview: https://wiki.bambulab.com/en/knowledge-sharing/enable-lan-mode
3. Doridian / OpenBambuAPI — специфікація відео та `ipcam.rtsp_url = "disable"` на H2: https://github.com/Doridian/OpenBambuAPI
4. Home Assistant `ha-bambulab` (`pybambu`, камера RTSPS, проблеми timestamp discontinuity на P2S/H2D): https://github.com/greghesp/ha-bambulab
5. AlexxIT / `go2rtc` — підтримка `rtsps://` та `rtspx://` для Bambu Lab: https://github.com/AlexxIT/go2rtc
6. OrcaSlicer — liveview, `BambuSource` і проблеми GStreamer `gtksink` у Linux AppImage: https://github.com/OrcaSlicer/OrcaSlicer
7. SimplyPrint — огляд камер Bambu Lab (суперечлива класифікація P2S як порту 6000): https://simplyprint.io/
8. `retina` (pure-Rust RTSP-клієнт, стан підтримки TLS/`rtsps`): https://crates.io/crates/retina та https://github.com/scottlamb/retina
9. `openh264` Rust crate (`source` / `libloading` / `nasm`) і FAQ Cisco OpenH264 щодо патентів MPEG LA: https://crates.io/crates/openh264, https://github.com/ralfbiedert/openh264-rs, https://www.openh264.org/faq.html
10. Cisco OpenH264 — підтримка профілів H.264 (Baseline / Main / High): https://github.com/cisco/openh264
11. `ffmpeg-next` та `ffmpeg-the-third` (обгортки FFmpeg у Rust, LGPL/GPL): https://crates.io/crates/ffmpeg-next, https://crates.io/crates/ffmpeg-the-third
12. `cros-codecs` / `cros-libva` (VA-API у Rust): https://crates.io/crates/cros-codecs
13. Внутрішні файли Slicenv: `LICENSE` (AGPL-3.0-or-later), `docs/LAN.md`, `crates/lan/src/camera.rs`, `crates/lan/src/tls.rs`, `crates/lan/src/ftps.rs`, `crates/lan/src/store.rs`, `crates/lan/src/error.rs`, `packaging/flatpak/app.borys.slicenv.yml`, `packaging/aur/slicenv-git/PKGBUILD`.
