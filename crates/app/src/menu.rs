//! Вспливне меню в стилі Zed: пункти з іконкою (або галочкою), підписом і підказкою клавіш, роздільники,
//! вимкнені пункти (з підказкою «чому») і вкладені підменю, що відкриваються збоку
//! (ліворуч, якщо праворуч не вистачає місця). Меню лише малює; що саме відбувається при
//! кліку, вирішують замикання пунктів, а стан (позиція, відкрите підменю) тримає власник.

use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, MouseDownEvent, Pixels, Point, SharedString, Window, anchored,
    deferred, div, point, prelude::*, px, size,
};
use crate::ui::Raised as _;
use crate::ui::Tooltip;

use crate::{
    theme::zed,
    ui::{self, IconName},
    workspace::Workspace,
};

pub type Action = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

const ROW: f32 = 24.;
const SEPARATOR: f32 = 9.;
const PAD: f32 = 4.;
// 272: «Пересунути пластину праворуч» з іконкою не вміщалася в 248 (обрізано, п. 32);
// шрифти Windows ширші, тож із запасом.
const ROOT_WIDTH: f32 = 272.;
const SUB_WIDTH: f32 = 248.;
const MARGIN: f32 = 4.;

#[derive(Clone)]
pub enum Entry {
    Item(Item),
    Separator,
}

#[derive(Clone)]
pub struct Item {
    pub icon: Option<IconName>,
    pub label: SharedString,
    pub shortcut: Option<&'static str>,
    /// `Some` — пункт-перемикач: на місці іконки галочка (або порожньо).
    pub checked: Option<bool>,
    pub enabled: bool,
    /// Підказка до вимкненого пункту («скоро», «немає відомого файлу»…).
    pub hint: Option<SharedString>,
    pub action: Option<Action>,
    pub submenu: Vec<Entry>,
    /// Посилання праворуч у рядку (підпис, URL): клікабельне й у вимкненому пункті.
    pub link: Option<(&'static str, &'static str)>,
}

impl Item {
    /// `label` — ключ українською; перекладається за мовою інтерфейсу.
    pub fn new(label: &str) -> Self {
        Self::raw(crate::i18n::tr(label))
    }

    /// Підпис без перекладу (назви пластин, об’єктів із файлу).
    pub fn raw(label: impl Into<SharedString>) -> Self {
        Self {
            icon: None,
            label: label.into(),
            shortcut: None,
            checked: None,
            enabled: true,
            hint: None,
            action: None,
            submenu: Vec::new(),
            link: None,
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn shortcut(mut self, keys: &'static str) -> Self {
        self.shortcut = Some(keys);
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    pub fn on(
        mut self,
        action: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> Self {
        self.action = Some(Rc::new(action));
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Вимикає пункт; `hint` (ключ українською) з’являється підказкою при наведенні.
    pub fn disabled(mut self, hint: &str) -> Self {
        self.enabled = false;
        self.hint = Some(crate::i18n::tr(hint).into());
        self
    }

    /// Посилання в рядку (наприклад, сайт програми, без якої пункт вимкнено).
    pub fn link(mut self, label: &'static str, url: &'static str) -> Self {
        self.link = Some((label, url));
        self
    }

    pub fn submenu(mut self, entries: Vec<Entry>) -> Self {
        self.submenu = entries;
        self
    }

    pub fn entry(self) -> Entry {
        Entry::Item(self)
    }
}

fn height(entries: &[Entry]) -> f32 {
    PAD * 2.
        + entries
            .iter()
            .map(|e| match e {
                Entry::Item(_) => ROW,
                Entry::Separator => SEPARATOR,
            })
            .sum::<f32>()
}

/// Верх рядка `index` відносно верху меню.
fn row_top(entries: &[Entry], index: usize) -> f32 {
    PAD + entries[..index]
        .iter()
        .map(|e| match e {
            Entry::Item(_) => ROW,
            Entry::Separator => SEPARATOR,
        })
        .sum::<f32>()
}

/// Рамки кореня й відкритих підменю (`path` — індекси рядків, від кореня). Усе в пікселях вікна.
fn layout<'a>(
    position: Point<Pixels>,
    entries: &'a [Entry],
    path: &[usize],
    (win_w, win_h): (f32, f32),
) -> Vec<(Bounds<Pixels>, &'a [Entry])> {
    let h = height(entries);
    let left = f32::from(position.x).min(win_w - ROOT_WIDTH - MARGIN).max(MARGIN);
    let top = f32::from(position.y).min(win_h - h - MARGIN).max(MARGIN);
    let root = Bounds::new(point(px(left), px(top)), size(px(ROOT_WIDTH), px(h)));
    let mut panels = vec![(root, entries)];
    let mut leftwards = false;
    for &row in path {
        let (parent, entries) = panels[panels.len() - 1];
        let Some(Entry::Item(item)) = entries.get(row) else { break };
        if item.submenu.is_empty() {
            break;
        }
        let sub_h = height(&item.submenu);
        // Праворуч, а за краєм вікна — ліворуч від батька; далі так само, щоб не накрити перше меню.
        let right = f32::from(parent.right());
        leftwards |= right + SUB_WIDTH + MARGIN > win_w;
        let x = if !leftwards {
            right - 2.
        } else {
            (f32::from(parent.left()) - SUB_WIDTH + 2.).max(MARGIN)
        };
        let y = (f32::from(parent.top()) + row_top(entries, row) - PAD)
            .min(win_h - sub_h - MARGIN)
            .max(MARGIN);
        panels.push((Bounds::new(point(px(x), px(y)), size(px(SUB_WIDTH), px(sub_h))), item.submenu.as_slice()));
    }
    panels
}

/// Рядок `row` рівня `depth` під курсором: глибші підменю закриваються, його власне — відкривається.
pub fn hover_path(path: &[usize], depth: usize, row: Option<usize>) -> Vec<usize> {
    path.iter().copied().take(depth).chain(row).collect()
}

type Hover = fn(&mut Workspace, usize, Option<usize>, &mut Context<Workspace>);

/// Малює меню (і відкрите підменю) як окремі шари поверх вікна.
/// `path` — відкриті підменю; `close` викликається при кліку на пункт і поза меню; `hover` — коли
/// курсор заходить на рядок: глибина панелі й `Some(індекс)` для рядка з підменю, інакше `None`.
pub fn render(
    id: &'static str,
    position: Point<Pixels>,
    entries: &[Entry],
    path: &[usize],
    close: fn(&mut Workspace, &mut Context<Workspace>),
    hover: Hover,
    window: &Window,
    cx: &mut Context<Workspace>,
) -> Vec<AnyElement> {
    let win = window.viewport_size();
    let panels = layout(position, entries, path, (f32::from(win.width), f32::from(win.height)));
    let all: Rc<[Bounds<Pixels>]> = panels.iter().map(|(bounds, _)| *bounds).collect();
    panels
        .into_iter()
        .enumerate()
        .map(|(depth, (_, entries))| panel((id, depth), entries, path.get(depth).copied(), all.clone(), close, hover, cx))
        .collect()
}

fn panel(
    id: (&'static str, usize),
    entries: &[Entry],
    open_sub: Option<usize>,
    panels: Rc<[Bounds<Pixels>]>,
    close: fn(&mut Workspace, &mut Context<Workspace>),
    hover: Hover,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let z = zed();
    let bounds = panels[id.1];
    let rows = entries.iter().enumerate().map(|(index, entry)| match entry {
        Entry::Separator => div()
            .h(px(SEPARATOR))
            .flex()
            .items_center()
            .child(div().h(px(1.)).w_full().bg(z.border_variant))
            .into_any_element(),
        Entry::Item(item) => {
            let has_sub = !item.submenu.is_empty();
            let enabled = item.enabled;
            let action = item.action.clone();
            let hint = item.hint.clone();
            let open = open_sub == Some(index);
            let color = if enabled { z.text } else { z.text_placeholder };
            div()
                .id((id.0, id.1 * 1000 + index))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .h(px(ROW))
                .px(px(8.))
                .rounded(px(4.))
                .text_sm()
                .text_color(color)
                .when(enabled, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(z.element_hover))
                        .active(|s| s.bg(z.element_selected))
                })
                .when(open, |d| d.bg(z.element_hover))
                .child(
                    div()
                        .flex_none()
                        .size(px(14.))
                        .children(match item.checked {
                            Some(checked) => checked.then_some(IconName::Check),
                            None => item.icon,
                        }
                        .map(|i| ui::icon(i).text_color(if enabled {
                            z.text_muted
                        } else {
                            z.text_placeholder
                        }))),
                )
                .child(div().flex_1().min_w_0().truncate().child(item.label.clone()))
                .when_some(item.shortcut, |d, keys| {
                    d.child(
                        div()
                            .flex_none()
                            .font_family(crate::theme::MONO_FONT)
                            .text_xs()
                            .text_color(z.text_placeholder)
                            .child(keys),
                    )
                })
                .when(has_sub, |d| {
                    d.child(ui::icon(IconName::ChevronRight).text_color(z.text_muted))
                })
                .when_some(item.link, |d, (label, url)| {
                    d.child(
                        div()
                            .id(("menu-link", id.1 * 1000 + index))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(3.))
                            .text_xs()
                            .text_color(z.accent)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(label)
                            .child(ui::icon(IconName::ExternalLink).size(px(11.)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                close(this, cx);
                                cx.open_url(url);
                            })),
                    )
                })
                .when_some(hint.filter(|_| !enabled), |d, hint| {
                    d.tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                })
                .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                    if *inside {
                        hover(this, id.1, has_sub.then_some(index), cx);
                    }
                }))
                .when(enabled && !has_sub, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        close(this, cx);
                        if let Some(action) = &action {
                            action(this, window, cx);
                        }
                    }))
                })
                .into_any_element()
        }
    });
    let menu = div()
        .id(id)
        .occlude()
        .relative()
        .child(ui::menu_area())
        .w(bounds.size.width)
        .flex()
        .flex_col()
        .p(px(PAD))
        .rounded(px(6.))
        .border_1()
        .border_color(z.border)
        .raised(ui::Layer::Menu)
        .text_color(z.text)
        .children(rows)
        // Клік поза всіма панелями закриває меню; клік у підменю — не «поза» коренем.
        .on_mouse_down_out(cx.listener(move |this, e: &MouseDownEvent, _, cx| {
            if !panels.iter().any(|panel| panel.contains(&e.position)) {
                close(this, cx);
            }
        }));
    deferred(anchored().position(bounds.origin).snap_to_window().child(menu))
        .with_priority(3)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu() -> Vec<Entry> {
        let leaf = |name: &str| Item::raw(name.to_owned()).entry();
        let kind = Item::raw("kind").submenu(vec![leaf("cube"), leaf("disc")]).entry();
        vec![leaf("copy"), Entry::Separator, Item::raw("add").submenu(vec![leaf("x"), kind]).entry()]
    }

    #[test]
    fn nested_submenus_open_beside_their_parent_and_stay_in_the_window() {
        let menu = menu();
        let at = |x: f32, path: &[usize]| layout(point(px(x), px(780.)), &menu, path, (1280., 800.));
        assert_eq!(at(100., &[]).len(), 1);
        // Рядок без підменю нічого не відкриває.
        assert_eq!(at(100., &[0]).len(), 1);
        let panels = at(100., &[2, 1]);
        assert_eq!(panels.len(), 3);
        assert!(panels[1].0.left() > panels[0].0.left() && panels[2].0.left() > panels[1].0.left());
        // Біля правого краю — ліворуч.
        let panels = at(1200., &[2, 1]);
        assert!(panels[2].0.left() < panels[1].0.left() && panels[1].0.left() < panels[0].0.left());
        for (bounds, _) in panels {
            assert!(bounds.top() >= px(0.) && bounds.bottom() <= px(800.));
        }
    }

    #[test]
    fn hovering_closes_deeper_submenus() {
        assert_eq!(hover_path(&[2, 1], 0, None), Vec::<usize>::new());
        assert_eq!(hover_path(&[2, 1], 0, Some(4)), [4]);
        assert_eq!(hover_path(&[2, 1], 1, None), [2]);
        assert_eq!(hover_path(&[2, 1], 2, None), [2, 1]);
    }
}
