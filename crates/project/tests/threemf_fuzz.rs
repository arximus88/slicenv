//! Мутаційний фазинг парсера 3MF (docs/IDEAS.md, п. III.2).
//!
//! Nightly і cargo-fuzz не потрібні: генератор — xorshift64* із фіксованим seed,
//! кожен виклик парсера — в окремому потоці під `catch_unwind` з обмеженням часу,
//! тож паніка чи зависання фіксуються як знахідка, а не вбивають прогін. Корпус —
//! синтетичні 3MF, побудовані в самому тесті. Мутації: байти zip, записи архіву
//! (видалити/дублювати/перейменувати/обрізати/дописати), XML (атрибути; числа NaN,
//! inf, -0, 1e309, від’ємні й величезні індекси; порожні й дуже довгі рядки; глибока
//! вкладеність; невалідний UTF-8), JSON-конфіги з хибними типами.

use project::Project;
use std::{
    any::Any,
    io::Write,
    sync::{
        OnceLock,
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

/// Прогін `cargo test` виконує тисячі ітерацій: паніки робочого потоку фазингу
/// гасяться тут, їхній текст повертає `catch_unwind` у знахідку.
fn install_panic_hook() {
    static HOOK: OnceLock<()> = OnceLock::new();
    HOOK.get_or_init(|| {
        std::panic::set_hook(Box::new(|info| {
            if std::thread::current().name() == Some("fuzz-parse") {
                return;
            }
            let location = info
                .location()
                .map(|l| l.to_string())
                .unwrap_or_else(|| "невідоме місце".into());
            eprintln!("паніка в {location}: {}", any_text(info.payload()));
        }));
    });
}

fn any_text(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "паніка без текстового повідомлення".into()
    }
}

/// xorshift64*: достатньо для фазингу, без залежностей; стан лише в тесті.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        assert!(n > 0, "Rng::below(0)");
        (self.next() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

// --- Корпус: синтетичні 3MF, побудовані в коді. -------------------------------

struct Entry {
    name: &'static str,
    data: Vec<u8>,
    deflate: bool,
}

struct Seed {
    name: &'static str,
    entries: Vec<Entry>,
    zip: Vec<u8>,
}

fn finish_seed(name: &'static str, entries: Vec<Entry>) -> Seed {
    let zip = zip_bytes(&entries);
    Seed { name, entries, zip }
}

fn zip_bytes(entries: &[Entry]) -> Vec<u8> {
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for entry in entries {
        let options = SimpleFileOptions::default().compression_method(if entry.deflate {
            CompressionMethod::Deflated
        } else {
            CompressionMethod::Stored
        });
        zip.start_file(entry.name, options).unwrap();
        zip.write_all(&entry.data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

const NS: &str = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02";
const P_NS: &str = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06";

fn content_types() -> Vec<u8> {
    br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="config" ContentType="application/octet-stream"/></Types>"#.to_vec()
}

fn root_rels() -> Vec<u8> {
    br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rel0" Target="/3D/3dmodel.model" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#.to_vec()
}

fn model_rels() -> Vec<u8> {
    br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rel0" Target="/3D/3dmodel.model" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/><Relationship Id="rel1" Target="/3D/Objects/box.model" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#.to_vec()
}

fn model(objects: &str, build: &str) -> Vec<u8> {
    format!(
        r#"<model unit="millimeter" xmlns="{NS}" xmlns:p="{P_NS}"><resources>{objects}</resources><build>{build}</build></model>"#
    )
    .into_bytes()
}

/// Трикутна пірамідка: 4 вершини, 4 грані.
fn tetra(id: u32) -> String {
    let offset = id as f64 % 8.0;
    format!(
        r#"<object id="{id}" type="model"><mesh><vertices><vertex x="{offset}" y="0" z="0"/><vertex x="{}" y="0" z="0"/><vertex x="0" y="10" z="0"/><vertex x="0" y="0" z="10"/></vertices><triangles><triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="3"/><triangle v1="2" v2="0" v3="3"/></triangles></mesh></object>"#,
        offset + 10.0
    )
}

fn seed_minimal() -> Seed {
    finish_seed(
        "minimal",
        vec![
            Entry { name: "[Content_Types].xml", data: content_types(), deflate: false },
            Entry { name: "_rels/.rels", data: root_rels(), deflate: false },
            Entry { name: "3D/_rels/3dmodel.model.rels", data: model_rels(), deflate: false },
            Entry {
                name: "3D/3dmodel.model",
                data: model(&tetra(1), r#"<item objectid="1" printable="1"/>"#),
                deflate: false,
            },
        ],
    )
}

fn seed_bambu() -> Seed {
    let settings = r#"<config><plate><metadata key="plater_id" value="1"/><metadata key="plater_name" value="Plate&amp;1"/><metadata key="locked" value="1"/><metadata key="bed_type" value="Cool Plate"/><model_instance><metadata key="object_id" value="1"/><metadata key="instance_id" value="0"/><metadata key="identify_id" value="3"/></model_instance></plate><object id="1"><metadata key="name" value="Обʼєкт один"/><part id="7"><metadata key="name" value="box"/><metadata key="volume_type" value="negative_part"/></part></object><object id="2"><metadata key="name" value="Second"/></object><assemble><assemble_item object_id="1" instance_id="0" transform="1 0 0 0 1 0 0 0 1 5 5 0" offset="0 0 0"/></assemble></config>"#.as_bytes().to_vec();
    let ranges = br#"<objects><object id="1"><range min_z="0.2" max_z="1.2"><option opt_key="layer_height">0.16</option><option opt_key="wall_loops">2</option></range><range min_z="1.2" max_z="2.0"><option opt_key="layer_height">0.2</option></range></object></objects>"#.to_vec();
    let objects = format!(
        r#"<object id="1" type="model"><components><component objectid="7" p:path="/3D/Objects/box.model" transform="1 0 0 0 1 0 0 0 1 2 3 0"/></components></object>{}"#,
        tetra(2)
    );
    finish_seed(
        "bambu",
        vec![
            Entry { name: "[Content_Types].xml", data: content_types(), deflate: false },
            Entry { name: "_rels/.rels", data: root_rels(), deflate: false },
            Entry { name: "3D/_rels/3dmodel.model.rels", data: model_rels(), deflate: false },
            Entry {
                name: "3D/3dmodel.model",
                data: model(&objects, r#"<item objectid="1"/><item objectid="2" printable="0"/>"#),
                deflate: false,
            },
            Entry { name: "3D/Objects/box.model", data: model(&tetra(7), ""), deflate: false },
            Entry { name: "Metadata/model_settings.config", data: settings, deflate: false },
            Entry {
                name: "Metadata/project_settings.config",
                data: br#"{"printable_area": ["256x256", "256x256"], "printable_height": "250", "layer_height": "0.2"}"#.to_vec(),
                deflate: false,
            },
            Entry { name: "Metadata/layer_config_ranges.xml", data: ranges, deflate: false },
            Entry {
                name: "Unknown/data.bin",
                data: (0..200_u32).map(|i| i as u8).collect(),
                deflate: true,
            },
        ],
    )
}

fn seed_legacy() -> Seed {
    let objects = r#"<object id="5"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/><vertex x="100" y="0" z="0"/><vertex x="110" y="0" z="0"/><vertex x="100" y="10" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/><triangle v1="3" v2="4" v3="5"/></triangles></mesh></object>"#;
    let settings = br#"<config><plate><metadata key="plater_id" value="1"/><metadata key="plater_name" value="P"/></plate><object id="5"><volume firstid="0" lastid="0"><metadata key="name" value="first"/></volume><volume firstid="1" lastid="1"><metadata key="name" value="second"/><metadata key="part_type" value="modifier_part"/></volume></object></config>"#.to_vec();
    finish_seed(
        "legacy",
        vec![
            Entry {
                name: "3D/3dmodel.model",
                data: model(objects, r#"<item objectid="5"/>"#),
                deflate: false,
            },
            Entry { name: "Metadata/model_settings.config", data: settings, deflate: false },
        ],
    )
}

fn seed_wide() -> Seed {
    let objects: String = (1..=40).map(tetra).collect();
    let items: String = (1..=40)
        .map(|i| format!(r#"<item objectid="{i}"/>"#))
        .collect();
    let mut plates = String::new();
    for plate in 1..=6_u32 {
        plates.push_str(&format!(r#"<plate><metadata key="plater_id" value="{plate}"/>"#));
        for slot in 0..4 {
            let object = (plate - 1) * 4 + slot + 1;
            plates.push_str(&format!(
                r#"<model_instance><metadata key="object_id" value="{object}"/><metadata key="instance_id" value="0"/></model_instance>"#
            ));
        }
        plates.push_str("</plate>");
    }
    let ranges: String = (1..=5)
        .map(|i| {
            format!(
                r#"<object id="{i}"><range min_z="0.{i}" max_z="1.{i}"><option opt_key="layer_height">0.1</option></range></object>"#
            )
        })
        .collect();
    finish_seed(
        "wide",
        vec![
            Entry { name: "3D/3dmodel.model", data: model(&objects, &items), deflate: false },
            Entry {
                name: "Metadata/model_settings.config",
                data: format!(r#"<config>{plates}<assemble/></config>"#).into_bytes(),
                deflate: false,
            },
            Entry {
                name: "Metadata/layer_config_ranges.xml",
                data: format!("<objects>{ranges}</objects>").into_bytes(),
                deflate: false,
            },
            Entry {
                name: "Metadata/project_settings.config",
                data: br#"{"printable_area": ["256x256", "256x256"]}"#.to_vec(),
                deflate: false,
            },
        ],
    )
}

fn seed_weird() -> Seed {
    let objects = format!(
        r#"<object id="1" name="weird">{}{}<mesh><vertices><vertex x="-0" y="1e-320" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object><object id="2"><components><component objectid="1" transform="0.5 0 0 0 0.5 0 0 0 0.5 1 2 3"/></components></object><object id="3" type="model"><mesh><vertices/><triangles/></mesh></object>"#,
        "<n>".repeat(64),
        "</n>".repeat(64)
    );
    let head = r#"<metadata name="Application">BambuStudio-02.07.01.62</metadata><metadata name="Description">&lt;b&gt;текст&amp;ще&lt;/b&gt;</metadata><metadata name="Empty"></metadata><metadata name="unicode">☃ 你 "</metadata>"#;
    let data = format!(
        r#"<model unit="millimeter" xmlns="{NS}">{head}<resources>{objects}</resources><build><item objectid="2" printable="false" transform="0.5 0 0 0 0.5 0 0 0 0.5 1 2 3"/><item objectid="3"/></build></model>"#
    );
    let settings = r#"<config><plate><metadata key="plater_id" value="2"/><metadata key="plater_name" value="Друга"/><metadata key="locked" value="1"/></plate><plate><metadata key="plater_id" value="1"/><metadata key="plater_name" value="Перша"/><model_instance><metadata key="object_id" value="2"/><metadata key="instance_id" value="0"/></model_instance></plate><object id="3"><metadata key="name" value="Порожній"/></object></config>"#.as_bytes().to_vec();
    finish_seed(
        "weird",
        vec![
            Entry { name: "3D/3dmodel.model", data: data.into_bytes(), deflate: false },
            Entry { name: "Metadata/model_settings.config", data: settings, deflate: false },
            Entry {
                name: "Metadata/project_settings.config",
                data: br#"{"printable_height": "250"}"#.to_vec(),
                deflate: false,
            },
        ],
    )
}

fn corpus() -> Vec<Seed> {
    vec![
        seed_minimal(),
        seed_bambu(),
        seed_legacy(),
        seed_wide(),
        seed_weird(),
    ]
}

// --- Мутації. -----------------------------------------------------------------

const SPECIAL_VALUES: &[&str] = &[
    "NaN", "nan", "inf", "-inf", "Infinity", "-0", "0", "-1", "1e309", "1e-400", "4294967295",
    "4294967296", "18446744073709551616", "1e300", "-1e300", "0.0000000000000001", "1/2", "",
    " ", "99999999999999999999", "1e-300 -0 0",
];

const ATTR_NAMES: &[&str] = &[
    "x", "y", "z", "v1", "v2", "v3", "id", "objectid", "min_z", "max_z", "firstid", "lastid",
    "opt_key", "transform", "printable", "plater_id", "p:path", "path", "subtype", "name", "key",
    "value", "type", "unit", "BambuStudio:mmu_segmentation", "xmlns", "uuid", "instance_id",
];

fn name_pool() -> &'static [String] {
    static POOL: OnceLock<Vec<String>> = OnceLock::new();
    POOL.get_or_init(|| {
        let mut names: Vec<String> = [
            "3D/3dmodel.model",
            "3D/3dmodel.MODEL",
            "3D/3DModel.model",
            "3D/Objects/box.model",
            "Metadata/model_settings.config",
            "Metadata/layer_config_ranges.xml",
            "Metadata/project_settings.config",
            "Metadata/slice_info.config",
            "3D/_rels/3dmodel.model.rels",
            "_rels/.rels",
            "[Content_Types].xml",
            "Metadata/carving.csv",
            "Unknown/data.bin",
            "",
            "/",
            "..",
            ".",
            "a/../b",
            "3D/3dmodel.model ",
            "3D//3dmodel.model",
            "3D/3dmodel.model/",
            "☃.model",
            "/3D/3dmodel.model",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        names.push(format!("long/{}.model", "d".repeat(300)));
        names
    })
}

fn json_pool() -> &'static [String] {
    static POOL: OnceLock<Vec<String>> = OnceLock::new();
    POOL.get_or_init(|| {
        vec![
            "[]".into(),
            "null".into(),
            "123".into(),
            "\"текст\"".into(),
            "{}".into(),
            "{\"printable_area\": \"256x256\"}".into(),
            "{\"printable_area\": [\"abc\", \"256x256\", \"1e309xNaN\"]}".into(),
            "{\"printable_area\": [[\"1x2\", \"x\"], 5, null, {\"a\": [1]}]}".into(),
            "{\"printable_area\": [\"256x256\", \"256x256\"], \"arr\": [1, 2, 3]}".into(),
            format!("{{\"blob\": \"{}\"}}", "J".repeat(100_000)),
            // serde_json обмежує глибину вкладеності — помилка, а не переповнення стеку
            format!("{{\"a\":{}1{}}}", "{\"a\":".repeat(400), "}".repeat(400)),
        ]
    })
}

fn fragments() -> &'static [Vec<u8>] {
    static POOL: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    POOL.get_or_init(|| {
        vec![
            b"<vertex/>".to_vec(),
            b"<triangle v1=\"-1\" v2=\"99999999999\" v3=\"NaN\"/>".to_vec(),
            b"<component objectid=\"4294967295\" p:path=\"../../etc\"/>".to_vec(),
            b"<component objectid=\"1\" p:path=\"/3D/3dmodel.model\"/>".to_vec(),
            b"<object id=\"0\"><mesh/></object>".to_vec(),
            b"<mesh>".to_vec(),
            b"</mesh>".to_vec(),
            b"<item objectid=\"-1\"/>".to_vec(),
            b"<range min_z=\"1\" max_z=\"0\"/>".to_vec(),
            b"&".to_vec(),
            b"&#x110000;".to_vec(),
            b"]]><![CDATA[".to_vec(),
            b"<!--".to_vec(),
            b"<?xml version=\"1.0\"?>".to_vec(),
            "\u{FEFF}".as_bytes().to_vec(),
            vec![0xFF, 0xC0, 0x80], // не UTF-8
            "<n>".repeat(200).into_bytes(),
            "</n>".repeat(200).into_bytes(),
            format!(" long=\"{}\"", "A".repeat(50_000)).into_bytes(),
            "T".repeat(100_000).into_bytes(),
            b"<range min_z=\"NaN\" max_z=\"inf\" opt_key=\"\">".to_vec(),
        ]
    })
}

/// Байти zip цілком: бітова інверсія, обрізання, вставка, дублювання, склейка.
fn mutate_zip_bytes(zip: &[u8], rng: &mut Rng) -> (Vec<u8>, String) {
    let mut bytes = zip.to_vec();
    if bytes.is_empty() {
        return (b"not a zip".to_vec(), "порожній zip".into());
    }
    let desc = match rng.below(5) {
        0 => {
            let flips = rng.below(4) + 1;
            for _ in 0..flips {
                let at = rng.below(bytes.len());
                bytes[at] ^= 1 << rng.below(8);
            }
            format!("інверсія {flips} байтів zip")
        }
        1 => {
            let cut = rng.below(bytes.len());
            bytes.truncate(cut);
            format!("zip обрізано до {cut} байтів")
        }
        2 => {
            let at = rng.below(bytes.len());
            let extra = rng.below(256) + 1;
            bytes.splice(at..at, (0..extra).map(|_| rng.next() as u8));
            format!("вставлено {extra} випадкових байтів")
        }
        3 => {
            let start = rng.below(bytes.len());
            let end = (start + rng.below(1024) + 1).min(bytes.len());
            let chunk = bytes[start..end].to_vec();
            let at = rng.below(bytes.len());
            bytes.splice(at..at, chunk);
            format!("дубльовано шматок zip {start}..{end}")
        }
        _ => {
            let a = rng.below(bytes.len());
            let b = rng.below(bytes.len());
            let mut glued = bytes[..a].to_vec();
            glued.extend_from_slice(&bytes[b..]);
            bytes = glued;
            format!("склейка частин {a} та {b}")
        }
    };
    (bytes, desc)
}

fn rezip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, data) in entries {
        // Ім’я може бути таким, що zip не приймає (порожнє, «/», …): мутація
        // запису і так спрацює як зміна архіву, запис просто пропускається.
        if zip.start_file(name.as_str(), options).is_err() {
            continue;
        }
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Записи архіву: видалити, дублювати, перейменувати, обрізати, дописати.
fn mutate_entry_set(entries: &[Entry], rng: &mut Rng) -> (Vec<u8>, String) {
    let mut list: Vec<(String, Vec<u8>)> = entries
        .iter()
        .map(|e| (e.name.to_owned(), e.data.clone()))
        .collect();
    let mutation = mutate_entry_list(&mut list, rng);
    (rezip(&list), mutation)
}

fn mutate_entry_list(list: &mut Vec<(String, Vec<u8>)>, rng: &mut Rng) -> String {
    if list.is_empty() {
        let name = rng.pick(name_pool()).clone();
        list.push((name, Vec::new()));
        return "запис додано до порожнього архіву".into();
    }
    match rng.below(7) {
        0 => {
            let (name, _) = list.remove(rng.below(list.len()));
            format!("видалено запис {name}")
        }
        1 => {
            let index = rng.below(list.len());
            let (name, data) = list[index].clone();
            list.push((name, data));
            format!("дубльовано запис {} (однойменні заборонені)", list[index].0)
        }
        2 if list.len() >= 2 => {
            let (i, j) = (rng.below(list.len()), rng.below(list.len()));
            list.swap(i, j);
            format!("поміняно місцями записи {i} і {j}")
        }
        3 => {
            let index = rng.below(list.len());
            list[index].0 = rng.pick(name_pool()).clone();
            format!("перейменовано запис на «{}»", list[index].0)
        }
        4 => {
            let index = rng.below(list.len());
            let (name, data) = &mut list[index];
            if data.is_empty() {
                data.extend_from_slice(b"x");
                format!("порожній запис {name} заповнено")
            } else {
                data.truncate(rng.below(data.len()));
                format!("запис {name} обрізано до {} байтів", data.len())
            }
        }
        5 => {
            let index = rng.below(list.len());
            let extra = rng.below(1024) + 1;
            let (name, data) = &mut list[index];
            data.extend((0..extra).map(|_| rng.next() as u8));
            format!("дописано {extra} байтів до {name}")
        }
        _ => {
            let index = rng.below(list.len());
            let (name, _) = &mut list[index];
            *name = name.to_uppercase();
            format!("регістр імені запису змінено на «{name}»")
        }
    }
}

/// Вставляє фрагмент біля випадкової опорної точки (`<`, `>`, `"` чи `=`).
fn insert_at_anchor(bytes: &mut Vec<u8>, rng: &mut Rng, fragment: &[u8]) {
    let from = rng.below(bytes.len() + 1);
    let anchor = bytes[from..]
        .iter()
        .position(|&b| matches!(b, b'<' | b'>' | b'"' | b'='));
    match anchor {
        Some(offset) => {
            let at = from + offset;
            bytes.splice(at..at, fragment.iter().copied());
        }
        None => bytes.extend_from_slice(fragment),
    }
}

/// Вставляє атрибут у випадковий тег, поважаючи самозакриття «/>».
fn insert_attribute(bytes: &mut Vec<u8>, rng: &mut Rng, name: &str, value: &str) -> bool {
    let mut starts = Vec::new();
    for i in 0..bytes.len() {
        if bytes[i] == b'<' && bytes.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic()) {
            starts.push(i);
        }
    }
    if starts.is_empty() {
        return false;
    }
    let start = starts[rng.below(starts.len())];
    let Some(end) = bytes[start..]
        .iter()
        .position(|&b| b == b'>')
        .map(|p| start + p)
    else {
        return false;
    };
    let at = if bytes[end - 1] == b'/' { end - 1 } else { end };
    bytes.splice(at..at, format!(" {name}=\"{value}\"").bytes());
    true
}

fn delete_attribute(bytes: &mut Vec<u8>, rng: &mut Rng) -> bool {
    let mut candidates = Vec::new();
    for i in 0..bytes.len() {
        if bytes[i] == b'=' && bytes.get(i + 1) == Some(&b'"') {
            candidates.push(i);
        }
    }
    if candidates.is_empty() {
        return false;
    }
    let equals = candidates[rng.below(candidates.len())];
    let mut start = equals;
    while start > 0 && !matches!(bytes[start - 1], b' ' | b'<' | b'\t' | b'\n') {
        start -= 1;
    }
    if start == 0 {
        return false;
    }
    let Some(len) = bytes[equals + 2..].iter().position(|&b| b == b'"') else {
        return false;
    };
    bytes.drain(start..=equals + 2 + len);
    true
}

/// Замінює число в атрибуті `="…"` на значення з набору (NaN, -0, 1e309, …).
fn replace_number<'a>(
    bytes: &mut Vec<u8>,
    rng: &mut Rng,
    values: &'a [&'a str],
) -> Option<&'a str> {
    let mut candidates = Vec::new();
    for i in 0..bytes.len() {
        if bytes[i] == b'=' && bytes.get(i + 1) == Some(&b'"') {
            let first = bytes.get(i + 2).copied();
            if first.is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'.')) {
                candidates.push(i + 2);
            }
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let at = candidates[rng.below(candidates.len())];
    let mut end = at;
    while end < bytes.len()
        && (bytes[end].is_ascii_digit() || matches!(bytes[end], b'-' | b'.' | b'e' | b'E' | b'+'))
    {
        end += 1;
    }
    if bytes.get(end) != Some(&b'"') {
        return None;
    }
    let value = values[rng.below(values.len())];
    bytes.splice(at..end, value.as_bytes().iter().copied());
    Some(value)
}

fn duplicate_chunk(bytes: &mut Vec<u8>, rng: &mut Rng) -> String {
    let start = rng.below(bytes.len());
    let end = (start + rng.below(1024) + 1).min(bytes.len());
    let chunk = bytes[start..end].to_vec();
    let at = rng.below(bytes.len());
    bytes.splice(at..at, chunk);
    format!("дубльовано шматок {start}..{end}")
}

/// Текст запису: атрибути, числа, фрагменти, біти, обрізання, дублювання.
fn mutate_text(data: &[u8], rng: &mut Rng) -> (Vec<u8>, String) {
    let mut bytes = data.to_vec();
    if bytes.is_empty() {
        return (b"<a/>".to_vec(), "текст у порожньому записі".into());
    }
    let mutation = match rng.below(8) {
        0 => {
            let name = *rng.pick(ATTR_NAMES);
            let value = *rng.pick(SPECIAL_VALUES);
            if insert_attribute(&mut bytes, rng, name, value) {
                format!("атрибут {name}=\"{value}\"")
            } else {
                "не знайдено тега для атрибута".into()
            }
        }
        1 => {
            if delete_attribute(&mut bytes, rng) {
                "видалено атрибут".into()
            } else {
                "не знайдено атрибута".into()
            }
        }
        2 => match replace_number(&mut bytes, rng, SPECIAL_VALUES) {
            Some(value) => format!("число замінено на {value}"),
            None => "не знайдено числа".into(),
        },
        3 => {
            let frag = rng.pick(fragments()).clone();
            let len = frag.len();
            insert_at_anchor(&mut bytes, rng, &frag);
            format!("вставлено фрагмент {len} байтів")
        }
        4 => {
            let flips = rng.below(4) + 1;
            for _ in 0..flips {
                let at = rng.below(bytes.len());
                bytes[at] ^= 1 << rng.below(8);
            }
            format!("інверсія {flips} байтів")
        }
        5 => {
            let cut = rng.below(bytes.len());
            bytes.truncate(cut);
            format!("обрізано до {cut} байтів")
        }
        6 => duplicate_chunk(&mut bytes, rng),
        _ => {
            let at = rng.below(bytes.len());
            let end = (at + rng.below(64) + 1).min(bytes.len());
            bytes.drain(at..end);
            format!("видалено {} байтів", end - at)
        }
    };
    (bytes, mutation)
}

fn is_text(entry: &Entry) -> bool {
    let name = entry.name.to_ascii_lowercase();
    name.ends_with(".xml") || name.ends_with(".model") || name.ends_with(".config")
        || entry.data.first() == Some(&b'<')
}

fn mutate_text_entry(entries: &[Entry], rng: &mut Rng) -> (Vec<u8>, String) {
    let mut list: Vec<(String, Vec<u8>)> = entries
        .iter()
        .map(|e| (e.name.to_owned(), e.data.clone()))
        .collect();
    let indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| is_text(e))
        .map(|(i, _)| i)
        .collect();
    let mutation = if indices.is_empty() {
        let (data, m) = mutate_text(&list[0].1, rng);
        list[0].1 = data;
        format!("{m} (немає текстового запису, взято перший)")
    } else {
        let index = *rng.pick(&indices);
        let (data, m) = mutate_text(&entries[index].data, rng);
        list[index].1 = data;
        format!("{m} у {}", entries[index].name)
    };
    (rezip(&list), mutation)
}

fn mutate_json_entry(entries: &[Entry], rng: &mut Rng) -> (Vec<u8>, String) {
    let mut list: Vec<(String, Vec<u8>)> = entries
        .iter()
        .map(|e| (e.name.to_owned(), e.data.clone()))
        .collect();
    let indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.data
                .iter()
                .find(|b| !b.is_ascii_whitespace())
                .is_some_and(|b| *b == b'{')
        })
        .map(|(i, _)| i)
        .collect();
    let mutation = if indices.is_empty() {
        let (data, m) = mutate_text(&list[0].1, rng);
        list[0].1 = data;
        format!("{m} (немає JSON-запису, взято перший)")
    } else {
        let index = *rng.pick(&indices);
        let pool = json_pool();
        let value = rng.pick(pool).clone();
        let name = entries[index].name;
        match rng.below(3) {
            0 => {
                list[index].1 = value.as_bytes().to_vec();
                format!("JSON {name} замінено на фрагмент {} байтів", value.len())
            }
            1 => {
                let mut data = list[index].1.clone();
                insert_at_anchor(&mut data, rng, value.as_bytes());
                list[index].1 = data;
                format!("JSON вставлено в {name}")
            }
            _ => {
                let mut data = list[index].1.clone();
                let cut = rng.below(data.len() + 1);
                data.truncate(cut);
                list[index].1 = data;
                format!("JSON {name} обрізано до {cut} байтів")
            }
        }
    };
    (rezip(&list), mutation)
}

// --- Прогін: потік + catch_unwind + таймаут. ----------------------------------

enum Outcome {
    Parsed(Duration),
    Rejected(Duration),
    Panic(String),
    Timeout,
    WorkerDied,
}

/// Розбір в окремому потоці: паніку ловить `catch_unwind`, зависання — таймаут
/// (потік лишається «витоком», але процес тестів завершується нормально).
fn parse_with_timeout(zip: Vec<u8>, per_call: Duration) -> Outcome {
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("fuzz-parse".into())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let started = Instant::now();
                let parsed = Project::load_3mf_bytes(&zip).is_ok();
                (parsed, started.elapsed())
            }))
            .map(|(parsed, elapsed)| {
                if parsed {
                    Outcome::Parsed(elapsed)
                } else {
                    Outcome::Rejected(elapsed)
                }
            })
            .unwrap_or_else(|panic| Outcome::Panic(any_text(&*panic)));
            let _ = tx.send(outcome);
        });
    if worker.is_err() {
        return Outcome::WorkerDied;
    }
    match rx.recv_timeout(per_call) {
        Ok(outcome) => outcome,
        Err(RecvTimeoutError::Timeout) => Outcome::Timeout,
        Err(RecvTimeoutError::Disconnected) => Outcome::WorkerDied,
    }
}

struct Finding {
    iteration: usize,
    origin: &'static str,
    mutation: String,
    outcome: &'static str,
    detail: String,
    zip_len: usize,
    zip_hex: String,
}

impl Finding {
    fn describe(&self) -> String {
        format!(
            "- ітерація {} (корпус «{}», {}): {}\n  {} ; zip {} байт, початок: {}",
            self.iteration, self.origin, self.mutation, self.outcome, self.detail, self.zip_len,
            self.zip_hex
        )
    }
}

struct Report {
    iterations: usize,
    parsed: usize,
    rejected: usize,
    findings: Vec<Finding>,
    slowest: Duration,
    leaked_threads: usize,
}

impl std::fmt::Display for Report {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "ітерацій {}, розібрано {}, відхилено {}, найповільніший виклик {:?}, витоків потоків {}",
            self.iterations, self.parsed, self.rejected, self.slowest, self.leaked_threads
        )
    }
}

fn hex_prefix(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len().min(512) * 2);
    for byte in &bytes[..bytes.len().min(512)] {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn peak_rss_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|kb| kb.parse().ok())
}

fn run_fuzz(seed: u64, iterations: usize, per_call: Duration, wall: Option<Duration>) -> Report {
    install_panic_hook();
    let seeds = corpus();
    for origin in &seeds {
        let loaded = Project::load_3mf_bytes(&origin.zip);
        assert!(
            loaded.is_ok(),
            "корпус «{}» не розбирається до мутацій: {}",
            origin.name,
            loaded.err().map(|e| format!("{e:#}")).unwrap_or_default()
        );
    }
    let mut rng = Rng::new(seed);
    let mut report = Report {
        iterations: 0,
        parsed: 0,
        rejected: 0,
        findings: Vec::new(),
        slowest: Duration::ZERO,
        leaked_threads: 0,
    };
    let started = Instant::now();
    for iteration in 0..iterations {
        if wall.is_some_and(|budget| started.elapsed() >= budget) {
            break;
        }
        report.iterations = iteration + 1;
        let origin = rng.pick(&seeds);
        let (bytes, mutation) = match rng.below(100) {
            0..=24 => mutate_zip_bytes(&origin.zip, &mut rng),
            25..=54 => mutate_entry_set(&origin.entries, &mut rng),
            55..=89 => mutate_text_entry(&origin.entries, &mut rng),
            _ => mutate_json_entry(&origin.entries, &mut rng),
        };
        let zip_len = bytes.len();
        match parse_with_timeout(bytes.clone(), per_call) {
            Outcome::Parsed(elapsed) => {
                report.parsed += 1;
                report.slowest = report.slowest.max(elapsed);
            }
            Outcome::Rejected(elapsed) => {
                report.rejected += 1;
                report.slowest = report.slowest.max(elapsed);
            }
            Outcome::Panic(text) => report.findings.push(Finding {
                iteration,
                origin: origin.name,
                mutation,
                outcome: "паніка",
                detail: text,
                zip_len,
                zip_hex: hex_prefix(&bytes),
            }),
            Outcome::Timeout => {
                report.leaked_threads += 1;
                report.findings.push(Finding {
                    iteration,
                    origin: origin.name,
                    mutation,
                    outcome: "зависання",
                    detail: format!("перевищено ліміт {per_call:?}"),
                    zip_len,
                    zip_hex: hex_prefix(&bytes),
                });
                if report.leaked_threads > 30 {
                    break; // системне зависання: далі точнісінько те саме
                }
            }
            Outcome::WorkerDied => report.findings.push(Finding {
                iteration,
                origin: origin.name,
                mutation,
                outcome: "потік розбору помер",
                detail: String::new(),
                zip_len,
                zip_hex: hex_prefix(&bytes),
            }),
        }
    }
    report
}

fn assert_no_findings(report: &Report) {
    assert!(
        report.findings.is_empty(),
        "фазинг знайшов нестійкість парсера:\n{}",
        report
            .findings
            .iter()
            .map(|f| f.describe())
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn threemf_parser_survives_short_mutation_fuzz() {
    let report = run_fuzz(
        0x00C0_FFEE_0001,
        20_000,
        Duration::from_secs(10),
        Some(Duration::from_millis(2500)),
    );
    println!("{report}");
    assert_no_findings(&report);
}

/// Найменший обʼєкт із сіткою: чим менший XML, тим більше їх вмістить ворожий
/// файл того самого розміру.
fn mini_object(id: u32) -> String {
    format!(
        r#"<object id="{id}"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>"#
    )
}

/// 3MF із тисячами обʼєктів, build-item-ів і членів пластин: файл у кілька МБ
/// із інтернету не має зависати. Пошук обʼєкта resources, члена пластини й
/// assemble-елемента на кожен item — квадратичний час; регресія — до індексації
/// в `load_3mf` цей тест триває хвилини, після — менше секунди.
#[test]
fn threemf_parser_handles_many_objects_and_instances() {
    let objects: String = (1..=8_000).map(mini_object).collect();
    let items: String = (1..=8_000)
        .map(|i| format!(r#"<item objectid="{i}"/>"#))
        .collect();
    let mut plates = String::new();
    for plate in 1..=80_u32 {
        plates.push_str(&format!(r#"<plate><metadata key="plater_id" value="{plate}"/>"#));
        for slot in 0..20 {
            let object = (plate - 1) * 20 + slot + 1;
            plates.push_str(&format!(
                r#"<model_instance><metadata key="object_id" value="{object}"/><metadata key="instance_id" value="0"/></model_instance>"#
            ));
        }
        plates.push_str("</plate>");
    }
    let entries = vec![
        Entry {
            name: "3D/3dmodel.model",
            data: model(&objects, &items),
            deflate: false,
        },
        Entry {
            name: "Metadata/model_settings.config",
            data: format!(r#"<config>{plates}</config>"#).into_bytes(),
            deflate: false,
        },
    ];
    let zip = zip_bytes(&entries);
    let started = Instant::now();
    let project = Project::load_3mf_bytes(&zip).expect("8 000 обʼєктів розбираються");
    println!(
        "8 000 обʼєктів і 1 600 інстансів: {:?} (zip {} байт)",
        started.elapsed(),
        zip.len()
    );
    assert_eq!(project.objects.len(), 8_000);
    assert_eq!(project.objects[0].volumes[0].mesh.triangles.len(), 1);
    // Перша пластина тримає обʼєкти 1..=20, без моделі-інстанса — поза пластинами.
    assert_eq!(project.objects[0].instances[0].plate, Some(1));
    assert_eq!(project.objects[7_999].instances[0].plate, None);
}

/// Довгий прогін: `SLICENV_3MF_FUZZ_ITERATIONS` (типово 1 000 000) і
/// `SLICENV_3MF_FUZZ_SEED` керують об’ємом; запуск —
/// `cargo test -p project --test threemf_fuzz -- --ignored --nocapture`.
#[test]
#[ignore = "кілька хвилин; SLICENV_3MF_FUZZ_ITERATIONS, SLICENV_3MF_FUZZ_SEED"]
fn threemf_parser_survives_long_mutation_fuzz() {
    let iterations = std::env::var("SLICENV_3MF_FUZZ_ITERATIONS")
        .ok()
        .map(|v| v.parse().expect("SLICENV_3MF_FUZZ_ITERATIONS: ціле число"))
        .unwrap_or(1_000_000);
    let seed = std::env::var("SLICENV_3MF_FUZZ_SEED")
        .ok()
        .map(|v| v.parse().expect("SLICENV_3MF_FUZZ_SEED: ціле число u64"))
        .unwrap_or(0x005F_3759_DF00_0001);
    let report = run_fuzz(seed, iterations, Duration::from_secs(10), None);
    println!("{report}");
    println!("VmHWM: {:?} КБ", peak_rss_kb());
    assert_no_findings(&report);
}
