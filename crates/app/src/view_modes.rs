//! Режими вигляду сцени «Підготовки» й «Перегляду»: перемикачі під кубом навігації та клавіші.
//! У «Фото» їх немає: там власна студія. Вибір людини діє знову, щойно вона звідти виходить.
use crate::{
    ui::{self, IconName, Toggle},
    workspace::{Page, Workspace},
};
use gpui::{AnyElement, Context, Hsla, prelude::*};

impl Workspace {
    /// Чи сцена зараз у «Фото», де режими вигляду не діють.
    pub(crate) fn photo_scene(&self) -> bool {
        self.page == Page::Preview && self.preview.as_ref().is_some_and(|p| p.photo_on())
    }

    fn toggle_xray(&mut self, cx: &mut Context<Self>) {
        self.xray = !self.xray;
        self.dirty = true;
        cx.notify();
    }

    fn toggle_perspective(&mut self, cx: &mut Context<Self>) {
        self.preferences.orthographic = !self.preferences.orthographic;
        self.cancel_navigation();
        self.sync_view_modes(cx);
        self.dirty = true;
        self.save_preferences(cx);
        cx.notify();
    }

    /// Клавіші режимів вигляду: X — рентген, P — перспектива.
    pub(crate) fn view_mode_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if self.photo_scene() {
            return false;
        }
        match key {
            "x" => self.toggle_xray(cx),
            "p" => self.toggle_perspective(cx),
            _ => return false,
        }
        true
    }

    /// Перед кадром: сцена показує вибране, а «Фото» — без режимів. Камера переходить сама й з
    /// будь-якої причини: перемикач, вхід у «Фото», інша вкладка.
    pub(crate) fn sync_view_modes(&mut self, cx: &gpui::App) {
        let photo = self.photo_scene();
        self.renderer.set_xray(self.xray && !photo);
        let orthographic = self.preferences.orthographic && !photo;
        if self.camera.orthographic != orthographic {
            self.camera.set_orthographic(orthographic, self.orbit_pivot(None, cx));
        }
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
        ui::icon_button("view-perspective", IconName::Cuboid, "Вигляд без перспективи (P)")
            .text_color(color)
            .toggled(ws.preferences.orthographic)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_perspective(cx)))
            .into_any_element(),
    ]
}
