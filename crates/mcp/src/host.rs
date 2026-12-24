//! Transport-independent execution boundary. GUI hosts marshal these jobs to GPUI.
use crate::session::{RenderArgs, Session, SliceArgs, SliceJob};
use anyhow::Result;
use serde_json::Value;
use std::sync::Mutex;
pub type Operation = Box<dyn FnOnce(&mut Session) -> Result<Value> + Send>;
pub trait Host: Send + Sync + 'static {
    fn open_is_edit(&self) -> bool {
        false
    }
    /// Чи є в хоста вікно, стан якого віддає `ui_state`. Без нього інструмента немає в `tools/list`.
    fn has_ui(&self) -> bool {
        false
    }
    /// Read-only знімок стану GUI (той самий JSON, що `SLICENV_UI_TRACE`).
    fn ui_state(&self) -> Result<Value> {
        anyhow::bail!("ui_state доступний лише в застосунку Slicenv")
    }
    /// PNG пластини й опис кадру (`render_plate`). Рендерер є лише в застосунку: крейт `mcp`
    /// не залежить від wgpu/GPUI, тож stdio-хост відповідає зрозумілою помилкою.
    fn render_plate(&self, _args: RenderArgs) -> Result<(Vec<u8>, Value)> {
        anyhow::bail!(
            "render_plate доступний лише в застосунку Slicenv: увімкніть сервер у Налаштування → «Claude й інші AI» і підключіться по HTTP. slicenv-mcp (stdio) не має 3D-рендерера; розкладку описують project_summary і transform_object"
        )
    }
    fn call(&self, name: &'static str, operation: Operation) -> Result<Value>;
    fn prepare_slice(&self, args: SliceArgs) -> Result<SliceJob>;
    /// Нарізка цілком (блокує викликача до завершення). `cancellation` — від сервера:
    /// `notifications/cancelled` зупиняє рушій, з нього ж читається прогрес. GUI-хост
    /// запускає нарізку у власному реєстрі фонових задач, щоб скасування й застарілість
    /// були спільні.
    fn slice(&self, args: SliceArgs, cancellation: slicer::SliceCancellation) -> Result<Value> {
        self.prepare_slice(args)?.run_cancellable(&cancellation)
    }
}
impl Host for Mutex<Session> {
    fn call(&self, _: &'static str, operation: Operation) -> Result<Value> {
        operation(
            &mut *self
                .lock()
                .map_err(|_| anyhow::anyhow!("сесію пошкоджено"))?,
        )
    }
    fn prepare_slice(&self, args: SliceArgs) -> Result<SliceJob> {
        self.lock()
            .map_err(|_| anyhow::anyhow!("сесію пошкоджено"))?
            .prepare_slice(args)
    }
    /// Рушій працює поза блокуванням; нарізка належить стану, з якого її почато.
    fn slice(&self, args: SliceArgs, cancellation: slicer::SliceCancellation) -> Result<Value> {
        let lock = || self.lock().map_err(|_| anyhow::anyhow!("сесію пошкоджено"));
        let (job, basis) = {
            let mut session = lock()?;
            (session.prepare_slice(args)?, session.slice_basis()?)
        };
        let value = job.run_cancellable(&cancellation)?;
        lock()?.record_slice(basis, &value);
        Ok(value)
    }
}
