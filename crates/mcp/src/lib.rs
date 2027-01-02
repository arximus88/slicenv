//! MCP-сервер для Slicenv: AI-агенти читають і редагують проєкт та нарізають його.
//!
//! * [`changes`] — що в налаштуваннях змінив чат: список перед друком і позначка у 3MF;
//! * [`engines`] — нарізка рушієм, якого не вибрано у вікні;
//! * [`english`] — переклад спільних із вікном текстів для моделі;
//! * [`session`] — шар інструментів (чистий Rust, без MCP);
//! * [`server`] — тонка обгортка `rmcp`: розкладає `tools/call` на методи сесії;
//! * `import` — джерело моделі для `add_model` і `replace_model` (шлях, URL, base64);
//! * [`render`] — CPU-растеризатор для `render_view` / `pick` (без GPU);
//! * `layers` — шари нарізки для `render_layers` (без GPU);
//! * [`relay`] — вихідний WebSocket до воркера (docs/RELAY.md), щоб чат claude.ai бачив застосунок;
//! * [`migration`] — налаштування проєкту під схему іншого рушія;
//! * [`oauth`] — вхід на спільний сервер: код, підтвердження, видані дозволи;
//! * [`remote`] — окремий перелік інструментів для нього;
//! * [`status`] — стан принтера з хмари (лише читання).

pub mod changes;
pub mod engines;
pub mod english;
mod import;
mod layer_events;
mod layers;
pub mod migration;
pub mod server;
pub mod session;
mod status;
pub mod oauth;
pub mod relay;
pub mod remote;
pub mod part_ids;
pub mod plate_fit;
pub mod render;

pub use server::Server;
pub use session::Session;
pub mod host;
pub mod http;
mod uploads;
