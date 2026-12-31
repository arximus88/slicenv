//! Каталог філаментів Bambu Lab і українських виробників: картки матеріалів зі знімком зразка у вибраному кольорі,
//! властивості, умови друку й дія «взяти для друку» — профіль під поточний принтер і колір.
//!
//! Дані — [`slicer::filament_guide`]. Знімки рендеряться на місці (`viewer::specimen`, той
//! самий «Фото», що показує нарізку) окремим рендерером у фоні, по одному: спершу вибраний,
//! далі обкладинки карток, потім решта кольорів вибраного матеріалу. Кадр в’юпорта на це не
//! чекає; з закриттям вікна рендерер і знімки звільняються. Кожен колір рендериться раз:
//! готовий знімок лежить на диску ([`ShotStore`]), доки не зміниться вигляд «Фото».

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, Context, Entity, FontWeight, ObjectFit, RenderImage, ScrollHandle, SharedString, Subscription, Window, div, img,
    AnimationExt as _, prelude::*, px,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use serde_json::Value;
use settings::PresetType;
use slicer::{BAMBU, Glue, GuideColor, GuideFilament, filament_guide};

use crate::{
    filament_color::hex_rgb,
    i18n::tr,
    theme::zed,
    ui::{self, IconName, PrimaryAction as _, Tooltip},
    widgets::{self, Dropdown, DropdownEvent, ToastKind},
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
    ("Інженерні", &["PC", "PET", "PAHT", "PA6", "PPS", "PPA", "PA"]),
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

/// Скільки новий знімок проступає поверх попереднього.
const FADE: Duration = Duration::from_millis(160);

/// Знімок: матеріал, колір (індекс), сторона.
type ShotKey = (usize, usize, u32);

/// Що готувати далі.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Job {
    /// Знімок, який зараз на екрані.
    Show(ShotKey),
    /// Колір вибраного матеріалу, на який людина, може, натисне: лише на диск, не в пам’ять.
    Ahead(usize, usize),
}

/// Що взяти для друку: матеріал каталогу (індекс), профіль рушія й колір.
#[derive(Clone)]
struct Choice {
    index: usize,
    profile: String,
    color: Option<String>,
}

/// Температури профілю `value`, зведені в межі виробника; `None` — вони вже в межах (або не
/// числа). Значення загального профілю перевірене рушієм, тож без потреби не змінюється.
fn within(value: &Value, [lo, hi]: [u16; 2]) -> Option<Value> {
    let fix = |v: &Value| {
        let old: f64 = v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())?;
        let new = old.clamp(lo.into(), hi.into());
        (new != old).then(|| Value::from(new.to_string()))
    };
    match value {
        Value::Array(items) => {
            let fixed: Vec<_> = items.iter().map(fix).collect();
            fixed
                .iter()
                .any(Option::is_some)
                .then(|| fixed.into_iter().zip(items).map(|(new, old)| new.unwrap_or_else(|| old.clone())).collect())
        }
        v => fix(v),
    }
}

/// Профіль поточного принтера для кожного матеріалу каталогу (за індексом).
type Profiles = Vec<Option<String>>;

pub struct FilamentGuide {
    group: usize,
    /// Виробник: перший пункт — усі.
    brand: Entity<Dropdown>,
    query: Entity<InputState>,
    selected: usize,
    /// Вибраний колір кожного матеріалу.
    colors: Vec<usize>,
    profiles: Profiles,
    machine: SharedString,
    shots: HashMap<ShotKey, Arc<RenderImage>>,
    /// Колір, чий знімок показує картка: поки новий не готовий, лишається попередній.
    displayed: HashMap<usize, usize>,
    /// Матеріал, чий знімок щойно змінився: попередній колір і час зміни.
    fades: HashMap<usize, (usize, Instant)>,
    /// Кольори, які вже готували наперед (диск може бути недоступний — друга спроба зайва).
    ahead: HashSet<(usize, usize)>,
    store: ShotStore,
    renderer: Arc<Mutex<Option<(viewer::Renderer, viewer::specimen::Specimen)>>>,
    /// Знімок зараз рендериться (або читаються збережені).
    busy: bool,
    /// Читаються збережені знімки: плитки кольору в цю мить лише блимнули б.
    warming: bool,
    /// Рендерера немає (GPU недоступний) — картки лишаються з кольоровою плиткою.
    no_gpu: bool,
    height: f32,
    card: f32,
    scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    _subs: [Subscription; 2],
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
    let finish = color_of(f, index).and_then(|c| c.finish.as_deref()).map(|id| if id == "duo" { "silk" } else { id });
    if let Some(preset) = finish.filter(|_| !clear).and_then(|id| table.index_of(id)) {
        return preset;
    }
    clear
        .then(|| table.index_of("translucent"))
        .flatten()
        .unwrap_or_else(|| table.select(&f.material, &format!("Bambu {}", f.name)))
}

/// Виробники в порядку даних: спершу Bambu Lab, далі за абеткою.
fn brands() -> Vec<SharedString> {
    let mut out: Vec<SharedString> = Vec::new();
    for f in filament_guide() {
        if !out.iter().any(|b| b.as_ref() == f.brand) {
            out.push(f.brand.clone().into());
        }
    }
    out[1..].sort();
    out
}

/// Колір обкладинки. Bambu Lab дає свій порядок; в інших він за абеткою і починається з білого,
/// тож береться найнасиченіший.
fn cover_color(f: &GuideFilament) -> usize {
    if f.brand == BAMBU {
        return 0;
    }
    let chroma = |i: usize| {
        let c = hex_rgb(first_hex(f, i)).unwrap_or_default();
        c.into_iter().fold(0., f32::max) - c.into_iter().fold(1., f32::min)
    };
    (0..f.colors.len()).max_by(|&a, &b| chroma(a).total_cmp(&chroma(b))).unwrap_or(0)
}

/// Повна назва: «Bambu PLA Basic», «LBL PLA».
fn full_name(f: &GuideFilament) -> String {
    format!("{} {}", if f.brand == BAMBU { "Bambu" } else { f.brand.as_str() }, f.name)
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

type Studio = Mutex<Option<(viewer::Renderer, viewer::specimen::Specimen)>>;

/// Знімки на диску: `<кеш>/catalog/<відбиток рендера>/<матеріал>.jpg`, 640 px, ~30 КБ кожен
/// (усі 900 кольорів — до 30 МБ). Відбиток — [`viewer::specimen::LOOK`].
#[derive(Clone)]
struct ShotStore {
    root: PathBuf,
}

impl ShotStore {
    fn dir(&self) -> PathBuf {
        self.root.join(format!("{:016x}", viewer::specimen::LOOK))
    }

    fn path(&self, material: &viewer::PhotoMaterial) -> PathBuf {
        self.dir().join(format!("{:016x}.jpg", viewer::specimen::shot_key(material)))
    }

    /// Пошкоджений чи чужий файл — те саме, що відсутній: знімок зробиться знову.
    fn load(&self, material: &viewer::PhotoMaterial) -> Option<image::RgbaImage> {
        let bytes = std::fs::read(self.path(material)).ok()?;
        let shot = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?.into_rgba8();
        (shot.dimensions() == (PHOTO_PX, PHOTO_PX)).then_some(shot)
    }

    fn save(&self, material: &viewer::PhotoMaterial, shot: &image::RgbaImage) -> anyhow::Result<()> {
        let mut jpeg = Vec::new();
        let rgb = image::DynamicImage::ImageRgba8(shot.clone()).into_rgb8();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 93).encode_image(&rgb)?;
        std::fs::create_dir_all(self.dir())?;
        paths::atomic::write(&self.path(material), &jpeg)?;
        Ok(())
    }

    /// Знімки, зроблені з іншим виглядом «Фото» (попередня версія Slicenv), більше не потрібні.
    fn drop_stale(&self) {
        let keep = self.dir();
        for entry in std::fs::read_dir(&self.root).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let ours = name.to_str().is_some_and(|n| n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit()));
            if ours && entry.path() != keep && entry.file_type().is_ok_and(|t| t.is_dir()) {
                std::fs::remove_dir_all(entry.path()).ok();
            }
        }
    }
}

/// Знімок 640 px: з диска, а якщо його там немає — рендер і запис на диск.
fn take_shot(studio: &Studio, store: &ShotStore, material: viewer::PhotoMaterial) -> anyhow::Result<image::RgbaImage> {
    if let Some(shot) = store.load(&material) {
        return Ok(shot);
    }
    let mut slot = studio.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        store.drop_stale();
        let r = viewer::Renderer::new()?;
        let vases = viewer::specimen::Specimen::new(&r);
        *slot = Some((r, vases));
    }
    let (r, vases) = slot.as_mut().expect("рендерер щойно створено");
    let shot = vases.quick_shot(r, material, PHOTO_PX)?;
    if let Err(e) = store.save(&material, &shot) {
        eprintln!("[filament-guide] {e:#}");
    }
    Ok(shot)
}

/// Зображення для GPUI (BGRA) зі стороною `size`.
fn to_image(shot: &image::RgbaImage, size: u32) -> Arc<RenderImage> {
    let mut shot = if size == shot.width() {
        shot.clone()
    } else {
        image::imageops::resize(shot, size, size, image::imageops::FilterType::Triangle)
    };
    for p in shot.pixels_mut() {
        p.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(shot)]))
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
        let mut colors: Vec<usize> = guide.iter().map(cover_color).collect();
        let mut selected = 0;
        if let Some((index, hex)) = current {
            selected = index;
            let same = |c: &GuideColor| hex.as_deref().is_some_and(|h| c.hex.len() == 1 && c.hex[0][..7].eq_ignore_ascii_case(h));
            colors[index] = guide[index].colors.iter().position(same).unwrap_or(colors[index]);
        }
        let items: Vec<SharedString> = std::iter::once(tr("Усі виробники").into()).chain(brands()).collect();
        let at = items.iter().position(|b| b.as_ref() == guide[selected].brand);
        let brand = cx.new(|cx| Dropdown::new(items, at, cx).menu_min_width(200.));
        let picked = cx.subscribe(&brand, |this: &mut Self, _, _: &DropdownEvent, cx| {
            this.scroll.set_offset(gpui::Point::default());
            if !this.has_group(this.group, cx) {
                this.group = 0;
            }
            let shown = this.shown(cx);
            (this.busy, this.warming) = (true, true);
            this.warm(&shown, cx);
            if let Some(&first) = shown.first().filter(|_| !shown.contains(&this.selected)) {
                this.select(first, None, cx);
            }
            cx.notify();
        });
        let guide = Self {
            group: 0,
            brand,
            query,
            selected,
            colors,
            profiles,
            machine,
            shots: HashMap::new(),
            displayed: HashMap::new(),
            fades: HashMap::new(),
            ahead: HashSet::new(),
            store: ShotStore { root: paths::cache_dir().join("catalog") },
            renderer: Arc::default(),
            busy: true,
            warming: true,
            no_gpu: false,
            height: 560.,
            card: CARD_MIN,
            scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            _subs: [sub, picked],
        };
        let shown = guide.shown(cx);
        guide.warm(&shown, cx);
        guide
    }

    /// Збережені знімки карток `shown` — разом, на всіх ядрах: по одному за кадр картки
    /// з’являлися б чергою.
    fn warm(&self, shown: &[usize], cx: &mut Context<Self>) {
        let loads: Vec<_> = shown
            .iter()
            .map(|&index| (index, self.colors[index]))
            .filter(|&(index, color)| !self.shots.contains_key(&(index, color, COVER_PX)))
            .map(|(index, color)| {
                let (store, selected) = (self.store.clone(), index == self.selected);
                cx.background_executor().spawn(async move {
                    let shot = store.load(&photo_material(&filament_guide()[index], color))?;
                    let big = selected.then(|| ((index, color, PHOTO_PX), to_image(&shot, PHOTO_PX)));
                    Some(std::iter::once(((index, color, COVER_PX), to_image(&shot, COVER_PX))).chain(big).collect::<Vec<_>>())
                })
            })
            .collect();
        cx.spawn(async move |this, cx| {
            let mut shots = Vec::new();
            for load in loads {
                shots.extend(load.await.into_iter().flatten());
            }
            this.update(cx, |this, cx| {
                (this.busy, this.warming) = (false, false);
                this.shots.extend(shots);
                for index in 0..this.colors.len() {
                    this.settle(index);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Вибраний виробник; `None` — усі.
    fn brand(&self, cx: &Context<Self>) -> Option<SharedString> {
        let index = self.brand.read(cx).selected_index().filter(|i| *i > 0)?;
        brands().get(index - 1).cloned()
    }

    /// Чи має вибраний виробник матеріали групи.
    fn has_group(&self, group: usize, cx: &Context<Self>) -> bool {
        let (brand, materials) = (self.brand(cx), GROUPS[group].1);
        materials.is_empty()
            || filament_guide()
                .iter()
                .any(|f| brand.as_ref().is_none_or(|b| b.as_ref() == f.brand) && materials.contains(&f.material.as_str()))
    }

    fn shown(&self, cx: &Context<Self>) -> Vec<usize> {
        let query = self.query.read(cx).value().trim().to_lowercase();
        let materials = GROUPS[self.group].1;
        let brand = self.brand(cx);
        filament_guide()
            .iter()
            .enumerate()
            .filter(|(_, f)| materials.is_empty() || materials.contains(&f.material.as_str()))
            .filter(|(_, f)| brand.as_ref().is_none_or(|b| b.as_ref() == f.brand))
            .filter(|(_, f)| {
                query.is_empty()
                    || full_name(f).to_lowercase().contains(&query)
                    || f.colors.iter().any(|c| c.name.to_lowercase().contains(&query))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Наступна робота: великий вибраний, обкладинки показаних карток, потім наперед — решта
    /// кольорів вибраного матеріалу.
    fn next_job(&self, shown: &[usize]) -> Option<Job> {
        std::iter::once((self.selected, self.colors[self.selected], PHOTO_PX))
            .chain(shown.iter().map(|&i| (i, self.colors[i], COVER_PX)))
            .find(|k| !self.shots.contains_key(k))
            .map(Job::Show)
            .or_else(|| {
                (0..filament_guide()[self.selected].colors.len())
                    .find(|&c| !self.ahead.contains(&(self.selected, c)) && !self.shots.contains_key(&(self.selected, c, COVER_PX)))
                    .map(|c| Job::Ahead(self.selected, c))
            })
    }

    fn pump(&mut self, shown: &[usize], cx: &mut Context<Self>) {
        if self.busy || self.no_gpu {
            return;
        }
        let Some(job) = self.next_job(shown) else { return };
        self.busy = true;
        let (index, color, sizes): (usize, usize, &[u32]) = match job {
            Job::Show((i, c, PHOTO_PX)) => (i, c, &[COVER_PX, PHOTO_PX]),
            Job::Show((i, c, _)) => (i, c, &[COVER_PX]),
            Job::Ahead(i, c) => (i, c, &[]),
        };
        let material = photo_material(&filament_guide()[index], color);
        let (renderer, store) = (self.renderer.clone(), self.store.clone());
        cx.spawn(async move |this, cx| {
            let made = cx
                .background_executor()
                .spawn(async move {
                    if sizes.is_empty() && store.path(&material).is_file() {
                        return Ok(Vec::new());
                    }
                    let shot = take_shot(&renderer, &store, material)?;
                    anyhow::Ok(sizes.iter().map(|&s| (s, to_image(&shot, s))).collect::<Vec<_>>())
                })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match made {
                    Ok(images) => {
                        this.ahead.insert((index, color));
                        this.shots.extend(images.into_iter().map(|(s, image)| ((index, color, s), image)));
                        this.settle(index);
                    }
                    Err(e) => {
                        eprintln!("[filament-guide] {e:#}");
                        this.no_gpu = true;
                        // Ваза іншого кольору вже нічого не чекає — вибраний колір покаже плитка.
                        this.displayed.clear();
                        for i in 0..this.colors.len() {
                            this.settle(i);
                        }
                    }
                }
                // Кадр сам попросить наступний знімок.
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Показує знімок вибраного кольору, якщо він готовий; інакше лишається попередній.
    fn settle(&mut self, index: usize) {
        let color = self.colors[index];
        if !self.shots.contains_key(&(index, color, COVER_PX)) {
            if self.no_gpu {
                self.displayed.remove(&index);
            }
            return;
        }
        if let Some(from) = self.displayed.insert(index, color).filter(|&from| from != color) {
            self.fades.insert(index, (from, Instant::now()));
        }
    }

    fn select(&mut self, index: usize, color: Option<usize>, cx: &mut Context<Self>) {
        if self.selected != index {
            self.detail_scroll.set_offset(gpui::Point::default());
        }
        self.selected = index;
        if let Some(color) = color {
            self.colors[index] = color;
            self.settle(index);
        }
        cx.notify();
    }

    /// Температура сопла виробника, коли профіль — загальний.
    fn maker_temp(&self) -> Option<String> {
        let f = &filament_guide()[self.selected];
        f.generic.as_ref()?;
        f.nozzle_temp.map(|t| range(t, "°C"))
    }

    /// Профіль і колір, якими друкуватиме головна кнопка.
    fn choice(&self) -> Option<Choice> {
        let profile = self.profiles[self.selected].clone()?;
        let color = color_of(&filament_guide()[self.selected], self.colors[self.selected]).map(|c| c.hex[0][..7].to_owned());
        Some(Choice { index: self.selected, profile, color })
    }

    /// Знімок; поки нового кольору немає — попередній, а як не було жодного — плитка кольору
    /// на тому самому папері.
    fn picture(&self, index: usize, size: u32, side: f32, round: fn(gpui::Img) -> gpui::Img) -> gpui::Div {
        let layer = |color: usize| {
            let shot = self.shots.get(&(index, color, size)).or_else(|| self.shots.get(&(index, color, COVER_PX)))?;
            Some(img(shot.clone()).absolute().top_0().left_0().size(px(side)).object_fit(ObjectFit::Cover).map(round))
        };
        let displayed = self.displayed.get(&index).copied();
        let fade = self.fades.get(&index).filter(|(_, at)| at.elapsed() < FADE).copied();
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(side))
            .bg(gpui::rgb(PAPER))
            .map(|d| match (displayed.and_then(layer), fade) {
                (Some(shot), Some((from, at))) => {
                    // Частка від справжнього початку: картка, що з’явилась посеред зміни, не
                    // починає її спочатку.
                    let start = at.elapsed().as_secs_f32() / FADE.as_secs_f32();
                    let id = SharedString::from(format!("guide-fade-{index}-{size}-{from}-{}", displayed.unwrap_or(0)));
                    d.children(layer(from))
                        .child(shot.with_animation(id, gpui::Animation::new(FADE), move |shot, t| shot.opacity(t.max(start).min(1.))))
                }
                (Some(shot), None) => d.child(shot),
                (None, _) if self.warming => d,
                (None, _) => {
                    let color = first_hex(&filament_guide()[index], self.colors[index]);
                    d.child(div().size(px(side * 0.3)).rounded_full().bg(hsla(color)))
                }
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
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(div().truncate().text_sm().font_weight(FontWeight::MEDIUM).text_color(z.text).child(f.name.clone()))
                            // Серед усіх виробників «PLA» є у десятьох.
                            .when(self.brand(cx).is_none(), |d| {
                                d.child(div().truncate().text_xs().text_color(z.text_muted).child(f.brand.clone()))
                            }),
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
            .map(|(name, lo, hi)| {
                let temp = range([*lo, *hi], "°C");
                if name.is_empty() { temp } else { format!("{name}: {temp}") }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let fan = f.fan.map(|fan| match fan {
            [0, 0] => tr("вимкнено"),
            [100, 100] => tr("увімкнено"),
            [lo, hi] => format!("{lo}–{}", crate::i18n::percent(hi)),
        });
        let drying = f.drying.map(|[lo, hi, from, to]| {
            format!(
                "{} · {}{}",
                range([lo, hi], "°C"),
                range([from, to], &tr("год")),
                if f.dry_first { tr(", обов’язково перед друком") } else { String::new() }
            )
        });
        let nozzle = f.min_nozzle.map(|min| {
            format!(
                "{} {} {}{}",
                tr("від"),
                crate::i18n::decimal(&min.to_string()),
                tr("мм"),
                if f.hardened_nozzle { tr(", загартована сталь") } else { String::new() }
            )
        });
        let glue = f.glue.map(|glue| {
            tr(match glue {
                Glue::None => "не потрібен",
                Glue::Recommended => "радять",
                Glue::Required => "потрібен",
                Glue::Avoid => "не радять",
            })
        });
        let specs = f.nozzle_temp.is_some() || !f.plates.is_empty() || f.max_speed.is_some();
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
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(z.text).child(full_name(f)))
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
                    .when(!specs, |d| {
                        d.child(
                            div()
                                .text_sm()
                                .text_color(z.text_muted)
                                .whitespace_normal()
                                .child(tr("Виробник не публікує режимів друку для цього матеріалу.")),
                        )
                    })
                    .children(f.nozzle_temp.map(|t| row("Температура", range(t, "°C"))))
                    .children(nozzle.map(|v| row("Сопло", v)))
                    .when(!plates.is_empty(), |d| d.child(row("Стіл", plates)))
                    .children(f.max_speed.map(|v| row("Швидкість", format!("{} {v} {}", tr("до"), tr("мм/с")))))
                    .children(fan.map(|v| row("Обдув", v)))
                    .children(glue.map(|v| row("Клей", v)))
                    .children(f.enclosure.map(|v| row("Закрита камера", need(v))))
                    .children(f.ams.map(|v| row("AMS", tr(if v { "сумісний" } else { "несумісний" }))))
                    .children(drying.map(|v| row("Сушіння", v)))
                    .when(f.dry_box, |d| d.child(row("Зберігання", tr("друкувати з осушувачем"))))
                    .children(f.water.map(|w| row("Вбирає води", crate::i18n::percent(w))))
                    .children(f.shore.clone().map(|s| row("Твердість (Шор)", s))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(z.text_placeholder)
                    .whitespace_normal()
                    .child(tr(if !specs {
                        "Колір визначено за фото з магазину, тому справжній відтінок може відрізнятися."
                    } else if f.brand == BAMBU {
                        "Дані Bambu Lab, листопад 2026. Зразок намальовано в Slicenv: справжній відтінок може трохи відрізнятися."
                    } else {
                        "Режими — зі сторінки виробника, грудень 2026. Колір визначено за фото з магазину, тому справжній відтінок може відрізнятися."
                    })),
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
        let groups = GROUPS.iter().enumerate().filter(|(i, _)| self.has_group(*i, cx)).collect::<Vec<_>>().into_iter().map(|(i, (name, _))| {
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
            .child(div().w(px(170.)).flex_none().mr(px(6.)).child(self.brand.clone()))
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
        // Загальний профіль спільний для всіх виробників: чий він — відомо лише з вибору в каталозі.
        let current = self
            .guide_pick
            .filter(|&i| guide[i].matches(&self.selection.filament))
            .or_else(|| guide.iter().position(|f| f.generic.is_none() && f.matches(&self.selection.filament)))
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
                    Some(Choice { profile, .. }) => match panel.read(cx).maker_temp() {
                        Some(temp) => crate::tr_format!("Профіль {profile}, температура виробника: {temp}"),
                        None => profile.clone(),
                    },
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
                                |d, choice| {
                                    d.on_primary(cx.listener(move |ws, _, window, cx| {
                                        ws.use_guide_filament(&choice, window, cx);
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

    /// Профіль і колір — у слот філаменту; температура сопла загального профілю — в межах виробника.
    fn use_guide_filament(&mut self, choice: &Choice, window: &mut Window, cx: &mut Context<Self>) {
        let f = &filament_guide()[choice.index];
        self.guide_pick = Some(choice.index);
        if self.selection.filament != choice.profile {
            let mut selection = self.selection.clone();
            selection.filament = choice.profile.clone();
            self.set_selection(selection, cx);
        }
        if let Some(color) = &choice.color {
            self.set_filament_colour(0, color, window, cx);
        }
        if f.generic.is_some() {
            for key in ["nozzle_temperature", "nozzle_temperature_initial_layer"] {
                // Від значення профілю, а не від того, що лишив попередній виробник.
                self.reset_value(PresetType::Filament, key, window, cx);
                let value = self.filament_editor.as_ref().and_then(|e| e.preset.value(key));
                if let Some(value) = value.zip(f.nozzle_temp).and_then(|(v, range)| within(v, range)) {
                    self.commit_json(PresetType::Filament, key, value, window, cx);
                }
            }
        }
        let name = if f.generic.is_some() { full_name(f) } else { choice.profile.clone() };
        self.toast(ToastKind::Success, crate::tr_format!("Філамент: {name}"), cx);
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
    fn generic_temperature_stays_within_the_maker_range() {
        let v = |json: &str| serde_json::from_str::<Value>(json).unwrap();
        // LBL PLA 190–230: 220 профілю підходить.
        assert_eq!(within(&v(r#"["220"]"#), [190, 230]), None);
        // Polydream ABS 225–240 проти 270; Армія Друк PETG 250–270 проти 245.
        assert_eq!(within(&v(r#"["270"]"#), [225, 240]), Some(v(r#"["240"]"#)));
        assert_eq!(within(&v(r#"["245", "nil"]"#), [250, 270]), Some(v(r#"["250", "nil"]"#)));
        assert_eq!(within(&v(r#""200""#), [205, 220]), Some(v(r#""205""#)));
    }

    #[test]
    fn covers_of_other_makers_are_not_the_first_white() {
        let lbl = filament_guide().iter().find(|f| f.brand == "LBL" && f.name == "PLA").unwrap();
        assert_eq!(lbl.colors[cover_color(lbl)].name, "Жовтий");
        assert_eq!(cover_color(&filament_guide()[index("PLA Basic")]), 0);
        assert_eq!((brands()[0].as_ref(), brands().len()), (BAMBU, 11));
    }

    /// Поверхня з даних: кожна позначка — справжній пресет «Фото».
    #[test]
    fn finish_picks_the_photo_preset() {
        let table = viewer::MaterialTable::builtin();
        let mut seen = HashSet::new();
        for f in filament_guide() {
            for (i, c) in f.colors.iter().enumerate() {
                let id = table.presets[photo_preset(&table, f, i)].id.clone();
                match c.finish.as_deref() {
                    _ if c.is_clear() => assert_eq!(id, "translucent", "{} {}", full_name(f), c.name),
                    Some("duo") => assert!(photo_material(f, i).color2.is_some(), "{} {}", full_name(f), c.name),
                    Some(finish) if table.index_of(finish).is_some() => assert_eq!(id, finish),
                    Some(finish) => {
                        seen.insert(finish);
                    }
                    None => {}
                }
            }
        }
        // Окремого вигляду ще не мають — малюються як звичайний пластик.
        let mut plain: Vec<_> = seen.into_iter().collect();
        plain.sort_unstable();
        assert_eq!(plain, ["chameleon", "gradient", "neon", "photochromic", "thermochromic"]);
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
    fn shots_survive_on_disk_until_the_look_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = ShotStore { root: dir.path().join("catalog") };
        let cf = index("PLA-CF");
        let (first, second) = (photo_material(&filament_guide()[cf], 0), photo_material(&filament_guide()[cf], 1));
        assert!(store.load(&first).is_none());
        let shot = image::RgbaImage::from_pixel(PHOTO_PX, PHOTO_PX, image::Rgba([105, 57, 142, 255]));
        store.save(&first, &shot).unwrap();
        let back = store.load(&first).unwrap();
        assert!(back.get_pixel(9, 9).0.iter().zip([105u8, 57, 142, 255]).all(|(a, b)| a.abs_diff(b) <= 3));
        assert!(store.load(&second).is_none(), "інший колір — інший знімок");
        // Недописаний файл не показується, а робиться знову.
        std::fs::write(store.path(&second), b"\xff\xd8").unwrap();
        assert!(store.load(&second).is_none());
        // Прибираються лише теки з іншим відбитком.
        let (old, foreign) = (store.root.join("0123456789abcdef"), store.root.join("notes"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&foreign).unwrap();
        store.drop_stale();
        assert!(!old.exists() && foreign.exists() && store.load(&first).is_some());
    }

    /// Два кольори з однаковим ім’ям файлу показували б чужу вазу.
    #[test]
    fn every_look_has_its_own_file() {
        let mut seen: HashMap<u64, viewer::PhotoMaterial> = HashMap::new();
        for f in filament_guide() {
            for c in 0..f.colors.len() {
                let m = photo_material(f, c);
                let other = seen.insert(viewer::specimen::shot_key(&m), m);
                assert!(other.is_none_or(|o| o == m), "{} {c}", f.name);
            }
        }
        assert!(seen.len() > 700, "{}", seen.len());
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
