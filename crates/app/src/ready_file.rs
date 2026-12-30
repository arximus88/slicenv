//! Готовий `.gcode.3mf`: файл, нарізаний раніше чи в іншій програмі. Його шари показує «Перегляд»,
//! а на друк він іде звичайним діалогом — байт у байт, без нової нарізки.
//!
//! Працюємо з власною копією в тимчасовій теці: перевіряється, показується й надсилається той
//! самий вміст, навіть якщо оригінал тим часом перезапишуть. Імена файлів у теці дає Slicenv, а
//! не архів. Чи можна друкувати, вирішує `device::preflight::clear`.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{Context, Image, ImageFormat, ObjectFit, SharedString, div, img, prelude::*, px};
use slicer::sliced::{self, Package, Plate, Unreadable};

use crate::{
    device::preflight::{self, Check, Cleared, Stop, Target},
    i18n::tr,
    jobs::JobKind,
    plate_strip::Tile,
    ui::{self, IconName},
    workspace::{Page, SliceState, Workspace},
};

/// Сторона мініатюри; більших зображень у колонці пластин немає.
const THUMB: u32 = 128;
/// Більшої картинки не розгортаємо: PNG на кілька кілобайтів може зайняти гігабайти.
const MAX_SIDE: u32 = 4096;

pub(crate) struct ReadyFile {
    /// Файл, який відкрила людина.
    source: PathBuf,
    /// Назва без розширень.
    pub title: String,
    dir: Arc<tempfile::TempDir>,
    info: Package,
    thumbs: Vec<Option<Arc<Image>>>,
}

/// Що йде в діалог друку: нарізана пластина проєкту або пластина готового файлу.
pub(crate) struct PrintSubject {
    pub gcode_3mf: PathBuf,
    pub plate: u32,
    /// У проєкті чи файлі кілька пластин.
    pub several: bool,
    pub title: String,
    /// `None` — у файлі не вказано.
    pub time: Option<std::time::Duration>,
    pub grams: Option<f64>,
    /// Відомості готового файлу; `None` — нарізка відкритого проєкту.
    pub file: Option<FilePlate>,
}

impl PrintSubject {
    /// Чи можна надіслати це до `to`. `model` — для якої моделі нарізано, якщо це відомо не з файлу.
    pub fn clear(&self, model: Option<&str>, to: Target) -> Result<Cleared, Stop> {
        let file = self.file.as_ref();
        preflight::clear(&Check {
            file: file.is_some(),
            model: model.or_else(|| file?.plate.model.as_deref()),
            nozzle: file.and_then(|f| f.plate.nozzle),
            filaments: file.map_or(0, |f| f.filaments),
            to,
        })
    }
}

pub(crate) struct FilePlate {
    pub plate: Plate,
    /// Скільки філаментів витрачає пластина — за описом файлу й за самим G-code.
    pub filaments: usize,
    /// Тримає копію файлу, доки його надсилають.
    pub dir: Arc<tempfile::TempDir>,
}

/// «ваза.gcode.3mf» — нарізаний файл за назвою.
pub(crate) fn is_sliced_name(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    name.ends_with(".gcode.3mf")
}

fn title(path: &Path) -> String {
    let name = project::clean_name(&path.file_name().unwrap_or_default().to_string_lossy());
    let lower = name.to_ascii_lowercase();
    let cut = [".gcode.3mf", ".3mf"].iter().find(|e| lower.ends_with(**e)).map_or(0, |e| e.len());
    let stem = name[..name.len() - cut].trim();
    if stem.is_empty() { "model".into() } else { stem.to_owned() }
}

/// Мініатюра з файлу, зменшена до розміру колонки.
fn thumbnail(package: &Path, plate: u32) -> Option<Arc<Image>> {
    let png = sliced::thumbnail(package, plate)?;
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    let small = reader.decode().ok()?.thumbnail(THUMB, THUMB).to_rgba8();
    let mut out = std::io::Cursor::new(Vec::new());
    small.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, out.into_inner())))
}

impl ReadyFile {
    /// Копіює файл і читає, що в ньому є. Повільне: лише у фоні.
    pub fn open(path: &Path) -> Result<Self, Unreadable> {
        let io = |e: std::io::Error| Unreadable::Broken(e.into());
        if std::fs::metadata(path).map_err(io)?.len() > sliced::MAX_FILE {
            return Err(Unreadable::TooLarge);
        }
        let dir = tempfile::Builder::new().prefix("slicenv-print-").tempdir().map_err(io)?;
        let package = dir.path().join("file.gcode.3mf");
        std::fs::copy(path, &package).map_err(io)?;
        let info = sliced::read(&package)?;
        // Колонка пластин є лише тоді, коли їх кілька.
        let thumbs = match info.plates.len() {
            1 => vec![None],
            _ => info.plates.iter().map(|p| thumbnail(&package, p.number)).collect(),
        };
        Ok(Self { source: path.to_owned(), title: title(path), dir: Arc::new(dir), info, thumbs })
    }

    fn package(&self) -> PathBuf {
        self.dir.path().join("file.gcode.3mf")
    }

    /// Куди розпаковується G-code пластини.
    pub fn gcode(&self, plate: u32) -> PathBuf {
        self.dir.path().join(format!("plate_{plate}.gcode"))
    }

    pub fn first_plate(&self) -> u32 {
        self.info.plates.first().map_or(1, |p| p.number)
    }

    /// Пластина, чий це G-code; `None` — він не з цього файлу.
    pub fn plate_of(&self, gcode: &Path) -> Option<&Plate> {
        self.info.plates.iter().find(|p| self.gcode(p.number) == gcode)
    }

    /// Звідки розпакувати цей G-code: копія файлу й номер пластини.
    pub fn unpacking(&self, gcode: &Path) -> Option<(PathBuf, u32)> {
        self.plate_of(gcode).map(|plate| (self.package(), plate.number))
    }
}

impl ReadyFile {
    /// Завдання для діалогу друку: пластина `number`, яка витрачає `filaments` філаментів.
    pub fn subject(&self, number: u32, filaments: usize) -> Option<PrintSubject> {
        let plate = self.info.plate(number)?;
        Some(PrintSubject {
            gcode_3mf: self.package(),
            plate: number,
            several: self.info.plates.len() > 1,
            title: self.title.clone(),
            time: plate.print_secs.map(std::time::Duration::from_secs),
            grams: plate.grams,
            file: Some(FilePlate { plate: plate.clone(), filaments, dir: self.dir.clone() }),
        })
    }
}

/// Чому готовий файл не відкрито — реченням для людини.
pub(crate) fn unreadable_text(path: &Path, error: &Unreadable) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    match error {
        Unreadable::Broken(err) => crate::library::open_error(path, err),
        Unreadable::TooLarge => crate::tr_format!("Файл «{name}» завеликий: принтер приймає файли до 1 ГБ."),
        Unreadable::NoGcode { .. } => {
            crate::tr_format!("У файлі «{name}» немає ні G-code, ні моделей, тому друкувати нічого. Наріжте модель і збережіть нарізану пластину ще раз.")
        }
    }
}

/// «A1, сопло 0,4 мм» — для якого принтера нарізано.
pub(crate) fn printer_text(plate: &Plate) -> String {
    let model = plate.model.as_deref().map(|code| (code, ::lan::model_name(code))).filter(|(code, name)| code != name);
    match (model, plate.nozzle) {
        (Some((_, model)), Some(d)) => {
            crate::tr_format!("{model}, сопло {d} мм", model = model, d = crate::i18n::decimal(&d.to_string()))
        }
        (Some((_, model)), None) => model.to_owned(),
        (None, _) => tr("Модель принтера невідома"),
    }
}

pub(crate) fn filament_text(plate: &Plate, count: usize) -> String {
    let mut kinds: Vec<&str> = Vec::new();
    for kind in plate.filaments.iter().map(|f| f.kind.as_str()).filter(|k| !k.is_empty()) {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    match (kinds.is_empty(), count) {
        (true, _) => tr("Матеріал невідомий"),
        (false, 0 | 1) => kinds.join(", "),
        (false, n) => crate::tr_format!("{kinds} · філаментів: {n}", kinds = kinds.join(", "), n = n),
    }
}

pub(crate) fn bed_text(plate: &Plate) -> String {
    plate.bed_type.map_or_else(|| tr("Тип столу невідомий"), |code| crate::device::bed_type_label(code).to_owned())
}

fn used_filaments(plate: &Plate, toolpath: Option<&gcode::Toolpath>) -> usize {
    let tools: std::collections::BTreeSet<u8> = toolpath.into_iter().flat_map(|t| &t.filament).map(|f| f.tool).collect();
    plate.filaments.len().max(tools.len())
}

impl Workspace {
    /// Готовий файл, чиї шари зараз на екрані, і його показана пластина.
    pub(crate) fn shown_file(&self) -> Option<(&ReadyFile, &Plate)> {
        if self.page != Page::Preview {
            return None;
        }
        let preview = self.preview.as_ref().filter(|p| p.foreign)?;
        let file = self.ready_file.as_ref()?;
        Some((file, file.plate_of(preview.source_path()?)?))
    }

    /// Скільки філаментів справді витрачає показана пластина файлу: опис у файлі може й бракувати.
    fn file_filaments(&self, plate: &Plate) -> usize {
        used_filaments(plate, self.preview.as_ref().map(|p| &*p.toolpath))
    }

    /// Те, що надрукує «Друкувати»: показана пластина готового файлу або нарізка проєкту.
    pub(crate) fn print_subject(&self) -> Option<PrintSubject> {
        if let Some((file, plate)) = self.shown_file() {
            return file.subject(plate.number, self.file_filaments(plate));
        }
        let SliceState::Done(out) = &self.slice_state else { return None };
        Some(PrintSubject {
            gcode_3mf: out.gcode_3mf.clone(),
            plate: self.plate_to_slice()?,
            several: self.plates.len() > 1,
            title: self.print_job_name(),
            time: Some(out.print_time),
            grams: Some(out.filament_grams),
            file: None,
        })
    }

    /// Показує файл: шари першої нарізаної пластини.
    pub(crate) fn show_ready_file(&mut self, file: ReadyFile, cx: &mut Context<Self>) {
        self.cancel_slice();
        let gcode = file.gcode(file.first_plate());
        self.ready_file = Some(file);
        self.load_foreign_preview(gcode, cx);
    }

    fn select_file_plate(&mut self, plate: u32, cx: &mut Context<Self>) {
        let Some((file, shown)) = self.shown_file() else { return };
        if shown.number == plate {
            // Повернулися до показаної, доки інша ще читалася.
            if self.reading_foreign_preview() {
                self.jobs.cancel(JobKind::GcodePreview);
                cx.notify();
            }
            return;
        }
        let gcode = file.gcode(plate);
        self.load_foreign_preview(gcode, cx);
        cx.notify();
    }

    /// Час, вага, принтер і матеріал пластини готового файлу — рядок смуги під сценою.
    pub(crate) fn file_facts(&self) -> Option<String> {
        let (_, plate) = self.shown_file()?;
        let mut parts = Vec::new();
        if let Some(secs) = plate.print_secs {
            parts.push(crate::preview::short_time(secs as f32));
        }
        if let Some(grams) = plate.grams {
            parts.push(crate::tr_format!("{grams:.1} г", grams = grams));
        }
        parts.push(filament_text(plate, self.file_filaments(plate)));
        Some(parts.join(" · "))
    }

    /// Плитки колонки пластин для готового файлу; `None` — на екрані не файл або пластина одна.
    pub(crate) fn file_tiles(&self, cx: &mut Context<Self>) -> Option<Vec<Tile>> {
        let (file, shown) = self.shown_file()?;
        if file.info.plates.len() < 2 {
            return None;
        }
        let reading = self.jobs.subject(JobKind::GcodePreview).and_then(|path| file.plate_of(path)).map(|p| p.number);
        let tiles = file.info.plates.iter().zip(&file.thumbs).map(|(plate, thumb)| {
            let number = plate.number;
            let mut state = Vec::new();
            state.extend(plate.print_secs.map(|s| crate::preview::short_time(s as f32)));
            state.extend(plate.grams.map(|grams| crate::tr_format!("{grams:.1} г", grams = grams)));
            Tile {
                number,
                selected: number == shown.number,
                thumb: thumb.clone(),
                tip: format!("{}\n{}", crate::tr_format!("Пластина {}", number), state.join(" · ")).trim_end().to_owned().into(),
                badge: (reading == Some(number)).then(|| {
                    div()
                        .absolute()
                        .bottom(px(2.))
                        .right(px(2.))
                        .child(ui::spinner(SharedString::from(format!("file-plate-{number}"))))
                        .into_any_element()
                }),
                progress: None,
                pick: std::rc::Rc::new(cx.listener(move |ws, _, _, cx| ws.select_file_plate(number, cx))),
            }
        });
        Some(tiles.collect())
    }

    pub(crate) fn file_plate_count(&self) -> Option<usize> {
        self.shown_file().map(|(file, _)| file.info.plates.len())
    }

    /// Розділ лівого доку: для чого нарізано файл. Усе — з нього самого, а не з профілів праворуч.
    pub(crate) fn file_section(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let Some((file, plate)) = self.shown_file() else { return Vec::new() };
        let mut rows = vec![ui::group_title("Готовий файл").into_any_element()];
        let filaments = filament_text(plate, self.file_filaments(plate));
        for (label, value) in [
            ("Принтер", printer_text(plate)),
            ("Матеріал", filaments),
            ("Стіл", bed_text(plate)),
        ] {
            rows.push(crate::preview::stat_row(label, value).into_any_element());
        }
        if file.info.has_models {
            let source = file.source.clone();
            rows.push(
                ui::ghost_button("ready-file-models", Some(IconName::Box), "Відкрити моделі файлу")
                    .mx(px(4.))
                    .my(px(4.))
                    .on_click(cx.listener(move |ws, _, window, cx| ws.open_models(source.clone(), window, cx)))
                    .into_any_element(),
            );
        }
        rows.push(ui::divider().mt(px(6.)).into_any_element());
        rows
    }
}

/// Мініатюра плитки або значок замість неї.
pub(crate) fn tile_image(thumb: Option<Arc<Image>>) -> gpui::AnyElement {
    match thumb {
        Some(image) => img(image).size_full().object_fit(ObjectFit::Contain).into_any_element(),
        None => ui::icon(IconName::Box).text_color(crate::theme::zed().text_muted.opacity(0.5)).into_any_element(),
    }
}

#[cfg(test)]
pub(crate) use tests::two_plates;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn pack(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, bytes) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    /// Файл для A1 з пластинами 1 і 2: у другої два шари.
    pub(crate) fn two_plates(path: &Path) {
        let plate = |n: u32| {
            format!(
                r#"<plate><metadata key="index" value="{n}"/><metadata key="printer_model_id" value="N2S"/><metadata key="nozzle_diameters" value="0.4"/><metadata key="prediction" value="{n}00"/><metadata key="weight" value="{n}.5"/><filament id="1" type="PLA"/></plate>"#
            )
        };
        pack(path, &[
            ("Metadata/plate_1.gcode", b"; total layer number: 7\nG1 X1\n"),
            ("Metadata/plate_2.gcode", b"; total layer number: 2\nG1 X2\n"),
            ("Metadata/plate_2.json", br#"{"bed_type":"textured_plate"}"#),
            ("Metadata/slice_info.config", format!("<config>{}{}</config>", plate(1), plate(2)).as_bytes()),
            ("Metadata/project_settings.config", br#"{"filament_settings_id":["a","b"]}"#),
        ]);
    }

    #[test]
    fn plates_belong_to_the_private_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Ваза  .gcode.3mf");
        two_plates(&path);
        let file = ReadyFile::open(&path).unwrap();
        assert_eq!((file.title.as_str(), file.first_plate()), ("Ваза", 1));
        let gcode = file.gcode(2);
        assert_eq!(file.plate_of(&gcode).map(|p| p.number), Some(2));
        let (package, plate) = file.unpacking(&gcode).unwrap();
        assert_eq!(plate, 2);
        sliced::unpack(&package, plate, &gcode, || false).unwrap();
        assert!(std::fs::read_to_string(&gcode).unwrap().contains("X2"));
        assert!(file.plate_of(Path::new("/tmp/plate_2.gcode")).is_none());
        assert!(file.subject(3, 1).is_none());
        // Поруч з оригіналом нічого не з’явилося; копія живе, доки її хтось надсилає.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let subject = file.subject(1, 1).unwrap();
        drop(file);
        assert!(subject.gcode_3mf.is_file());
        drop(subject);
        assert!(!package.exists());
    }

    /// Файл описує одну котушку, а його G-code бере дві: без зіставлення з AMS друкувати не можна.
    #[test]
    fn a_second_tool_in_the_gcode_stops_the_print() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        two_plates(&path);
        let file = ReadyFile::open(&path).unwrap();
        let plate = file.info.plate(1).unwrap();
        assert_eq!(plate.filaments.len(), 1);
        for (text, used) in [("M83\nT0\nG1 X1 E1 F600\n", 1), ("M83\nT0\nG1 X1 E1 F600\nT1\nG1 X9 E1\n", 2)] {
            let toolpath = gcode::parse(text).unwrap();
            assert_eq!(used_filaments(plate, Some(&toolpath)), used, "{text}");
            let printer = Target::Printer { model: "N2S", nozzle: Some(0.4) };
            let stop = file.subject(1, used_filaments(plate, Some(&toolpath))).unwrap().clear(None, printer).err();
            assert_eq!(stop, (used > 1).then_some(Stop::Filaments(used)));
        }
        assert_eq!(used_filaments(plate, None), 1);
    }

    #[test]
    fn names_and_texts_are_for_people() {
        for (name, expected) in [("a.gcode.3mf", "a"), ("A.GCODE.3MF", "A"), ("b.3mf", "b"), (".gcode.3mf", "model"), ("x\ny.gcode.3mf", "x y")] {
            assert_eq!(title(Path::new(name)), expected);
        }
        assert!(is_sliced_name(Path::new("/m/a.Gcode.3mf")) && !is_sliced_name(Path::new("/m/a.3mf")));
        let mut plate = Plate { model: Some("N2S".into()), nozzle: Some(0.4), bed_type: Some("eng_plate"), ..Plate::default() };
        assert_eq!(printer_text(&plate), "A1, сопло 0,4 мм");
        assert_eq!(bed_text(&plate), "Engineering Plate");
        // Незнайомий код з файлу на екран не потрапляє.
        plate.model = Some("Z9".into());
        plate.bed_type = None;
        assert_eq!((printer_text(&plate), bed_text(&plate)), ("Модель принтера невідома".into(), "Тип столу невідомий".into()));
    }

    #[test]
    fn a_huge_or_broken_picture_is_just_no_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gcode.3mf");
        let png = |side: u32| {
            let mut out = std::io::Cursor::new(Vec::new());
            image::GrayImage::new(side, side).write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        for (bytes, ok) in [(png(256), true), (png(MAX_SIDE + 1), false), (b"not a png".to_vec(), false)] {
            pack(&path, &[("Metadata/plate_1.gcode", b"G1"), ("Metadata/plate_1.png", &bytes)]);
            assert_eq!(thumbnail(&path, 1).is_some(), ok);
        }
    }
}
