//! Чужий 3MF: розмноження геометрії, назви з командами, шляхи на чужий комп’ютер.
use project::{Project, read_model};
use std::io::Write as _;
use zip::{ZipWriter, write::SimpleFileOptions};

const MESH: &str = r#"<mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="9" y="0" z="0"/><vertex x="0" y="9" z="0"/><vertex x="0" y="0" z="9"/></vertices><triangles><triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="3"/><triangle v1="2" v2="0" v3="3"/></triangles></mesh>"#;

fn archive(resources: &str, build: &str, settings: &str) -> Vec<u8> {
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let model = format!(
        r#"<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>{resources}</resources><build>{build}</build></model>"#
    );
    for (name, text) in [("3D/3dmodel.model", model.as_str()), ("Metadata/model_settings.config", settings)] {
        if !text.is_empty() {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
    }
    zip.finish().unwrap().into_inner()
}

/// `levels` об’єктів, кожен `fan` разів посилається на попередній; перший — `leaf`.
fn nested(leaf: &str, levels: u32, fan: usize) -> Vec<u8> {
    let mut resources = format!(r#"<object id="1">{leaf}</object>"#);
    for id in 2..=levels {
        let one = format!(r#"<component objectid="{}"/>"#, id - 1);
        resources += &format!(r#"<object id="{id}"><components>{}</components></object>"#, one.repeat(fan));
    }
    archive(&resources, &format!(r#"<item objectid="{levels}"/>"#), "")
}

fn refused(bytes: Vec<u8>) -> String {
    // Обхід іде в окремому потоці: без межі він не закінчився б, а тест — не повідомив би про це.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(Project::load_3mf_bytes(&bytes).map(|p| p.objects.len()).map_err(|e| format!("{e:#}"))));
    match rx.recv_timeout(std::time::Duration::from_secs(20)) {
        Ok(Err(err)) => err,
        Ok(Ok(n)) => panic!("прийнято, об’єктів {n}"),
        Err(_) => panic!("розбір не закінчився за 20 с"),
    }
}

#[test]
fn nested_components_do_not_multiply_without_end() {
    let bytes = nested(MESH, 30, 2);
    assert!(bytes.len() < 8 * 1024, "{}", bytes.len());
    assert!(refused(bytes).contains("надто багато частин"));
}

#[test]
fn components_without_a_mesh_are_counted_too() {
    assert!(refused(nested("<components></components>", 30, 2)).contains("надто багато частин"));
}

#[test]
fn overlapping_triangle_ranges_are_refused() {
    let object = format!(r#"<object id="1">{MESH}</object>"#);
    let settings = |parts: &str| format!(r#"<config><object id="1">{parts}</object></config>"#);
    let item = r#"<item objectid="1"/>"#;
    let part = r#"<part id="1" firstid="0" lastid="3"></part>"#;
    let err = refused(archive(&object, item, &settings(&part.repeat(5000))));
    assert!(err.contains("перекриваються"), "{err}");
    // Поділ сітки без перекриття, як у Bambu Studio, лишається.
    let halves = r#"<part id="1" firstid="0" lastid="1"></part><part id="1" firstid="2" lastid="3"></part>"#;
    let p = Project::load_3mf_bytes(&archive(&object, item, &settings(halves))).unwrap();
    assert_eq!(p.objects[0].volumes.iter().map(|v| v.mesh.triangles.len()).collect::<Vec<_>>(), [2, 2]);
}

#[test]
fn plates_are_counted() {
    let object = format!(r#"<object id="1">{MESH}</object>"#);
    let plates: String = (1..=300_000)
        .map(|n| format!(r#"<plate><metadata key="plater_id" value="{n}"/></plate>"#))
        .collect();
    let err = refused(archive(&object, r#"<item objectid="1"/>"#, &format!("<config>{plates}</config>")));
    assert!(err.contains("надто багато частин"), "{err}");
}

/// Велике складання з повторів однієї деталі відкривається, а сітка в пам’яті одна.
#[test]
fn repeated_parts_share_one_mesh() {
    let p = Project::load_3mf_bytes(&nested(MESH, 5, 10)).unwrap();
    let volumes = &p.objects[0].volumes;
    assert_eq!(volumes.len(), 10_000);
    assert!(volumes.iter().all(|v| std::sync::Arc::ptr_eq(&v.mesh, &volumes[0].mesh)));
}

#[test]
fn names_lose_line_breaks_on_load_and_save() {
    let object = format!(r#"<object id="1" name="x&#10;M104 S300">{MESH}</object>"#);
    let settings = "<config><object id=\"1\"><metadata key=\"name\" value=\"куб&#13;&#10;M104 S300&#10;;\"/>\
        <part id=\"1\" subtype=\"normal_part\"><metadata key=\"name\" value=\"a&#8232;M117&#8233;b\"/></part></object>\
        <plate><metadata key=\"plater_id\" value=\"1\"/><metadata key=\"plater_name\" value=\"p&#133;M117\"/></plate></config>";
    let mut p = Project::load_3mf_bytes(&archive(&object, r#"<item objectid="1"/>"#, settings)).unwrap();
    assert_eq!(p.objects[0].name, "куб M104 S300 ;");
    assert_eq!(p.objects[0].volumes[0].name, "a M117 b");
    assert_eq!(p.plates[0].name, "p M117");

    let dir = tempfile::tempdir().unwrap();
    let saved = dir.path().join("a.3mf");
    let entry = |name: &str| {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&saved).unwrap()).unwrap();
        std::io::read_to_string(zip.by_name(name).unwrap()).unwrap()
    };
    // Проєкт не змінювали, але старий архів дослівно не переписується: у ньому ще стара назва.
    p.save_3mf(&saved).unwrap();
    for name in ["Metadata/model_settings.config", "3D/3dmodel.model"] {
        for code in ["&#10;", "&#13;", "&#8232;", "&#8233;", "&#133;", "\u{2028}", "\u{85}"] {
            assert!(!entry(name).contains(code), "{name}: {code}");
        }
    }
    // Назва, яку присвоїли в обхід перевірок, — останній рубіж під час запису.
    p.objects[0].name = "b\u{2028}M104\r\nS300".into();
    p.save_3mf(&saved).unwrap();
    assert!(entry("Metadata/model_settings.config").contains("\"b M104 S300\""));

    p.rename_object(1, "с\nM104").unwrap();
    p.rename_plate(1, "п\nM104").unwrap();
    p.add_plate("н\nM104").unwrap();
    assert_eq!((p.objects[0].name.as_str(), p.plates[0].name.as_str(), p.plates[1].name.as_str()), ("с M104", "п M104", "н M104"));
}

/// `//шлях` на Linux — наявний файл, а на Windows той самий запис веде на чужий комп’ютер.
#[cfg(unix)]
#[test]
fn network_sources_are_not_checked_or_watched() {
    let dir = tempfile::tempdir().unwrap();
    let stl = dir.path().join("a.obj");
    std::fs::write(&stl, "v 0 0 0\nv 9 0 0\nv 0 9 0\nv 0 0 9\nf 1 3 2\nf 1 2 4\nf 2 3 4\nf 3 1 4\n").unwrap();
    let object = format!(r#"<object id="1">{MESH}</object>"#);
    let file = dir.path().join("a.3mf");
    for (source, network) in [(stl.display().to_string(), false), (format!("/{}", stl.display()), true)] {
        let settings = format!(
            r#"<config><object id="1"><part id="1"><metadata key="source_file" value="{source}"/></part></object></config>"#
        );
        std::fs::write(&file, archive(&object, r#"<item objectid="1"/>"#, &settings)).unwrap();
        // Додавання в проєкт: локальне джерело визнається, мережеве — ні.
        let model = read_model(&file).unwrap();
        let expected = if network { std::fs::canonicalize(&file).unwrap() } else { stl.clone() };
        assert_eq!(model.objects[0].volumes[0].source_file(), Some(expected));
        // Відкриття: стеження за файлами мережевого шляху не бачить.
        assert_eq!(Project::load(&file).unwrap().source_files().is_empty(), network, "{source}");
    }
}
