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
