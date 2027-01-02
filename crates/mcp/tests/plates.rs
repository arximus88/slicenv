//! Пластини, об’єкти, діапазони висот і вибір профілів — через шар інструментів.
mod common;

use mcp::Session;
use mcp::session::*;
use serde_json::{Value, json};
use slicer::PresetStore;

fn args<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

fn err_text(r: anyhow::Result<Value>) -> String {
    format!("{:#}", r.unwrap_err())
}

fn open(allow_edit: bool) -> (Session, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("design.3mf");
    common::write_design(&path, [10.0, 30.0, 4.0]);
    let mut s = Session::new(allow_edit);
    s.open_project(OpenArgs { path: path.display().to_string() }).unwrap();
    (s, dir)
}

/// Каталог із двома принтерами: «Printer B» має свої типові процес і філамент.
fn with_profiles(s: Session) -> (Session, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    common::write_profiles(root.path());
    for (dir, name, body) in [
        ("machine", "Printer B", json!({"printable_area": ["0x0", "180x180"], "default_print_profile": "Draft", "default_filament_profile": ["PETG"]})),
        ("process", "Rough", json!({"inherits": "Base", "layer_height": "0.3"})),
        ("process", "Draft", json!({"compatible_printers": ["Printer B"], "layer_height": "0.28"})),
        ("filament", "PETG", json!({"compatible_printers": ["Printer A", "Printer B"], "nozzle_temperature": ["250"]})),
    ] {
        let mut v = json!({"name": name, "type": dir});
        v.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
        std::fs::write(root.path().join(format!("system/BBL/{dir}/{name}.json")), v.to_string()).unwrap();
    }
    let store = PresetStore::open_with_own_root(root.path(), &root.path().join("own")).unwrap();
    (s.with_store(store), root)
}

fn plates(s: &Session) -> Value {
    s.project_summary().unwrap()["plates"].clone()
}

#[test]
fn plates_change_in_one_undo_step() {
    let (mut s, _dir) = open(true);
    let before = plates(&s);
    let out = s
        .update_plates(args(json!({
            "add": [{"name": "Б", "bed_type": "Cool Plate"}, {"locked": true}],
            "update": [{"plate": 1, "name": "А"}],
            "order": [2, 1, 3],
        })))
        .unwrap();
    assert_eq!(
        out["plates"],
        json!([
            {"index": 1, "name": "Б", "locked": false, "bed_type": "Cool Plate", "objects": 0},
            {"index": 2, "name": "А", "locked": false, "bed_type": null, "objects": 3},
            {"index": 3, "name": "", "locked": true, "bed_type": null, "objects": 0},
        ])
    );
    // null скидає тип столу, відсутній ключ — лишає.
    s.update_plates(args(json!({"update": [{"plate": 1, "name": "В"}]}))).unwrap();
    assert_eq!(plates(&s)[0]["bed_type"], "Cool Plate");
    s.update_plates(args(json!({"update": [{"plate": 1, "bed_type": null}]}))).unwrap();
    assert_eq!(plates(&s)[0]["bed_type"], Value::Null);
    let now = plates(&s);
    for bad in [
        json!({}),
        json!({"add": [{"bed_type": "Glass"}]}),
        json!({"update": [{"plate": 3, "name": "x"}]}),
        json!({"update": [{"plate": 1, "name": "x"}, {"plate": 9, "name": "y"}]}),
        json!({"add": [{}], "order": [3, 2, 1]}),
    ] {
        assert!(s.update_plates(args(bad.clone())).is_err(), "{bad}");
    }
    assert_eq!(plates(&s), now);
    for _ in 0..3 {
        s.undo().unwrap();
    }
    assert_eq!(plates(&s), before);
    assert!(s.undo().is_err());
}

#[test]
fn deleting_a_plate_needs_a_decision_about_objects() {
    let (mut s, _dir) = open(true);
    s.update_plates(args(json!({"add": [{}]}))).unwrap();
    let before = plates(&s);
    let e = err_text(s.delete_plate(args(json!({"plate": 1}))));
    assert!(e.contains("objects: delete") && e.contains("є об’єкти"), "{e}");
    for bad in [
        json!({"plate": 1, "objects": "move"}),
        json!({"plate": 1, "objects": "delete", "to_plate": 2}),
        json!({"plate": 1, "objects": "move", "to_plate": 1}),
        json!({"plate": 7}),
    ] {
        assert!(s.delete_plate(args(bad.clone())).is_err(), "{bad}");
    }
    assert_eq!(plates(&s), before);
    let out = s.delete_plate(args(json!({"plate": 1, "objects": "move", "to_plate": 2}))).unwrap();
    assert_eq!(out["plates"].as_array().unwrap().len(), 1);
    assert_eq!(out["plates"][0]["objects"], 3);
    s.undo().unwrap();
    assert_eq!(plates(&s), before);
    s.delete_plate(args(json!({"plate": 1, "objects": "delete"}))).unwrap();
    assert_eq!(plates(&s)[0]["objects"], json!([]));
    s.undo().unwrap();
    assert_eq!(plates(&s), before);
}

#[test]
fn move_reports_what_does_not_fit_and_changes_nothing() {
    let (mut s, _dir) = open(true);
    s.transform_object(args(json!({"object": 2, "scale": [20, 1, 1]}))).unwrap();
    let before = plates(&s);
    let moves = json!([{"object": 1, "plate": 2}, {"object": 2, "plate": 2}]);
    let e = err_text(s.move_to_plate(args(json!({"moves": moves}))));
    assert!(e.contains("немає пластини 2"), "{e}");
    let e = err_text(s.move_to_plate(args(json!({"moves": moves, "create_plates": true}))));
    assert!(e.contains("«гвинт»") && !e.contains("«скоба»"), "{e}");
    assert!(s.move_to_plate(args(json!({"moves": []}))).is_err());
    assert!(s.move_to_plate(args(json!({"moves": [{"object": 1, "instance": 4, "plate": 1}]}))).is_err());
    assert_eq!(plates(&s), before);
}

#[test]
fn objects_are_duplicated_renamed_and_deleted() {
    let (mut s, _dir) = open(true);
    let before = plates(&s);
    let out = s.duplicate_object(args(json!({"object": 1, "count": 2}))).unwrap();
    assert_eq!((&out["added"][1]["object"], &out["added"][1]["instance"]), (&json!(1), &json!(2)));
    let out = s.duplicate_object(args(json!({"object": 1, "separate": true}))).unwrap();
    let copy = out["added"][0]["object"].clone();
    assert_ne!(copy, 1);
    s.rename_object(args(json!({"object": copy, "name": " скоба 2 "}))).unwrap();
    s.set_overrides(args(json!({"scope": "object", "object": copy, "values": {"wall_loops": 7}}))).unwrap();
    let own = s.get_overrides(args(json!({"scope": "object"}))).unwrap();
    assert_eq!(own["objects"], json!([{"object": copy, "name": "скоба 2", "values": {"wall_loops": "7"}}]));
    assert!(s.duplicate_object(args(json!({"object": 1, "count": 0}))).is_err());
    assert!(s.duplicate_object(args(json!({"object": 1, "count": 500}))).is_err());
    assert!(s.rename_object(args(json!({"object": 1, "name": " "}))).is_err());

    // Одна копія, потім об’єкт цілком; невідомий об’єкт у переліку скасовує все.
    assert!(s.delete_objects(args(json!({"objects": [{"object": 1}, {"object": 99}]}))).is_err());
    let out = s.delete_objects(args(json!({"objects": [{"object": 1, "instance": 1}, {"object": copy}]}))).unwrap();
    assert_eq!(out["deleted"].as_array().unwrap().len(), 2);
    assert_eq!(out["plates"][0]["objects"], 4);
    for _ in 0..5 {
        s.undo().unwrap();
    }
    assert_eq!(plates(&s), before);
}

#[test]
fn layer_ranges_are_read_replaced_and_cleared() {
    let (mut s, _dir) = open(true);
    let ranges = |s: &Session| s.project_summary().unwrap()["layer_ranges"].clone();
    let before = ranges(&s);
    assert_eq!(before[0], json!({"object": 1, "name": "скоба", "ranges": [{"min_z": 0.0, "max_z": 10.0, "values": {"wall_loops": "4"}}]}));
    let out = s
        .set_layer_ranges(args(json!({"object": 1, "ranges": [
            {"min_z": 4, "max_z": 10, "values": {"sparse_infill_density": 40, "layer_height": 0.16}},
            {"min_z": 0, "max_z": 4, "values": {"wall_loops": 6, "extruder": 1}},
        ]})))
        .unwrap();
    assert_eq!(out["ranges"][0]["values"], json!({"extruder": "1", "layer_height": "0.2", "wall_loops": "6"}));
    assert_eq!(out["ranges"][1]["values"], json!({"layer_height": "0.16", "sparse_infill_density": "40%"}));
    assert!(out.get("warning").is_none());
    let now = ranges(&s);
    for (bad, text) in [
        (json!([{"min_z": 0, "max_z": 5, "values": {"wall_loops": 2}}, {"min_z": 4, "max_z": 6, "values": {"wall_loops": 3}}]), "перекриваються"),
        (json!([{"min_z": 0, "max_z": 5, "values": {"wall_loopz": 2}}]), "unknown key"),
        (json!([{"min_z": 0, "max_z": 5, "values": {"wall_loops": "багато"}}]), "wall_loops"),
        (json!([{"min_z": 0, "max_z": 5, "values": {"wall_loops": null}}]), "null"),
        (json!([{"min_z": 0, "max_z": 5, "values": {"enable_support": true}}]), "scope: object"),
        (json!([{"min_z": 0, "max_z": 5, "values": {}}]), "has no settings"),
        (json!([{"min_z": 5, "max_z": 5, "values": {"wall_loops": 2}}]), "min_z < max_z"),
    ] {
        let e = err_text(s.set_layer_ranges(args(json!({"object": 1, "ranges": bad}))));
        assert!(e.contains(text), "{e}");
    }
    assert_eq!(ranges(&s), now);
    let out = s.set_layer_ranges(args(json!({"object": 3, "ranges": [{"min_z": 50, "max_z": 60, "values": {"wall_loops": 2}}]}))).unwrap();
    assert!(out["warning"].is_string());
    s.undo().unwrap();
    s.set_layer_ranges(args(json!({"object": 1, "ranges": []}))).unwrap();
    assert_eq!(ranges(&s).as_array().unwrap().len(), 2);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(ranges(&s), before);
}

#[test]
fn profiles_are_selected_only_when_compatible_and_edits_are_not_lost_silently() {
    let (s, dir) = open(true);
    let (mut s, _root) = with_profiles(s);
    assert!(s.select_profiles(args(json!({}))).is_err());
    s.select_profiles(args(json!({"machine": "Printer A", "process": "Fine", "filament": "PLA"}))).unwrap();
    // Принтер за замовчуванням для list_profiles — уже вибраний.
    assert_eq!(s.list_profiles(args(json!({"kind": "process"}))).unwrap()["names"], json!(["Fine", "Rough"]));
    s.set_overrides(args(json!({"scope": "process", "values": {"wall_loops": 5}}))).unwrap();
    s.set_overrides(args(json!({"scope": "filament", "values": {"filament_colour": "#FF0000"}}))).unwrap();
    for (bad, text) in [
        (json!({"process": "Draft"}), "not compatible"),
        (json!({"process": "Base"}), "not compatible"),
        (json!({"machine": "Printer X"}), "no machine profile"),
        (json!({"process": "Rough"}), "process.wall_loops"),
        (json!({"machine": "Printer B"}), "discard_edits"),
    ] {
        let e = err_text(s.select_profiles(args(bad)));
        assert!(e.contains(text), "{e}");
    }
    assert_eq!(s.selection().unwrap().process, "Fine");
    assert_eq!(s.preset_overrides().process["wall_loops"], "5");
    // Діапазон без висоти шару отримує чинну: профілю, правки, об’єкта.
    let height = |s: &mut Session| {
        let ranges = json!([{"min_z": 0, "max_z": 5, "values": {"wall_loops": 2}}]);
        let out = s.set_layer_ranges(args(json!({"object": 1, "ranges": ranges}))).unwrap();
        out["ranges"][0]["values"]["layer_height"].clone()
    };
    assert_eq!(height(&mut s), "0.1");
    s.set_overrides(args(json!({"scope": "process", "values": {"layer_height": 0.24}}))).unwrap();
    assert_eq!(height(&mut s), "0.24");
    s.set_overrides(args(json!({"scope": "object", "object": 1, "values": {"layer_height": 0.12}}))).unwrap();
    assert_eq!(height(&mut s), "0.12");
    s.set_overrides(args(json!({"scope": "process", "values": {"layer_height": null}}))).unwrap();
    // Той самий профіль — правки лишаються; філамент — інший, а колір котушки переходить.
    let out = s.select_profiles(args(json!({"process": "Fine", "filament": "PETG"}))).unwrap();
    assert_eq!(out["discarded_edits"], json!([]));
    assert_eq!(s.preset_overrides().process["wall_loops"], "5");
    assert_eq!(s.preset_overrides().filament["filament_colour"], json!(["#FF0000"]));

    let out = s.select_profiles(args(json!({"machine": "Printer B", "discard_edits": true}))).unwrap();
    assert_eq!((&out["selected"]["process"], &out["selected"]["filament"]), (&json!("Draft"), &json!("PETG")));
    assert_eq!(out["previous"]["machine"], "Printer A");
    assert_eq!(out["discarded_edits"], json!(["process.wall_loops"]));
    assert!(s.preset_overrides().process.is_empty());
    let summary = s.project_summary().unwrap();
    assert_eq!(summary["selected_profiles"]["machine"], "Printer B");
    assert_eq!(summary["unsaved_changes"], true);

    // Збережений файл несе вибрані профілі з їхніми значеннями.
    let path = dir.path().join("saved.3mf");
    s.save_project(SaveArgs { path: path.display().to_string() }).unwrap();
    let saved = slicer::project_selection(&path).unwrap();
    assert_eq!((saved.machine.as_str(), saved.process.as_str(), saved.filament.as_str()), ("Printer B", "Draft", "PETG"));
    let project = project::Project::load(&path).unwrap();
    assert_eq!(project.config["layer_height"], "0.28");
    assert_eq!(project.config["filament_colour"], json!(["#FF0000"]));
    assert_eq!(project.plate_stride()[0], 216.0);
    let summary = s.open_project(OpenArgs { path: path.display().to_string() }).unwrap();
    assert_eq!(summary["selected_profiles"], Value::Null, "новий файл — свої профілі");
}

#[test]
fn read_only_session_refuses_new_edits() {
    let (s, _dir) = open(false);
    let (mut s, _root) = with_profiles(s);
    let before = plates(&s);
    let errors = [
        err_text(s.update_plates(args(json!({"add": [{}]})))),
        err_text(s.delete_plate(args(json!({"plate": 1, "objects": "delete"})))),
        err_text(s.move_to_plate(args(json!({"moves": [{"object": 1, "plate": 2}], "create_plates": true})))),
        err_text(s.duplicate_object(args(json!({"object": 1})))),
        err_text(s.delete_objects(args(json!({"objects": [{"object": 1}]})))),
        err_text(s.rename_object(args(json!({"object": 1, "name": "x"})))),
        err_text(s.set_layer_ranges(args(json!({"object": 1, "ranges": []})))),
        err_text(s.select_profiles(args(json!({"machine": "Printer A"})))),
    ];
    assert!(errors.iter().all(|e| e.contains("--allow-edit")), "{errors:?}");
    assert_eq!(plates(&s), before);
}

/// Сценарій людини: 3MF із трьох деталей → по деталі на пластину → налаштування однієї → нова
/// версія однієї деталі → решта незмінні → зберегти й прочитати знову.
#[test]
fn design_is_split_tuned_updated_and_saved() {
    let dir = tempfile::tempdir().unwrap();
    let (v1, v2, out) = (dir.path().join("v1.3mf"), dir.path().join("v2.3mf"), dir.path().join("out.3mf"));
    common::write_design(&v1, [10.0, 30.0, 4.0]);
    common::write_design(&v2, [10.0, 45.0, 4.0]);
    let mut s = Session::new(true);
    let a: AddModelArgs = args(json!({"path": v1}));
    let added = s.add_model(a.read().unwrap(), a).unwrap();
    let ids: Vec<u64> = (0..3).map(|i| added["added"][i]["object"].as_u64().unwrap()).collect();

    let moves: Vec<_> = ids.iter().zip(1..).map(|(id, plate)| json!({"object": id, "plate": plate})).collect();
    let moved = s.move_to_plate(args(json!({"moves": moves, "create_plates": true}))).unwrap();
    assert_eq!(moved["new_plates"], 2);
    s.set_overrides(args(json!({"scope": "object", "object": ids[2], "values": {"wall_loops": 6}}))).unwrap();
    s.set_layer_ranges(args(json!({"object": ids[2], "ranges": [{"min_z": 0, "max_z": 2, "values": {"sparse_infill_density": 80}}]}))).unwrap();
    let before = s.project_summary().unwrap();
    for (plate, id) in before["plates"].as_array().unwrap().iter().zip(&ids) {
        assert_eq!(plate["objects"].as_array().unwrap().len(), 1);
        assert_eq!(plate["objects"][0]["object"], *id);
    }

    let a: ReplaceModelArgs = args(json!({"path": v2, "objects": [ids[1]]}));
    s.replace_model(a.read().unwrap(), a).unwrap();
    let after = s.project_summary().unwrap();
    for plate in [0, 2] {
        assert_eq!(after["plates"][plate], before["plates"][plate]);
    }
    let bolt = &after["plates"][1]["objects"][0];
    assert_eq!(bolt["size_mm"][2], 45.0);
    assert_eq!(bolt["position"][0], before["plates"][1]["objects"][0]["position"][0]);
    assert_eq!(after["layer_ranges"][1]["ranges"][0]["max_z"], 45.0);
    assert_eq!(after["layer_ranges"][2], before["layer_ranges"][2]);

    s.save_project(SaveArgs { path: out.display().to_string() }).unwrap();
    let mut t = Session::new(false);
    let reread = t.open_project(OpenArgs { path: out.display().to_string() }).unwrap();
    for (i, plate) in reread["plates"].as_array().unwrap().iter().enumerate() {
        let (new, old) = (&plate["objects"][0], &after["plates"][i]["objects"][0]);
        assert_eq!(plate["objects"].as_array().unwrap().len(), 1);
        for key in ["name", "size_mm", "bounds_min", "plate"] {
            assert_eq!(new[key], old[key], "{key}");
        }
        assert_eq!(reread["layer_ranges"][i]["ranges"], after["layer_ranges"][i]["ranges"]);
    }
    let own = t.get_overrides(args(json!({"scope": "object"}))).unwrap();
    assert_eq!(own["objects"][0]["values"], json!({"wall_loops": "6"}));
}
