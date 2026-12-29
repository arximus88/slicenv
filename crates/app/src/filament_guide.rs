//! Каталог філаментів Bambu Lab: картки матеріалів зі знімком зразка у вибраному кольорі,
//! властивості, умови друку й дія «взяти для друку» — профіль під поточний принтер і колір.
//!
//! Дані — [`slicer::filament_guide`]. Знімки рендеряться на місці (`viewer::specimen`, той
//! самий «Фото», що показує нарізку) окремим рендерером у фоні, по одному: спершу великий
//! вибраний, далі обкладинки карток. Кадр в’юпорта на це не чекає; з закриттям вікна
//! рендерер і знімки звільняються.

use std::{collections::HashMap, rc::Rc, sync::Arc, sync::Mutex};

use gpui::{
    AnyElement, Context, Entity, FontWeight, ObjectFit, RenderImage, ScrollHandle, SharedString, Subscription, Window, div, img,
    prelude::*, px,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use slicer::{Glue, GuideColor, GuideFilament, filament_guide};

use crate::{
    filament_color::hex_rgb,
    i18n::tr,
    theme::zed,
    ui::{self, IconName, PrimaryAction as _, Tooltip},
    widgets::{self, ToastKind},
    workspace::Workspace,
};

const COVER_PX: u32 = 320;
const PHOTO_PX: u32 = 640;
const CARD_MIN: f32 = 160.;
const CARD_GAP: f32 = 10.;
const DETAIL_W: f32 = 320.;
/// Колір зразка матеріалу, для якого виробник кольорів не наводить.
const NO_COLOR: &str = "#8E9089";
/// Тло знімка (`Stage::Catalog`) — до готовності знімка на ньому стоїть назва.
const PAPER: u32 = 0xf0f0f0;

/// Групи фільтра: підпис і матеріали.
const GROUPS: [(&str, &[&str]); 7] = [
    ("Усі", &[]),
    ("PLA", &["PLA"]),
    ("PETG", &["PETG"]),
    ("ABS / ASA", &["ABS", "ASA"]),
    ("TPU", &["TPU"]),
    ("Інженерні", &["PC", "PET", "PAHT", "PA6", "PPS", "PPA"]),
    ("Підтримки", &["Support"]),
];

/// Ширина картки, щоб ряд заповнив вікно завширшки `modal` без порожньої смуги.
fn card_width(modal: f32) -> f32 {
    // Рамка й поля вікна, права панель, проміжок, смуга прокрутки.
    let list = modal - 2. - 24. - DETAIL_W - 14. - 12.;
    let columns = ((list + CARD_GAP) / (CARD_MIN + CARD_GAP)).floor().max(1.);
    ((list - (columns - 1.) * CARD_GAP) / columns).floor()
}

/// Скільки кружків показує картка: два рядки; коли не вміщаються — з місцем для «+N».
fn dot_limit(card: f32, colors: usize) -> usize {
    let slots = 2 * ((card - 18.) / 18.).floor() as usize;
    if colors <= slots { slots } else { slots - 2 }
}

/// Знімок: матеріал, колір (індекс), сторона.
type ShotKey = (usize, usize, u32);

/// Профіль поточного принтера для кожного матеріалу каталогу (за індексом).
type Profiles = Vec<Option<String>>;

pub struct FilamentGuide {
    group: usize,
    query: Entity<InputState>,
    selected: usize,
    /// Вибраний колір кожного матеріалу.
    colors: Vec<usize>,
    profiles: Profiles,
    machine: SharedString,
    shots: HashMap<ShotKey, Arc<RenderImage>>,
    renderer: Arc<Mutex<Option<(viewer::Renderer, viewer::specimen::Specimen)>>>,
    /// Знімок зараз рендериться.
    busy: bool,
    /// Рендерера немає (GPU недоступний) — картки лишаються з кольоровою плиткою.
    no_gpu: bool,
    height: f32,
    card: f32,
    scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    _sub: Subscription,
}

fn color_of(f: &GuideFilament, index: usize) -> Option<&GuideColor> {
    f.colors.get(index)
}

fn first_hex(f: &GuideFilament, index: usize) -> &str {
    color_of(f, index).map_or(NO_COLOR, |c| c.hex[0].as_str())
}

/// Пресет «Фото»: за назвою матеріалу, як для профілю; прозорий колір — «Напівпрозорий».
fn photo_preset(table: &viewer::MaterialTable, f: &GuideFilament, index: usize) -> usize {
    let clear = color_of(f, index).is_some_and(GuideColor::is_clear);
    clear
        .then(|| table.index_of("translucent"))
        .flatten()
        .unwrap_or_else(|| table.select(&f.material, &format!("Bambu {}", f.name)))
}

/// Матеріал «Фото» для філаменту в кольорі `index`.
fn photo_material(f: &GuideFilament, index: usize) -> viewer::PhotoMaterial {
    let table = viewer::MaterialTable::builtin();
    let preset = photo_preset(&table, f, index);
    let mut m = table.resolve(preset, hex_rgb(first_hex(f, index)).unwrap_or([0.56; 3]));
    if f.name == "PETG Matte" {
        viewer::specimen::petg_matte(&mut m);
    }
    if table.presets[preset].dual_color {
        m.color2 = color_of(f, index).and_then(|c| c.hex.get(1)).and_then(|h| hex_rgb(h));
    }
    m
}

/// Знімок у BGRA для `RenderImage`.
fn render_shot(renderer: &Mutex<Option<(viewer::Renderer, viewer::specimen::Specimen)>>, material: viewer::PhotoMaterial, size: u32) -> anyhow::Result<image::RgbaImage> {
    let mut slot = renderer.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        let r = viewer::Renderer::new()?;
        let vases = viewer::specimen::Specimen::new(&r);
        *slot = Some((r, vases));
    }
    let (r, vases) = slot.as_mut().expect("рендерер щойно створено");
    let mut shot = vases.shot(r, material, size)?;
    for p in shot.pixels_mut() {
        p.0.swap(0, 2);
    }
    Ok(shot)
}

fn range(v: [u16; 2], unit: &str) -> String {
    if v[0] == v[1] { format!("{} {unit}", v[0]) } else { format!("{}–{} {unit}", v[0], v[1]) }
}

fn number(v: f32) -> String {
    crate::i18n::decimal(&v.to_string())
}

impl FilamentGuide {
    fn new(profiles: Profiles, machine: SharedString, current: Option<(usize, Option<String>)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let guide = filament_guide();
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Пошук матеріалу чи кольору…")));
        let sub = cx.subscribe(&query, |_: &mut Self, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut colors = vec![0; guide.len()];
        let mut selected = 0;
        if let Some((index, hex)) = current {
            selected = index;
            let same = |c: &GuideColor| hex.as_deref().is_some_and(|h| c.hex.len() == 1 && c.hex[0][..7].eq_ignore_ascii_case(h));
            colors[index] = guide[index].colors.iter().position(same).unwrap_or(0);
        }
        Self {
            group: 0,
            query,
            selected,
            colors,
            profiles,
            machine,
            shots: HashMap::new(),
            renderer: Arc::default(),
            busy: false,
            no_gpu: false,
            height: 560.,
            card: CARD_MIN,
            scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            _sub: sub,
        }
    }

    fn shown(&self, cx: &Context<Self>) -> Vec<usize> {
        let query = self.query.read(cx).value().trim().to_lowercase();
        let materials = GROUPS[self.group].1;
        filament_guide()
            .iter()
            .enumerate()
            .filter(|(_, f)| materials.is_empty() || materials.contains(&f.material.as_str()))
            .filter(|(_, f)| {
                query.is_empty()
                    || f.name.to_lowercase().contains(&query)
                    || f.colors.iter().any(|c| c.name.to_lowercase().contains(&query))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Наступний знімок, якого бракує: великий вибраний, потім обкладинки показаних карток.
    fn next_shot(&self, shown: &[usize]) -> Option<ShotKey> {
        std::iter::once((self.selected, self.colors[self.selected], PHOTO_PX))
            .chain(shown.iter().map(|&i| (i, self.colors[i], COVER_PX)))
            .find(|k| !self.shots.contains_key(k))
    }

    fn pump(&mut self, shown: &[usize], cx: &mut Context<Self>) {
        if self.busy || self.no_gpu {
            return;
        }
        let Some(key) = self.next_shot(shown) else { return };
        self.busy = true;
        let material = photo_material(&filament_guide()[key.0], key.1);
        let renderer = self.renderer.clone();
        cx.spawn(async move |this, cx| {
            let shot = cx.background_executor().spawn(async move { render_shot(&renderer, material, key.2) }).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match shot {
                    Ok(shot) => {
                        this.shots.insert(key, Arc::new(RenderImage::new(vec![image::Frame::new(shot)])));
                    }
                    Err(e) => {
                        eprintln!("[filament-guide] {e:#}");
                        this.no_gpu = true;
                    }
                }
                // Кадр сам попросить наступний знімок.
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn select(&mut self, index: usize, color: Option<usize>, cx: &mut Context<Self>) {
        if self.selected != index {
            self.detail_scroll.set_offset(gpui::Point::default());
        }
        self.selected = index;
        if let Some(color) = color {
            self.colors[index] = color;
        }
        cx.notify();
    }

    /// Профіль і колір, якими друкуватиме головна кнопка.
    fn choice(&self) -> Option<(String, Option<String>)> {
        let profile = self.profiles[self.selected].clone()?;
        let color = color_of(&filament_guide()[self.selected], self.colors[self.selected]).map(|c| c.hex[0][..7].to_owned());
        Some((profile, color))
    }

    /// Знімок або, поки його немає, плитка кольору на тому самому папері.
    fn picture(&self, index: usize, size: u32, side: f32, round: fn(gpui::Img) -> gpui::Img) -> gpui::Div {
        let color = self.colors[index];
        let shot = self.shots.get(&(index, color, size)).or_else(|| self.shots.get(&(index, color, COVER_PX)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(side))
            .bg(gpui::rgb(PAPER))
            .map(|d| match shot {
                Some(shot) => d.child(img(shot.clone()).size(px(side)).object_fit(ObjectFit::Cover).map(round)),
                None => d.child(div().size(px(side * 0.3)).rounded_full().bg(hsla(first_hex(&filament_guide()[index], color)))),
            })
    }

    fn swatches(&self, index: usize, limit: usize, size: f32, id: &'static str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let z = zed();
        let f = &filament_guide()[index];
        let current = self.colors[index];
        let mut out: Vec<AnyElement> = f
            .colors
            .iter()
            .enumerate()
            .take(limit)
            .map(|(c, color)| {
                let tip: SharedString =
                    if color.name.is_empty() { color.hex[0].clone().into() } else { format!("{} · {}", color.name, color.hex[0]).into() };
                div()
                    .id((id, index * 1000 + c))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(size + 6.))
                    .rounded_full()
                    .border_1()
                    .border_color(if c == current { z.accent } else { gpui::transparent_black() })
                    .cursor_pointer()
                    .hover(|s| s.bg(z.element_hover))
                    .child(dot(color, size))
                    .role(gpui::Role::Button)
                    .aria_label(tip.clone())
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.select(index, Some(c), cx);
                    }))
                    .into_any_element()
            })
            .collect();
        if f.colors.len() > limit {
            out.push(
                div()
                    .px(px(4.))
                    .text_xs()
                    .text_color(z.text_muted)
                    .child(format!("+{}", f.colors.len() - limit))
                    .into_any_element(),
            );
        }
        out
    }

    fn card(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let z = zed();
        let f = &filament_guide()[index];
        let on = index == self.selected;
        div()
            .id(("guide-card", index))
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.card))
            .rounded(px(6.))
            .overflow_hidden()
            .border_1()
            .border_color(if on { z.accent } else { z.border_variant })
            .bg(if on { z.accent_bg } else { z.editor })
            .cursor_pointer()
            .hover(|s| s.border_color(if on { z.accent } else { z.border }))
            .child(self.picture(index, COVER_PX, self.card - 2., |i| i.rounded_t(px(5.))).rounded_t(px(5.)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(z.text)
                            .child(f.name.clone()),
                    )
                    // Два рядки кольорів — однакова висота карток.
                    .child(div().flex().flex_wrap().items_center().h(px(36.)).children(self.swatches(index, dot_limit(self.card, f.colors.len()), 12., "guide-dot", cx))),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.select(index, None, cx)))
            .into_any_element()
    }

    fn detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let z = zed();
        let f = &filament_guide()[self.selected];
        let color = color_of(f, self.colors[self.selected]);
        let label = |text: &'static str| div().text_xs().text_color(z.text_muted).child(tr(text));
        let row = |name: &'static str, value: String| {
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .text_sm()
                .child(div().w(px(104.)).flex_none().text_color(z.text_muted).child(tr(name)))
                .child(div().flex_1().min_w_0().whitespace_normal().text_color(z.text).child(value))
        };
        let bars: Vec<_> = [
            ("Ударна в’язкість", f.toughness, 80.6, tr("кДж/м²")),
            ("Міцність", f.strength, 208.0, tr("МПа")),
            ("Жорсткість", f.stiffness, 9860.0, tr("МПа")),
            ("Зчеплення шарів", f.layer_adhesion, 25.9, tr("кДж/м²")),
            ("Теплостійкість", f.heat, 264.0, "°C".to_owned()),
        ]
        .into_iter()
        .filter_map(|(name, value, max, unit)| Some((name, value?, max, unit)))
        .map(|(name, value, max, unit)| {
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_sm()
                        .child(div().text_color(z.text_muted).child(tr(name)))
                        .child(div().text_color(z.text).child(format!("{} {unit}", number(value)))),
                )
                .child(
                    div()
                        .h(px(4.))
                        .rounded(px(2.))
                        .bg(z.element)
                        .child(div().h_full().rounded(px(2.)).bg(z.accent).w(gpui::relative((value / max).clamp(0.02, 1.0)))),
                )
        })
        .collect();
        let plates = f
            .plates
            .iter()
            .map(|(name, lo, hi)| format!("{name}: {}", range([*lo, *hi], "°C")))
            .collect::<Vec<_>>()
            .join("\n");
        let fan = match f.fan {
            [0, 0] => tr("вимкнено"),
            [100, 100] => tr("увімкнено"),
            [lo, hi] => format!("{lo}–{hi} %"),
        };
        let hours = range([f.drying[2], f.drying[3]], &tr("год"));
        let drying = format!(
            "{} · {hours}{}",
            range([f.drying[0], f.drying[1]], "°C"),
            if f.dry_first { tr(", обов’язково перед друком") } else { String::new() }
        );
        let nozzle = format!(
            "{} {} {}{}",
            tr("від"),
            crate::i18n::decimal(&f.min_nozzle.to_string()),
            tr("мм"),
            if f.hardened_nozzle { tr(", загартована сталь") } else { String::new() }
        );
        let glue = tr(match f.glue {
            Glue::None => "не потрібен",
            Glue::Recommended => "радять",
            Glue::Required => "потрібен",
            Glue::Avoid => "не радять",
        });
        let need = |on: bool| tr(if on { "потрібна" } else { "не потрібна" });
        let name = color.map(|c| {
            let hex = c.hex.iter().map(|h| &h[..7]).collect::<Vec<_>>().join(" + ");
            if c.name.is_empty() { hex } else { format!("{} · {hex}", c.name) }
        });
        div()
            .id("guide-detail")
            .track_scroll(&self.detail_scroll)
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(12.))
            .w(px(DETAIL_W))
            .h_full()
            .overflow_y_scroll()
            .pr(px(12.))
            .child(self.picture(self.selected, PHOTO_PX, DETAIL_W - 12., |i| i.rounded(px(6.))).rounded(px(6.)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(z.text).child(format!("Bambu {}", f.name)))
                    .children(name.map(|n| div().text_sm().text_color(z.text_muted).child(n))),
            )
            .child(div().flex().flex_wrap().children(self.swatches(self.selected, usize::MAX, 18., "guide-color", cx)))
            .when(!bars.is_empty(), |d| {
                d.child(div().flex().flex_col().gap(px(8.)).child(label("Властивості надрукованого")).children(bars))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(label("Умови друку"))
                    .child(row("Температура", range(f.nozzle_temp, "°C")))
                    .child(row("Сопло", nozzle))
                    .child(row("Стіл", plates))
                    .child(row("Швидкість", format!("{} {} {}", tr("до"), f.max_speed, tr("мм/с"))))
                    .child(row("Обдув", fan))
                    .child(row("Клей", glue))
                    .child(row("Закрита камера", need(f.enclosure)))
                    .child(row("AMS", tr(if f.ams { "сумісний" } else { "несумісний" })))
                    .child(row("Сушіння", drying))
                    .when(f.dry_box, |d| d.child(row("Зберігання", tr("друкувати з осушувачем"))))
                    .children(f.water.map(|w| row("Вбирає води", format!("{} %", number(w)))))
                    .children(f.shore.clone().map(|s| row("Твердість (Шор)", s))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(z.text_placeholder)
                    .whitespace_normal()
                    .child(tr("Дані Bambu Lab, листопад 2026. Зразок намальовано в Slicenv: справжній відтінок може трохи відрізнятися.")),
            )
            .into_any_element()
    }
}

fn hsla(hex: &str) -> gpui::Hsla {
    let [r, g, b] = hex_rgb(hex).unwrap_or([0.56; 3]);
    gpui::Rgba { r, g, b, a: 1.0 }.into()
}

/// Кружок кольору; перехідні й двоколірні — половинами.
fn dot(color: &GuideColor, size: f32) -> gpui::Div {
    let z = zed();
    let (a, b) = (&color.hex[0], color.hex.get(1).unwrap_or(&color.hex[0]));
    div()
        .flex()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .overflow_hidden()
        .border_1()
        .border_color(z.text.opacity(0.25))
        .bg(gpui::linear_gradient(90., gpui::linear_color_stop(hsla(a), 0.45), gpui::linear_color_stop(hsla(b), 0.55)))
}

impl Render for FilamentGuide {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let z = zed();
        let shown = self.shown(cx);
        self.pump(&shown, cx);
        let groups = GROUPS.iter().enumerate().map(|(i, (name, _))| {
            let on = i == self.group;
            div()
                .id(("guide-group", i))
                .flex_none()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(4.))
                .text_sm()
                .cursor_pointer()
                .text_color(if on { z.text } else { z.text_muted })
                .when(on, |d| d.bg(z.element_selected))
                .hover(|s| s.bg(z.element_hover))
                .child(tr(name))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.group = i;
                    this.scroll.set_offset(gpui::Point::default());
                    cx.notify();
                }))
        });
        let toolbar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .children(groups)
            .child(div().flex_1())
            .child(div().w(px(220.)).flex_none().child(widgets::field(&self.query, Input::new(&self.query), window, cx).h(px(28.))));
        let empty = shown.is_empty();
        let cards: Vec<_> = shown.iter().map(|&i| self.card(i, cx)).collect();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .h(px(self.height))
            .child(toolbar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(14.))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .id("guide-cards")
                                    .track_scroll(&self.scroll)
                                    .size_full()
                                    .overflow_y_scroll()
                                    .child(div().flex().flex_wrap().gap(px(CARD_GAP)).pr(px(12.)).children(cards).when(empty, |d| {
                                        d.child(div().p(px(12.)).text_sm().text_color(z.text_muted).child(tr("Нічого не знайдено")))
                                    })),
                            )
                            .vertical_scrollbar(&self.scroll),
                    )
                    .child(div().relative().flex_none().h_full().child(self.detail(cx)).vertical_scrollbar(&self.detail_scroll)),
            )
    }
}

impl Workspace {
    /// Каталог філаментів Bambu Lab («Каталог філаментів…» у списку філаменту).
    pub(crate) fn open_filament_guide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let guide = filament_guide();
        let machine = self.selection.machine.clone();
        let names: Vec<String> = self
            .presets
            .as_ref()
            .map(|s| s.compatible(slicer::Kind::Filament, &machine).into_iter().map(|p| p.name.clone()).collect())
            .unwrap_or_default();
        let profiles = guide.iter().map(|f| names.iter().find(|n| f.matches(n)).cloned()).collect();
        let current = guide
            .iter()
            .position(|f| f.matches(&self.selection.filament))
            .map(|i| (i, self.filament_slot_hex(0)));
        let panel = cx.new(|cx| FilamentGuide::new(profiles, machine.into(), current, window, cx));
        self.open_modal(
            Rc::new(move |_, window, cx| {
                let viewport = window.viewport_size();
                let width = (f32::from(viewport.width) - 60.).clamp(720., 1130.);
                let height = (f32::from(viewport.height) - 190.).clamp(320., 610.);
                panel.update(cx, |p, _| (p.height, p.card) = (height, card_width(width)));
                let (choice, machine) = {
                    let p = panel.read(cx);
                    (p.choice(), p.machine.clone())
                };
                let z = zed();
                let note = match &choice {
                    Some((profile, _)) => profile.clone(),
                    None if machine.is_empty() => tr("Спершу виберіть принтер"),
                    None => crate::tr_format!("Рушій не має профілю цього філаменту для {machine}"),
                };
                let ready = choice.is_some();
                widgets::modal(
                    "Каталог філаментів",
                    width,
                    div().p(px(12.)).child(panel.clone()),
                    Some(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(6.))
                            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(z.text_muted).child(note))
                            .child(
                                ui::ghost_button("guide-close", None, "Закрити").h(px(28.))
                                    .on_click(cx.listener(|ws, _, _, cx| ws.close_modal(cx))),
                            )
                            .child(ui::accent_button("guide-use", IconName::Check, "Вибрати філамент", ready).when_some(
                                choice,
                                |d, (profile, color)| {
                                    d.on_primary(cx.listener(move |ws, _, window, cx| {
                                        ws.use_guide_filament(&profile, color.as_deref(), window, cx);
                                        ws.close_modal(cx);
                                    }))
                                },
                            ))
                            .into_any_element(),
                    ),
                )
            }),
            window,
            cx,
        );
    }

    /// Профіль `profile` і колір `color` — у слот філаменту.
    fn use_guide_filament(&mut self, profile: &str, color: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.filament != profile {
            let mut selection = self.selection.clone();
            selection.filament = profile.to_owned();
            self.set_selection(selection, cx);
        }
        if let Some(color) = color {
            self.set_filament_colour(0, color, window, cx);
        }
        self.toast(ToastKind::Success, crate::tr_format!("Філамент: {profile}"), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(name: &str) -> usize {
        filament_guide().iter().position(|f| f.name == name).unwrap()
    }

    #[test]
    fn every_material_belongs_to_one_group() {
        for f in filament_guide() {
            let groups = GROUPS[1..].iter().filter(|(_, m)| m.contains(&f.material.as_str())).count();
            assert_eq!(groups, 1, "{}", f.name);
        }
    }

    #[test]
    fn cards_fill_the_row() {
        for (modal, columns) in [(720., 2.), (900., 3.), (1130., 4.)] {
            let card = card_width(modal);
            assert!(card >= CARD_MIN, "{modal}: {card}");
            let free = modal - 372. - (columns * card + (columns - 1.) * CARD_GAP);
            assert!((0. ..columns).contains(&free), "{modal}: {free}");
        }
        // 38 кольорів: на картці лишається місце для «+N».
        assert_eq!(dot_limit(182., 38), 16);
        assert_eq!(dot_limit(182., 18), 18);
    }

    #[test]
    fn specimen_takes_material_from_name_and_color() {
        let table = viewer::MaterialTable::builtin();
        let preset = |name: &str, color: usize| table.presets[photo_preset(&table, &filament_guide()[index(name)], color)].id.clone();
        for (name, id) in [
            ("PLA Basic", "basic"),
            ("PLA Silk+", "silk"),
            ("PETG Matte", "matte"),
            ("PETG Basic", "petg"),
            ("PETG-CF", "cf"),
            ("ABS", "abs"),
            ("TPU 90A", "tpu"),
        ] {
            assert_eq!(preset(name, 0), id, "{name}");
        }
        let pc = &filament_guide()[index("PC")];
        let clear = pc.colors.iter().position(GuideColor::is_clear).unwrap();
        assert_eq!(preset("PC", clear), "translucent");
        // Двоколірний Silk — з другим кольором.
        let silk = index("PLA Silk");
        let dual = filament_guide()[silk].colors.iter().position(|c| c.hex.len() > 1).unwrap();
        assert!(photo_material(&filament_guide()[silk], dual).color2.is_some());
    }
}
