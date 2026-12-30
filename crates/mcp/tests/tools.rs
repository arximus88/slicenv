//! Тести шару інструментів на малому 3MF із двома кубами.
mod common;

use mcp::Session;
use mcp::session::*;
use serde_json::{Value, json};
use slicer::PresetStore;

fn open(allow_edit: bool) -> (Session, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let mut s = Session::new(allow_edit);
    s.open_project(OpenArgs {
        path: path.to_str().unwrap().into(),
    })
    .unwrap();
    (s, dir)
}

fn args<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

fn object(summary: &Value, id: u64) -> Value {
    summary["plates"][0]["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["object"] == id)
        .unwrap()
        .clone()
}

#[test]
fn summary_reports_plates_objects_and_sizes() {
    let (s, _dir) = open(false);
    let summary = s.project_summary().unwrap();
    assert_eq!(summary["plates"].as_array().unwrap().len(), 1);
    assert_eq!(object(&summary, 1)["size_mm"], json!([20.0, 20.0, 20.0]));
    assert_eq!(object(&summary, 2)["size_mm"], json!([10.0, 10.0, 10.0]));
    assert_eq!(object(&summary, 1)["triangles"], 12);
    assert_eq!(summary["unsaved_changes"], false);
}

#[test]
fn rejects_wrong_extension_and_missing_file() {
    let mut s = Session::new(false);
    let err = s
        .open_project(OpenArgs {
            path: "/etc/passwd".into(),
        })
        .unwrap_err();
    assert!(err.to_string().contains("3mf"), "{err:#}");
    assert!(
        s.open_project(OpenArgs {
            path: "/nope/x.3mf".into()
        })
        .is_err()
    );
    assert!(
        s.project_summary()
            .unwrap_err()
            .to_string()
            .contains("open_project")
    );
}

#[test]
fn read_only_session_refuses_every_edit() {
    let (mut s, dir) = open(false);
    let t: TransformArgs = args(json!({"object": 1, "translate": [1, 0, 0]}));
    assert!(
        s.transform_object(t)
            .unwrap_err()
            .to_string()
            .contains("--allow-edit")
    );
    assert!(s.arrange_plate(args(json!({"plate": 1}))).is_err());
    assert!(s.undo().is_err());
    let save = SaveArgs {
        path: dir.path().join("o.3mf").to_str().unwrap().into(),
    };
    assert!(s.save_project(save).is_err());
    assert!(!dir.path().join("o.3mf").exists());
}

#[test]
fn transform_is_undoable_and_redoable() {
    let (mut s, _dir) = open(true);
    let before = object(&s.project_summary().unwrap(), 1);
    let out = s
        .transform_object(args(
            json!({"object": 1, "scale": [2, 2, 2], "translate": [10, 0, 0], "drop_to_bed": true}),
        ))
        .unwrap();
    assert_eq!(out["size_mm"], json!([40.0, 40.0, 40.0]));
    let summary = s.project_summary().unwrap();
    assert_eq!(summary["unsaved_changes"], true);
    assert!(summary["can_undo"].is_string());

    s.undo().unwrap();
    assert_eq!(object(&s.project_summary().unwrap(), 1), before);
    s.redo().unwrap();
    assert_eq!(
        object(&s.project_summary().unwrap(), 1)["size_mm"],
        json!([40.0, 40.0, 40.0])
    );
    assert!(s.redo().is_err(), "нічого повторювати");
}

#[test]
fn rotate_changes_bounds() {
    let (mut s, _dir) = open(true);
    let out = s
        .transform_object(args(
            json!({"object": 1, "rotate_deg": [0, 0, 45], "drop_to_bed": true}),
        ))
        .unwrap();
    let size = out["size_mm"].as_array().unwrap();
    assert!((size[0].as_f64().unwrap() - 28.28).abs() < 0.02, "{size:?}");
    assert_eq!(out["bounds_min"][2], 0.0);
}

#[test]
fn failed_edit_leaves_project_and_history_untouched() {
    let (mut s, _dir) = open(true);
    let before = s.project_summary().unwrap();
    assert!(
        s.transform_object(args(json!({"object": 99, "translate": [1, 0, 0]})))
            .is_err()
    );
    // Масштаб 0 відхиляється вже після прочитаного instance — стан не змінюється.
    assert!(
        s.transform_object(args(
            json!({"object": 1, "translate": [5, 0, 0], "scale": [0, 1, 1]})
        ))
        .is_err()
    );
    assert_eq!(s.project_summary().unwrap(), before);
    assert!(s.undo().is_err());
}

/// Скоба 80 × 20 × 80 стоїть, диск стоїть за 5 мм від неї: лягаючи, вона накриває диск.
fn open_clamp(bed_filler: bool) -> (Session, tempfile::TempDir) {
    use project::{Instance, InstanceRef, Object, Project, Volume};
    let mut p = Project::default();
    p.add_plate("").unwrap();
    let mut parts = vec![([80., 20., 80.], [100., 118.]), ([24., 3., 24.], [110., 145.])];
    if bed_filler {
        parts.push(([250., 6., 250.], [3., 170.]));
    }
    for (i, (size, at)) in parts.into_iter().enumerate() {
        let id = i as u32 + 1;
        p.objects.push(Object {
            id,
            volumes: vec![Volume { mesh: project::Primitive::Cube.mesh().into(), ..Volume::default() }],
            instances: vec![Instance::default()],
            ..Object::default()
        });
        let key = InstanceRef { object: id, instance: 0 };
        let cube = p.instance_bounds(key).unwrap().unwrap().size();
        p.scale(key, project::DVec3::from(size) / cube).unwrap();
        let min = p.instance_bounds(key).unwrap().unwrap().min;
        p.translate(key, project::DVec3::new(at[0], at[1], 0.) - min).unwrap();
    }
    p.sync_plates();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clamp.3mf");
    p.save_3mf(&path).unwrap();
    let mut s = Session::new(true);
    s.open_project(OpenArgs { path: path.to_str().unwrap().into() }).unwrap();
    (s, dir)
}

fn overlap_xy(a: &Value, b: &Value) -> bool {
    let v = |o: &Value, k: &str, i: usize| o[k][i].as_f64().unwrap();
    (0..2).all(|i| {
        v(a, "bounds_min", i) < v(b, "bounds_max", i) && v(b, "bounds_min", i) < v(a, "bounds_max", i)
    })
}

#[test]
fn orient_plate_separates_turned_parts_in_one_undo_step() {
    let (mut s, _dir) = open_clamp(false);
    let before = s.project_summary().unwrap();
    let (a, b) = (object(&before, 1), object(&before, 2));
    assert!(!overlap_xy(&a, &b));
    let out = s.orient_plate(args(json!({"plate": 1}))).unwrap();
    let objects = &out["objects"];
    assert_eq!(objects[0]["size_mm"][2], 20.0);
    assert!(!overlap_xy(&objects[0], &objects[1]), "{out}");
    assert_eq!(out["moved"], json!([{"object": 2, "instance": 0}]));
    assert_eq!(out["unplaced"], json!([]));
    assert!(out.get("warning").is_none());
    s.undo().unwrap();
    let after = s.project_summary().unwrap();
    assert_eq!((object(&after, 1), object(&after, 2)), (a, b));
    assert!(s.undo().is_err());
}

#[test]
fn orient_plate_reports_parts_without_room() {
    let (mut s, _dir) = open_clamp(true);
    let out = s.orient_plate(args(json!({"plate": 1}))).unwrap();
    assert_eq!(out["objects"][0]["size_mm"][2], 20.0);
    assert!(!out["unplaced"].as_array().unwrap().is_empty(), "{out}");
    assert!(out["warning"].is_string());
}

#[test]
fn arrange_separates_objects_inside_bed() {
    let (mut s, _dir) = open(true);
    // Спершу зсуваємо другий куб на перший.
    s.transform_object(args(json!({"object": 2, "translate": [-70, 0, 0]})))
        .unwrap();
    let out = s
        .arrange_plate(args(json!({"plate": 1, "spacing_mm": 5})))
        .unwrap();
    let boxes: Vec<(Vec<f64>, Vec<f64>)> = out["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| {
            let v = |k: &str| {
                o[k].as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap())
                    .collect()
            };
            (v("bounds_min"), v("bounds_max"))
        })
        .collect();
    let (a, b) = (&boxes[0], &boxes[1]);
    let overlap = |i: usize| a.0[i] < b.1[i] && b.0[i] < a.1[i];
    assert!(
        !(overlap(0) && overlap(1)),
        "об'єкти перекриваються: {boxes:?}"
    );
    assert!(
        boxes
            .iter()
            .all(|(lo, hi)| lo[0] >= 0.0 && lo[1] >= 0.0 && hi[0] <= 256.0 && hi[1] <= 256.0)
    );
    s.undo().unwrap();
}

#[test]
fn save_writes_a_reopenable_3mf() {
    let (mut s, dir) = open(true);
    s.transform_object(args(json!({"object": 1, "translate": [0, 25, 0]})))
        .unwrap();
    let out = dir.path().join("edited.3mf");
    s.save_project(SaveArgs {
        path: out.to_str().unwrap().into(),
    })
    .unwrap();
    assert_eq!(s.project_summary().unwrap()["unsaved_changes"], false);
    assert_eq!(s.project_summary().unwrap()["path"], out.to_str().unwrap());

    let mut t = Session::new(false);
    let summary = t
        .open_project(OpenArgs {
            path: out.to_str().unwrap().into(),
        })
        .unwrap();
    assert_eq!(object(&summary, 1)["bounds_min"][1], 65.0);
}

#[test]
fn explain_setting_uses_schema_and_suggests_on_typo() {
    let s = Session::new(false);
    let v = s
        .explain_setting(ExplainArgs {
            key: "sparse_infill_density".into(),
        })
        .unwrap();
    assert_eq!(v["max"], 100.0);
    assert!(!v["description_uk"].as_str().unwrap().contains("%%"));
    let err = s
        .explain_setting(ExplainArgs {
            key: "sparse_infill".into(),
        })
        .unwrap_err();
    assert!(err.to_string().contains("sparse_infill_density"), "{err:#}");
}

#[test]
fn gcode_stats_reads_plain_gcode_and_gcode_3mf() {
    let dir = tempfile::tempdir().unwrap();
    let gcode = dir.path().join("a.gcode");
    std::fs::write(&gcode, common::GCODE).unwrap();
    let s = Session::new(false);
    let v = s
        .gcode_stats(GcodeArgs {
            path: gcode.to_str().unwrap().into(),
        })
        .unwrap();
    assert_eq!(v["layers"], 2);
    assert_eq!(v["print_time_s"], 120);
    assert_eq!(v["filament_g"], 1.5);

    let packed = dir.path().join("a.gcode.3mf");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&packed).unwrap());
    zip.start_file(
        "Metadata/plate_1.gcode",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    std::io::Write::write_all(&mut zip, common::GCODE.as_bytes()).unwrap();
    zip.finish().unwrap();
    let v = s
        .gcode_stats(GcodeArgs {
            path: packed.to_str().unwrap().into(),
        })
        .unwrap();
    assert_eq!(v["layers"], 2);

    let err = s
        .gcode_stats(GcodeArgs {
            path: "/etc/shadow".into(),
        })
        .unwrap_err();
    assert!(err.to_string().contains("gcode"), "{err:#}");
}

#[test]
fn profiles_are_listed_compatibly_and_flattened_with_key_filter() {
    let root = tempfile::tempdir().unwrap();
    common::write_profiles(root.path());
    let own = tempfile::tempdir().unwrap();
    let store = PresetStore::open_with_own_root(root.path(), own.path()).unwrap();
    let mut s = Session::new(false).with_store(store);

    let v = s
        .list_profiles(args(json!({"kind": "process", "machine": "Printer A"})))
        .unwrap();
    assert_eq!(v["names"], json!(["Fine"]), "службовий Base не показується");
    assert!(
        s.list_profiles(args(json!({"kind": "process"}))).is_err(),
        "без проєкту потрібен machine"
    );
    let v = s.list_profiles(args(json!({"kind": "machine"}))).unwrap();
    assert_eq!(v["names"], json!(["Printer A"]));

    let v = s
        .get_profile(args(
            json!({"kind": "process", "name": "Fine", "keys": ["layer_height", "wall_loops"]}),
        ))
        .unwrap();
    assert_eq!(
        v["values"],
        json!({"layer_height": "0.1", "wall_loops": "2"})
    );
    assert!(v["total_keys"].as_u64().unwrap() > 2);
    let v = s
        .get_profile(args(
            json!({"kind": "process", "name": "Fine", "contains": "LAYER"}),
        ))
        .unwrap();
    assert_eq!(v["returned"], 1);
    assert!(
        s.get_profile(args(json!({"kind": "process", "name": "Missing"})))
            .is_err()
    );
}

fn open_with_profiles(allow_edit: bool) -> (Session, tempfile::TempDir, tempfile::TempDir) {
    let (s, dir) = open(allow_edit);
    let root = tempfile::tempdir().unwrap();
    common::write_profiles(root.path());
    let store = PresetStore::open_with_own_root(root.path(), &root.path().join("own")).unwrap();
    (s.with_store(store), dir, root)
}

fn err_text(r: anyhow::Result<Value>) -> String {
    format!("{:#}", r.unwrap_err())
}

#[test]
fn preset_overrides_are_validated_normalized_and_reset() {
    let (mut s, _dir, _root) = open_with_profiles(true);
    let v = s
        .set_overrides(args(json!({"scope": "process", "values": {
            "sparse_infill_density": 40, "wall_loops": 3, "enable_support": true, "layer_height": "0.12"
        }})))
        .unwrap();
    assert_eq!(
        v["values"],
        json!({"enable_support": "1", "layer_height": "0.12", "sparse_infill_density": "40%", "wall_loops": "3"})
    );
    assert_eq!(v["undoable"], false);
    assert_eq!(s.project_summary().unwrap()["unsaved_changes"], true);
    // Векторний ключ філаменту: одне значення стає масивом.
    let v = s
        .set_overrides(args(json!({"scope": "filament", "values": {"nozzle_temperature": 215}})))
        .unwrap();
    assert_eq!(v["values"], json!({"nozzle_temperature": ["215"]}));
    assert_eq!(s.preset_overrides().process["wall_loops"], "3");

    let e = err_text(s.set_overrides(args(json!({"scope": "process", "values": {"wall_loop": 3}}))));
    assert!(e.contains("невідомий ключ") && e.contains("wall_loops"), "{e}");
    let e = err_text(s.set_overrides(args(json!({"scope": "process", "values": {"layer_height": "abc"}}))));
    assert!(e.contains("layer_height") && e.contains("Float"), "{e}");
    let e = err_text(s.set_overrides(args(json!({"scope": "process", "values": {"sparse_infill_pattern": "zigzagx"}}))));
    assert!(e.contains("допустимі") && e.contains("gyroid"), "{e}");
    let e = err_text(s.set_overrides(args(json!({"scope": "process", "values": {"wall_loops": -5}}))));
    assert!(e.contains("межі") || e.contains("не менше"), "{e}");
    let e = err_text(s.set_overrides(args(json!({"scope": "process", "values": {"nozzle_temperature": 200}}))));
    assert!(e.contains("scope: filament"), "{e}");
    let e = err_text(s.set_overrides(args(json!({"scope": "process", "values": {"inherits": "x"}}))));
    assert!(e.contains("службовий"), "{e}");
    // Невдалий ключ не змінює нічого, навіть поряд із правильними.
    assert!(s
        .set_overrides(args(json!({"scope": "process", "clear": true, "values": {"wall_loops": 9, "bogus_key": 1}})))
        .is_err());
    assert_eq!(s.preset_overrides().process.len(), 4);

    let v = s
        .set_overrides(args(json!({"scope": "process", "values": {"wall_loops": null}})))
        .unwrap();
    assert!(v["values"].get("wall_loops").is_none());
    s.set_overrides(args(json!({"scope": "process", "clear": true}))).unwrap();
    let all = s.get_overrides(GetOverridesArgs::default()).unwrap();
    assert_eq!(all["process"], json!({}));
    assert_eq!(all["filament"], json!({"nozzle_temperature": ["215"]}));
}

#[test]
fn object_and_plate_overrides_live_in_the_project_and_undo() {
    let (mut s, dir, _root) = open_with_profiles(true);
    let v = s
        .set_overrides(args(json!({"scope": "object", "object": 1, "values": {"wall_loops": 5, "sparse_infill_density": "30%"}})))
        .unwrap();
    assert_eq!(v["values"], json!({"sparse_infill_density": "30%", "wall_loops": "5"}));
    assert_eq!(v["undoable"], true);
    let e = err_text(s.set_overrides(args(json!({"scope": "object", "object": 1, "values": {"print_sequence": "by object"}}))));
    assert!(e.contains("окремого об’єкта"), "{e}");
    let e = err_text(s.set_overrides(args(json!({"scope": "object", "values": {"wall_loops": 2}}))));
    assert!(e.contains("потрібен object"), "{e}");
    assert!(s.set_overrides(args(json!({"scope": "object", "object": 99, "values": {"wall_loops": 2}}))).is_err());

    let v = s
        .set_overrides(args(json!({"scope": "plate", "plate": 1, "values": {"print_sequence": "by object", "curr_bed_type": "Cool Plate"}})))
        .unwrap();
    assert_eq!(v["values"], json!({"curr_bed_type": "Cool Plate", "print_sequence": "by object"}));
    let e = err_text(s.set_overrides(args(json!({"scope": "plate", "plate": 1, "values": {"wall_loops": 2}}))));
    assert!(e.contains("print_sequence"), "{e}");
    let e = err_text(s.set_overrides(args(json!({"scope": "plate", "plate": 1, "values": {"curr_bed_type": "Glass"}}))));
    assert!(e.contains("Textured PEI Plate"), "{e}");

    // Обидві області — у 3MF: після збереження й повторного відкриття вони на місці.
    let saved = dir.path().join("saved.3mf");
    s.save_project(SaveArgs { path: saved.to_str().unwrap().into() }).unwrap();
    let mut reopened = Session::new(false);
    reopened.open_project(OpenArgs { path: saved.to_str().unwrap().into() }).unwrap();
    let all = reopened.get_overrides(GetOverridesArgs::default()).unwrap();
    assert_eq!(all["objects"][0]["values"]["wall_loops"], "5", "{all}");
    assert_eq!(all["plates"][0]["values"]["print_sequence"], "by object", "{all}");
    assert_eq!(all["plates"][0]["values"]["curr_bed_type"], "Cool Plate", "{all}");

    s.undo().unwrap();
    let all = s.get_overrides(GetOverridesArgs::default()).unwrap();
    assert_eq!(all["plates"], json!([]));
    assert_eq!(all["objects"][0]["values"]["wall_loops"], "5");
    s.undo().unwrap();
    assert_eq!(s.get_overrides(GetOverridesArgs::default()).unwrap()["objects"], json!([]));
    s.redo().unwrap();
    let e = err_text(s.set_overrides(args(json!({"scope": "plate", "plate": 1, "values": {"spiral_mode": true}}))));
    assert!(e.contains("не задається для пластини"), "CLI рушія ігнорує spiral_mode пластини: {e}");
    let v = s
        .set_overrides(args(json!({"scope": "object", "object": 1, "clear": true})))
        .unwrap();
    assert_eq!(v["values"], json!({}));
}

#[test]
fn clearing_object_overrides_keeps_filament_assignment() {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let mut project = project::Project::load(&path).unwrap();
    let object = project.objects.iter_mut().find(|o| o.id == 1).unwrap();
    object.config.insert("extruder".into(), "2".into());
    object.config.insert("wall_loops".into(), "7".into());
    let root = tempfile::tempdir().unwrap();
    common::write_profiles(root.path());
    let store = PresetStore::open_with_own_root(root.path(), &root.path().join("own")).unwrap();
    let mut s = Session::from_project(project, path, false, true).with_store(store);
    let v = s.get_overrides(args(json!({"scope": "object", "object": 1}))).unwrap();
    assert_eq!(v["values"], json!({"wall_loops": "7"}), "extruder — не налаштування");
    s.set_overrides(args(json!({"scope": "object", "object": 1, "clear": true}))).unwrap();
    let (project, ..) = s.into_project().unwrap();
    let config = &project.objects.iter().find(|o| o.id == 1).unwrap().config;
    assert_eq!(config.get("extruder").map(String::as_str), Some("2"));
    assert!(!config.contains_key("wall_loops"));
}

#[test]
fn read_only_session_refuses_set_overrides_but_reads_them() {
    let (mut s, _dir, _root) = open_with_profiles(false);
    let e = err_text(s.set_overrides(args(json!({"scope": "process", "values": {"wall_loops": 3}}))));
    assert!(e.contains("--allow-edit"), "{e}");
    let v = s.get_overrides(args(json!({"scope": "object", "object": 1}))).unwrap();
    assert_eq!(v, json!({"object": 1, "name": "cube1", "values": {}}));
}

#[test]
fn list_faces_and_lay_on_face_with_undo() {
    let (mut s, _dir) = open(true);
    s.transform_object(args(json!({"object": 1, "scale": [1, 1, 3], "drop_to_bed": true})))
        .unwrap();
    let faces = s.list_faces(args(json!({"object": 1}))).unwrap();
    assert_eq!(faces["total"], 6, "{faces}");
    let list = faces["faces"].as_array().unwrap();
    for face in &list[..4] {
        assert_eq!(face["area_mm2"], 1200.0, "{faces}");
        assert_eq!(face["on_bed"], false);
        assert_eq!(face["normal"][2], 0.0, "бічні грані");
    }
    let bottom = list.iter().find(|f| f["on_bed"] == true).expect("нижня грань на столі");
    assert_eq!(bottom["normal"], json!([0.0, 0.0, -1.0]));
    assert_eq!(bottom["area_mm2"], 400.0);
    assert_eq!(s.list_faces(args(json!({"object": 1, "limit": 2}))).unwrap()["faces"].as_array().unwrap().len(), 2);

    let laid = s.lay_on_face(args(json!({"object": 1, "face": 0}))).unwrap();
    assert_eq!(laid["laid_on"]["area_mm2"], 1200.0, "{laid}");
    assert_eq!(laid["size_mm"][2], 20.0, "брусок лежить на довгій грані: {laid}");
    assert_eq!(laid["bounds_min"][2], 0.0);
    let after = s.list_faces(args(json!({"object": 1}))).unwrap();
    assert!(after["faces"].as_array().unwrap()[..4].iter().any(|f| f["on_bed"] == true), "{after}");

    s.undo().unwrap();
    let summary = s.project_summary().unwrap();
    assert_eq!(object(&summary, 1)["size_mm"], json!([20.0, 20.0, 60.0]));

    // Нормаль: [0, 0, 1] — перевернути; висота та сама, низ на столі, верхня грань тепер унизу.
    let flipped = s.lay_on_face(args(json!({"object": 1, "normal": [0, 0, 1]}))).unwrap();
    assert_eq!(flipped["size_mm"], json!([20.0, 20.0, 60.0]));
    assert_eq!(flipped["bounds_min"][2], 0.0);
    assert_eq!(flipped["laid_on"]["normal"], json!([0.0, 0.0, 1.0]));
    let rot = &flipped["rotation_deg"];
    assert!(
        [&rot[0], &rot[1]].iter().any(|a| a.as_f64().unwrap().abs() == 180.0),
        "{flipped}"
    );
    // Нормаль не мусить бути одиничною.
    let side = s.lay_on_face(args(json!({"object": 1, "normal": [5, 0, 0]}))).unwrap();
    assert_eq!(side["size_mm"][2], 20.0, "{side}");

    for (bad, needle) in [
        (json!({"object": 1, "face": 0, "normal": [0, 0, 1]}), "або face, або normal"),
        (json!({"object": 1}), "list_faces"),
        (json!({"object": 1, "face": 99}), "немає грані 99"),
        (json!({"object": 1, "normal": [0, 0, 0]}), "ненульовим"),
        (json!({"object": 42, "face": 0}), "42"),
    ] {
        let e = err_text(s.lay_on_face(args(bad.clone())));
        assert!(e.contains(needle), "{bad}: {e}");
    }

    let (mut ro, _dir2) = open(false);
    assert!(ro.list_faces(args(json!({"object": 1}))).is_ok());
    let e = err_text(ro.lay_on_face(args(json!({"object": 1, "face": 0}))));
    assert!(e.contains("--allow-edit"), "{e}");
}

#[test]
fn compare_engines_validates_input_before_touching_engines() {
    let (_s, dir) = open(false);
    let model = dir.path().join("fixture.3mf");
    let call = |v: Value| {
        compare_engines(
            args(v),
            &slicer::SliceCancellation::default(),
        )
    };
    // Розширення моделі — як у відкритті проєкту.
    let e = err_text(call(json!({"path": "/tmp/model.txt", "plate": 1, "engines": ["orca:1", "orca:2"]})));
    assert!(e.contains("3mf"), "{e}");
    // Менше двох рушіїв порівнювати нічим.
    let e = err_text(call(json!({"path": model.to_string_lossy(), "plate": 1, "engines": ["orca:2.4.2"]})));
    assert!(e.contains("щонайменше 2"), "{e}");
    // Фікстура без профілів у project_settings: усі три профілі треба передати явно.
    let e = err_text(call(json!({
        "path": model.to_string_lossy(), "plate": 1,
        "engines": ["orca:2.4.2", "orca:2.5.0"], "machine": "M", "process": "P",
    })));
    assert!(e.contains("не визначено профіль filament"), "{e}");
    // Невідомий тип столу.
    let e = err_text(call(json!({
        "path": model.to_string_lossy(), "plate": 1,
        "engines": ["orca:2.4.2", "orca:2.5.0"],
        "machine": "M", "process": "P", "filament": "F", "bed_type": "Moon Plate",
    })));
    assert!(e.contains("тип столу"), "{e}");
    // Керованої версії немає: помилка перелічує доступні (у чистому HOME — жодної).
    let e = err_text(call(json!({
        "path": model.to_string_lossy(), "plate": 1,
        "engines": ["orca:2.4.2", "orca:9.9.9"],
        "machine": "M", "process": "P", "filament": "F",
    })));
    assert!(e.contains("немає керованого рушія orca"), "{e}");
    // Специфікація без родини.
    let e = err_text(call(json!({
        "path": model.to_string_lossy(), "plate": 1, "engines": ["2.4.2", "2.5.0"],
        "machine": "M", "process": "P", "filament": "F",
    })));
    assert!(e.contains("bambu|orca"), "{e}");
}

/// Куб як ASCII OBJ: найкоротший вміст для `data_base64`.
fn cube_base64(side: f64) -> String {
    use base64::Engine as _;
    let s = side;
    let mut text = String::new();
    for [x, y, z] in [
        [0., 0., 0.], [s, 0., 0.], [s, s, 0.], [0., s, 0.],
        [0., 0., s], [s, 0., s], [s, s, s], [0., s, s],
    ] {
        text += &format!("v {x} {y} {z}\n");
    }
    text += "f 1 4 3 2\nf 5 6 7 8\nf 1 2 6 5\nf 2 3 7 6\nf 3 4 8 7\nf 4 1 5 8\n";
    base64::engine::general_purpose::STANDARD.encode(text)
}

fn add(s: &mut Session, v: Value) -> anyhow::Result<Value> {
    let a: AddModelArgs = args(v);
    s.add_model(a.read()?, a)
}

/// Жодна пара об’єктів пластини не перекривається рамками.
fn assert_apart(plate: &Value) {
    let boxes: Vec<_> = plate["objects"].as_array().unwrap().iter().map(|o| {
        let n = |k: &str, i: usize| o[k][i].as_f64().unwrap();
        [n("bounds_min", 0), n("bounds_min", 1), n("bounds_max", 0), n("bounds_max", 1)]
    }).collect();
    for (i, a) in boxes.iter().enumerate() {
        assert!(a[0] >= -0.01 && a[1] >= -0.01 && a[2] <= 256.01 && a[3] <= 256.01, "{a:?}");
        for b in &boxes[i + 1..] {
            assert!(a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1], "{a:?} {b:?}");
        }
    }
}

#[test]
fn add_model_starts_a_project_and_fills_several_plates() {
    let mut s = Session::new(true);
    let cap = cube_base64(18.0);
    let out = add(&mut s, json!({"data_base64": cap, "name": "cap", "count": 150})).unwrap_err();
    assert!(format!("{out:#}").contains("overflow"), "{out:#}");
    assert!(s.project().is_none(), "невдача не лишає порожнього проєкту");

    let out = add(&mut s, json!({"data_base64": cap, "name": "cap", "count": 150, "overflow": true})).unwrap();
    assert_eq!(out["new_project"], true);
    assert_eq!(out["new_plates"], 1);
    let added = out["added"].as_array().unwrap();
    assert_eq!(added.len(), 150);
    assert_eq!(added[0]["name"], "cap");
    assert_eq!(added[0]["size_mm"], json!([18.0, 18.0, 18.0]));
    let summary = s.project_summary().unwrap();
    for plate in summary["plates"].as_array().unwrap() {
        assert_apart(plate);
    }
    // Перша пластина повна — наступна модель іде на вже наявну другу, а не на нову третю.
    let out = add(&mut s, json!({"data_base64": cap, "overflow": true})).unwrap();
    assert_eq!(out["new_plates"], 0);
    assert_eq!(out["added"][0]["plate"], 2);
    s.undo().unwrap();
    s.undo().unwrap();
    assert!(s.project().unwrap().objects.is_empty());
}

/// Копії на порожній пластині й розкладка без режиму — посередині столу, а не в куті.
#[test]
fn copies_and_arranging_stay_in_the_middle_of_the_bed() {
    let mut s = Session::new(true);
    let middle = |s: &mut Session| {
        let summary = s.project_summary().unwrap();
        let objects = summary["plates"][0]["objects"].as_array().unwrap();
        let edge = |key: &str, i: usize, pick: fn(f64, f64) -> f64| {
            objects.iter().map(|o| o[key][i].as_f64().unwrap()).reduce(pick).unwrap()
        };
        [0, 1].map(|i| (edge("bounds_min", i, f64::min) + edge("bounds_max", i, f64::max)) / 2.0)
    };
    add(&mut s, json!({"data_base64": cube_base64(18.0), "count": 3, "spacing_mm": 12})).unwrap();
    for _ in 0..2 {
        assert!(middle(&mut s).iter().all(|c| (c - 128.0).abs() < 1.5), "{:?}", middle(&mut s));
        assert_apart(&s.project_summary().unwrap()["plates"][0]);
        s.transform_object(args(json!({"object": 1, "translate": [40, 0, 0]}))).unwrap();
        s.arrange_plate(args(json!({"plate": 1}))).unwrap();
    }
}

#[test]
fn add_model_keeps_existing_objects_in_place() {
    let (mut s, dir) = open(true);
    let before = s.project_summary().unwrap();
    let out = add(&mut s, json!({"data_base64": cube_base64(30.0), "count": 3})).unwrap();
    assert_eq!(out["new_project"], false);
    let after = s.project_summary().unwrap();
    assert_eq!(object(&before, 1), object(&after, 1));
    assert_eq!(object(&before, 2), object(&after, 2));
    assert_apart(&after["plates"][0]);

    // 3MF за шляхом і вмістом: обидва приносять два об’єкти, з диска — лише перший.
    use base64::Engine as _;
    let path = dir.path().join("fixture.3mf");
    let by_path = add(&mut s, json!({"path": path})).unwrap();
    assert_eq!(by_path["added"].as_array().unwrap().len(), 2);
    assert_eq!(by_path["added"][0]["source_files"].as_array().unwrap().len(), 1);
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&path).unwrap());
    let by_data = add(&mut s, json!({"data_base64": data})).unwrap();
    assert_eq!(by_data["added"].as_array().unwrap().len(), 2);
    assert_eq!(by_data["added"][0]["source_files"], json!([]));
    assert_apart(&s.project_summary().unwrap()["plates"][0]);
}

#[test]
fn add_model_rejects_bad_arguments_without_changes() {
    let (mut s, _dir) = open(true);
    let before = s.project_summary().unwrap();
    let cube = cube_base64(10.0);
    for bad in [
        json!({}),
        json!({"data_base64": cube, "url": "https://example.com/a.stl"}),
        json!({"data_base64": "не base64"}),
        json!({"data_base64": "PGh0bWw+"}),
        json!({"path": "/etc/passwd"}),
        json!({"url": "https://192.168.1.50/a.stl"}),
        json!({"data_base64": cube, "count": 0}),
        json!({"data_base64": cube, "count": 501}),
        json!({"data_base64": cube, "plate": 9}),
        json!({"data_base64": cube, "count": 2, "spacing_mm": -1}),
    ] {
        assert!(add(&mut s, bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(before, s.project_summary().unwrap());
    let (mut s, _dir) = open(false);
    assert!(add(&mut s, json!({"data_base64": cube})).unwrap_err().to_string().contains("allow-edit"));
}

fn replace(s: &mut Session, v: Value) -> anyhow::Result<Value> {
    let a: ReplaceModelArgs = args(v);
    s.replace_model(a.read()?, a)
}

#[test]
fn replace_model_updates_in_place_as_one_undo_step() {
    let dir = tempfile::tempdir().unwrap();
    let (v1, v2) = (dir.path().join("v1.3mf"), dir.path().join("v2.3mf"));
    common::write_design(&v1, [10.0, 30.0, 4.0]);
    common::write_design(&v2, [25.0, 30.0, 4.0]);
    let mut s = Session::new(true);
    let added = add(&mut s, json!({"path": v1})).unwrap();
    let id = added["added"][0]["object"].clone();
    s.set_overrides(args(json!({"scope": "object", "object": id, "values": {"wall_loops": 6}}))).unwrap();
    s.transform_object(args(json!({"object": id, "translate": [0, 70, 0], "rotate_deg": [0, 0, 30]}))).unwrap();
    let before = s.project_summary().unwrap();

    let out = replace(&mut s, json!({"path": v2})).unwrap();
    let r = &out["replaced"][0];
    assert_eq!((&r["object"], &r["name"], &r["changed"]), (&id, &json!("скоба"), &json!(true)));
    let old = object(&before, id.as_u64().unwrap());
    let now = &r["instances"][0];
    assert_eq!((&now["position"], &now["rotation_deg"]), (&old["position"], &old["rotation_deg"]));
    assert_eq!((&now["bounds_min"][2], &now["size_mm"][2]), (&json!(0.0), &json!(25.0)));
    assert_eq!(now["source_files"], json!([v2.canonicalize().unwrap()]));
    // Діапазон на всю деталь росте разом із нею — і збігається з файлом.
    assert_eq!(r["extended_layer_range"], json!({"from": 10.0, "to": 25.0}));
    assert_eq!(r["file_layer_ranges"], Value::Null);
    assert_eq!((&out["added"], &out["missing"]), (&json!([]), &json!([])));
    assert_eq!(out["replaced"][1]["changed"], false);
    assert!(out["warnings"].to_string().contains("діапазон висот подовжено"), "{out}");
    let kept = s.get_overrides(args(json!({"scope": "object", "object": id}))).unwrap();
    assert_eq!(kept["values"]["wall_loops"], "6");

    s.undo().unwrap();
    assert_eq!(s.project_summary().unwrap()["plates"], before["plates"]);
    assert!(s.redo().is_ok());
}

#[test]
fn replace_model_accepts_mapping_and_refuses_bad_calls_without_changes() {
    let (mut s, _dir) = open(true);
    let before = s.project_summary().unwrap();
    let cube = cube_base64(12.0);
    for bad in [
        json!({}),
        json!({"data_base64": cube, "path": "/x.stl"}),
        json!({"data_base64": cube}),
        json!({"data_base64": cube, "objects": []}),
        json!({"data_base64": cube, "objects": [99]}),
        json!({"data_base64": cube, "mapping": {"інша": 1}}),
        json!({"data_base64": cube, "mapping": {"model": 99}}),
        json!({"data_base64": cube, "mapping": {"model": 1}, "objects": [2]}),
    ] {
        assert!(replace(&mut s, bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(before, s.project_summary().unwrap());
    let out = replace(&mut s, json!({"data_base64": cube, "name": "cube2"})).unwrap();
    assert_eq!(out["replaced"][0]["object"], 2);
    assert_eq!(out["missing"], json!([{"object": 1, "name": "cube1"}]));
    let out = replace(&mut s, json!({"data_base64": cube_base64(13.0), "mapping": {"model": [1, 2]}})).unwrap();
    assert_eq!(out["replaced"].as_array().unwrap().len(), 2);

    let (mut s, _dir) = open(false);
    let err = replace(&mut s, json!({"data_base64": cube, "objects": [1]})).unwrap_err();
    assert!(err.to_string().contains("allow-edit"));
    let err = replace(&mut Session::new(true), json!({"data_base64": cube})).unwrap_err();
    assert!(err.to_string().contains("open_project"));
}

#[test]
fn new_project_is_empty_and_keeps_unsaved_work() {
    let (mut s, dir) = open(true);
    let out = s.new_project().unwrap();
    assert_eq!(out["plates"].as_array().unwrap().len(), 1);
    assert_eq!(out["plates"][0]["objects"], json!([]));
    assert_eq!(out["unsaved_changes"], false);
    assert!(s.undo().is_err(), "історія попереднього проєкту не переходить у новий");
    let added = add(&mut s, json!({"data_base64": cube_base64(10.0)})).unwrap();
    assert_eq!((&added["new_project"], &added["added"][0]["plate"]), (&json!(false), &json!(1)));

    // Незбережене не відкидається мовчки.
    let err = s.new_project().unwrap_err();
    assert!(err.to_string().contains("save_project"), "{err}");
    assert_eq!(s.project().unwrap().objects.len(), 1);
    drop(dir);

    assert!(Session::new(false).new_project().is_err());
}

/// Велика деталь поруч із вузькою: не розвертається й лишає місце під brim, доки може.
#[test]
fn an_added_model_keeps_its_orientation_and_room_for_a_brim() {
    let (mut s, _dir) = open(true);
    s.new_project().unwrap();
    // Клин: розворот на 180° дав би іншу форму, тож його видно по куту.
    let wedge = "v 0 0 0\nv 200 0 0\nv 0 60 0\nv 0 0 20\nf 1 3 2\nf 1 2 4\nf 1 4 3\nf 2 3 4\n";
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(wedge);
    for i in 0..3 {
        let out = add(&mut s, json!({"data_base64": data, "name": format!("w{i}")})).unwrap();
        let o = &out["added"][0];
        assert_eq!(o["rotation_deg"], json!([0.0, 0.0, 0.0]), "{o}");
        for axis in 0..2 {
            assert!(o["bounds_min"][axis].as_f64().unwrap() >= 5.0, "{o}");
            assert!(o["bounds_max"][axis].as_f64().unwrap() <= project::BED_SIZE - 5.0, "{o}");
        }
    }
    assert_apart(&s.project_summary().unwrap()["plates"][0]);
}
