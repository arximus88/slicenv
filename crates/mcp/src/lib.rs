//! MCP-сервер для Slicenv: AI-агенти читають і редагують проєкт та нарізають його.
//!
//! * [`session`] — шар інструментів (чистий Rust, без MCP);
//! * [`server`] — тонка обгортка `rmcp`: розкладає `tools/call` на методи сесії;
//! * `import` — джерело моделі для `add_model` і `replace_model` (шлях, URL, base64);
//! * [`render`] — CPU-растеризатор для `render_view` / `pick` (без GPU);
//! * [`status`] — стан принтера з хмари (лише читання).

mod import;
pub mod server;
pub mod session;
mod status;
pub mod render;

pub use server::Server;
pub use session::Session;
pub mod host;
pub mod http;
