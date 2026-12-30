//! Режими вигляду сцени «Підготовки» й «Перегляду»: перемикачі під кубом навігації та клавіші.
//! У «Фото» їх немає: там власна студія. Вибір людини діє знову, щойно вона звідти виходить.
use crate::{
    ui::{self, IconName, Toggle},
    workspace::{Page, Workspace},
};
use gpui::{AnyElement, Context, Hsla, prelude::*};

impl Workspace {
    /// Чи сцена зараз у «Фото», де режими вигляду не діють.
    fn photo_scene(&self) -> bool {
        self.page == Page::Preview && self.preview.as_ref().is_some_and(|p| p.photo_on())
    }

    fn toggle_xray(&mut self, cx: &mut Context<Self>) {
        self.xray = !self.xray;
        self.dirty = true;
        cx.notify();
    }

    /// Клавіші режимів вигляду: X — рентген.
    pub(crate) fn view_mode_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if self.photo_scene() {
            return false;
        }
        match key {
            "x" => self.toggle_xray(cx),
            _ => return false,
        }
        true
    }

    /// Перед кадром: рендерер показує вибране, а в «Фото» — без режимів.
    pub(crate) fn sync_view_modes(&mut self) {
        self.renderer.set_xray(self.xray && !self.photo_scene());
    }
}

/// Кнопки під кубом навігації.
pub(crate) fn buttons(ws: &Workspace, color: Hsla, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    if ws.photo_scene() {
        return Vec::new();
    }
    vec![
        ui::icon_button("view-xray", IconName::Bone, "Рентген: показати, що всередині (X)")
            .text_color(color)
            .toggled(ws.xray)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_xray(cx)))
            .into_any_element(),
    ]
}
