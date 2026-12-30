//! Записи 3MF, прив’язані до номерів пластин і об’єктів, після зміни складу проєкту.
use project::{IndexedMesh, Project, XmlNode};
use std::sync::Arc;

const HEIGHTS: &str = "Metadata/layer_heights_profile.txt";
const GCODE: &str = "Metadata/custom_gcode_per_layer.xml";
const LO: [f64; 2] = [0.0; 2];
const HI: [f64; 2] = [256.0; 2];

fn reopen(p: &Project) -> Project {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.3mf");
    p.save_3mf(&path).unwrap();
    Project::load_3mf(&path).unwrap()
}

fn text(p: &Project, name: &str) -> String {
    String::from_utf8(p.archive[name].to_vec()).unwrap()
}

/// Три пластини по об’єкту, у кожної своя мініатюра, пауза, вежа й висота шару.
fn fixture() -> Project {
    let mut p = Project::default();
    for n in 1..=3u32 {
        p.add_plate(format!("plate {n}")).unwrap();
        let center = [50.0 + 10.0 * f64::from(n); 2];
        p.add_mesh_object(&format!("o{n}"), IndexedMesh::cylinder(10.0, 10.0, 8), n, center, LO, HI)
            .unwrap();
        p.archive.insert(format!("Metadata/plate_{n}.png"), Arc::from(format!("png{n}").into_bytes()));
        let mut meta = XmlNode::new("plate");
        meta.set_metadata("thumbnail_file", format!("Metadata/plate_{n}.png"));
        meta.set_metadata("top_file", format!("Metadata/top_{n}.png"));
        p.plates.last_mut().unwrap().metadata = Some(meta);
    }
    let heights = "object_id=1|0;0.1\nobject_id=2|0;0.2\nobject_id=3|0;0.3\n";
    p.archive.insert(HEIGHTS.into(), Arc::from(heights.as_bytes()));
    let gcode: String = (1..=3)
        .map(|n| format!("<plate><plate_info id=\"{n}\"/><layer top_z=\"{n}\"/></plate>"))
        .collect();
    let gcode = format!("<custom_gcodes_per_layer>{gcode}</custom_gcodes_per_layer>");
    p.archive.insert(GCODE.into(), Arc::from(gcode.into_bytes()));
    p.config.insert("wipe_tower_x".into(), serde_json::json!(["1", "2", "3"]));
    reopen(&p)
}

#[test]
fn extracted_plate_is_a_complete_project() {
    let source = fixture();
    let untouched = source.clone();
    let out = reopen(&source.extract_plate(2).unwrap());
    assert_eq!(source, untouched);
    assert_eq!(out.plates.len(), 1);
    assert_eq!((out.plates[0].index, out.plates[0].name.as_str()), (1, "plate 2"));
    assert_eq!(out.objects.len(), 1);
    assert_eq!(out.objects[0].name, "o2");
    let (a, b) = (&out.objects[0].instances[0], &source.objects[1].instances[0]);
    assert!(a.transform.abs_diff_eq(b.transform, 1e-6), "місце на столі те саме");
    assert_eq!(out.archive["Metadata/plate_1.png"].as_ref(), b"png2");
    assert!(!out.archive.contains_key("Metadata/plate_2.png"));
    let meta = out.plates[0].metadata.as_ref().unwrap().metadata();
    assert_eq!(meta["thumbnail_file"], "Metadata/plate_1.png");
    assert!(!meta.contains_key("top_file"), "файлу немає — немає й посилання");
    assert_eq!(text(&out, HEIGHTS), "object_id=1|0;0.2\n");
    let gcode = text(&out, GCODE);
    assert!(gcode.contains("id=\"1\"") && gcode.contains("top_z=\"2\""), "{gcode}");
    assert_eq!(gcode.matches("<plate>").count(), 1);
    assert_eq!(out.config["wipe_tower_x"], serde_json::json!(["2"]));
    assert!(source.extract_plate(9).is_err());
}

#[test]
fn empty_plate_is_not_a_project() {
    let mut p = fixture();
    let empty = p.add_plate("").unwrap();
    assert!(p.extract_plate(empty).is_err());
}

#[test]
fn variable_layer_height_follows_its_object() {
    let mut p = fixture();
    let first = p.objects[0].id;
    p.delete_object(first).unwrap();
    assert_eq!(text(&reopen(&p), HEIGHTS), "object_id=1|0;0.2\nobject_id=2|0;0.3\n");
    // Новий об’єкт не успадковує висоту видаленого останнього.
    let last = p.objects[1].id;
    p.delete_object(last).unwrap();
    p.add_mesh_object("new", IndexedMesh::cylinder(5.0, 5.0, 8), 1, [90.0; 2], LO, HI).unwrap();
    assert_eq!(text(&reopen(&p), HEIGHTS), "object_id=1|0;0.2\n");
}

#[test]
fn pauses_and_thumbnails_follow_their_plate() {
    let mut p = fixture();
    p.swap_plates(1, 3).unwrap();
    assert_eq!(p.archive["Metadata/plate_1.png"].as_ref(), b"png3");
    assert_eq!(p.config["wipe_tower_x"], serde_json::json!(["3", "2", "1"]));
    p.delete_plate(1).unwrap();
    let p = reopen(&p);
    assert_eq!(p.archive["Metadata/plate_2.png"].as_ref(), b"png1");
    let gcode = text(&p, GCODE);
    assert!(gcode.contains(r#"id="1"/><layer top_z="2""#), "{gcode}");
    assert!(gcode.contains(r#"id="2"/><layer top_z="1""#), "{gcode}");
    assert_eq!(gcode.matches("<plate>").count(), 2);
}

fn event(top_z: f64, kind: project::LayerEventKind) -> project::PlateLayerEvent {
    project::PlateLayerEvent { top_z, kind, extruder: 1, color: String::new(), gcode: "M400 U1".into() }
}

/// Файл, як його пише Bambu Studio, з чужими записами: багаторядковий G-code, невідомий тип,
/// атрибут і вузол, коментар.
const FOREIGN: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- звідси -->\n<custom_gcodes_per_layer future=\"1\">\n\
    <plate>\n<plate_info id=\"2\"/>\n<layer top_z=\"3\" type=\"4\" extruder=\"1\" color=\"\" extra=\"a &amp; b\" gcode=\"M117 A&#10;M117 B\" new=\"x\"/>\n\
    <!-- усередині --><layer top_z=\"5\" type=\"9\" extruder=\"2\" color=\"#FF0000\" extra=\"\" gcode=\"\"/>\n<other a=\"1\"/>\n\
    <mode value=\"MultiAsSingle\"/>\n</plate>\n</custom_gcodes_per_layer>\n";

#[test]
fn layer_events_are_added_and_removed_without_losing_foreign_records() {
    use project::LayerEventKind::{Custom, Other, Pause};
    let mut p = fixture();
    p.archive.insert(GCODE.into(), Arc::from(FOREIGN.as_bytes()));
    let before = p.clone();
    p.add_layer_event(2, &event(f64::from(4.2f32), Pause)).unwrap();
    assert!(p.differs_only_in_layer_events(&before) && !p.differs_only_in_layer_events(&p.clone()));
    p.add_layer_event(1, &event(0.4, Pause)).unwrap();
    let mut p = reopen(&p);
    let two = p.layer_events(2);
    assert_eq!(two.iter().map(|(i, e)| (*i, e.kind)).collect::<Vec<_>>(), [(0, Custom), (1, Pause), (2, Other)]);
    assert_eq!(two[1].1, event(4.2, Pause), "висота без хвоста f32");
    assert_eq!(two[0].1.gcode, "M117 A\nM117 B");
    assert!(two[1].1.at(4.2004) && !two[1].1.at(4.24));
    assert_eq!(p.layer_events(1).len(), 1);
    assert!(p.layer_events(3).is_empty());
    let xml = text(&p, GCODE);
    for part in [
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- звідси -->\n", "future=\"1\"", "new=\"x\"", "extra=\"a &amp; b\"",
        "M117 A&#10;M117 B", "type=\"9\"", "<!-- усередині -->", "<other a=\"1\"/>", "<mode value=\"MultiAsSingle\"/>",
    ] {
        assert!(xml.contains(part), "{part}: {xml}");
    }
    assert_eq!(xml.matches("<mode").count(), 2, "новій пластині — свій режим, наявній — той самий");
    p.remove_layer_event(2, 1).unwrap();
    assert_eq!(p.layer_events(2), before.layer_events(2));
    assert!(p.remove_layer_event(2, 7).is_err() && p.remove_layer_event(3, 0).is_err());
    assert!(p.add_layer_event(9, &event(1.0, Pause)).is_err());
    assert!(p.add_layer_event(1, &event(0.0, Pause)).is_err());
    assert!(p.add_layer_event(1, &event(1.0, Other)).is_err());
}

#[test]
fn an_unreadable_event_file_is_left_alone() {
    let mut p = fixture();
    p.archive.insert(GCODE.into(), Arc::from(b"<custom".as_slice()));
    let before = p.clone();
    assert!(p.add_layer_event(1, &event(1.0, project::LayerEventKind::Pause)).is_err());
    assert_eq!(p, before);
    assert!(p.layer_events(1).is_empty());
}

#[test]
fn layer_events_undo_and_redo() {
    use project::history::{Entry, History, Selection};
    let mut p = fixture();
    p.archive.remove(GCODE);
    let start = p.clone();
    let mut history = History::default();
    for z in [1.0, 2.0] {
        let before = Entry { label: "z".into(), project: p.clone(), selection: Selection::default() };
        p.add_layer_event(1, &event(z, project::LayerEventKind::Pause)).unwrap();
        assert!(history.record(before, &p));
    }
    let end = p.clone();
    history.undo(&mut p, Selection::default()).unwrap();
    assert_eq!(p.layer_events(1).len(), 1);
    history.undo(&mut p, Selection::default()).unwrap();
    assert_eq!(p, start);
    history.redo(&mut p, Selection::default()).unwrap();
    history.redo(&mut p, Selection::default()).unwrap();
    assert_eq!(p, end);
}
