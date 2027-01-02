//! Віддалений клієнт: перелік інструментів, відсутність витоків, файли, перепідключення.
mod common;

use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, Mutex},
};

use common::relay::{Worker, accept};
use mcp::{Session, host::Host, remote, session::OpenArgs};
use serde_json::{Value, json};

fn session(dir: &Path, allow_edit: bool) -> Session {
    let root = dir.join("profiles");
    common::write_profiles(&root);
    // Профіль людини з тим, чого чату бачити не можна.
    std::fs::write(
        root.join("system/BBL/process/Secret.json"),
        r#"{"name":"Secret","type":"process","inherits":"Base","post_process":["/home/bob/run.sh"],"layer_change_gcode":"M117 SECRET"}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("system/BBL/machine/Secret Printer.json"),
        r#"{"name":"Secret Printer","type":"machine","printable_area":["0x0","256x256"],"print_host":"SECRET.lan","printhost_apikey":"SECRET"}"#,
    )
    .unwrap();
    let store = slicer::PresetStore::open_with_own_root(&root, &dir.join("own")).unwrap();
    Session::new(allow_edit).with_store(store)
}

/// Хост із відкритим проєктом, частини якого пам’ятають свої файли на диску.
fn host(dir: &Path, allow_edit: bool) -> Arc<dyn Host> {
    let path = common::write_fixture(dir);
    let mut project = project::Project::load(&path).unwrap();
    project.objects[0].volumes[0].set_source_file(&dir.join("джерело.stl"));
    project.save_3mf(&path).unwrap();
    let mut session = session(dir, allow_edit);
    session.open_project(OpenArgs { path: path.display().to_string() }).unwrap();
    Arc::new(Mutex::new(session))
}

fn names(list: &Value) -> BTreeSet<String> {
    list["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
}

fn property_names(schema: &Value, out: &mut BTreeSet<String>) {
    match schema {
        Value::Object(map) => {
            if let Some(Value::Object(properties)) = map.get("properties") {
                out.extend(properties.keys().cloned());
            }
            map.values().for_each(|v| property_names(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| property_names(v, out)),
        _ => {}
    }
}

const READ: [&str; 12] = [
    "explain_setting", "get_overrides", "get_profile", "list_engines", "list_faces", "list_profiles", "pick", "project_summary",
    "render_layers", "render_plate", "render_view", "slice_plate",
];
const EDIT: [&str; 19] = [
    "add_model", "arrange_plate", "create_upload", "delete_objects", "delete_plate", "duplicate_object",
    "lay_on_face", "move_to_plate", "new_project", "orient_plate", "redo", "rename_object", "replace_model", "select_profiles",
    "set_layer_ranges", "set_overrides", "transform_object", "undo", "update_plates",
];
/// Про такі дії Claude має перепитати.
const DESTRUCTIVE: [&str; 6] =
    ["delete_objects", "delete_plate", "select_profiles", "set_layer_ranges", "set_overrides", "undo"];

/// Перелік дослівний: новий інструмент має свідомо змінити цей тест.
#[tokio::test]
async fn the_tool_list_is_explicit() {
    let dir = tempfile::tempdir().unwrap();
    for allow_edit in [false, true] {
        let mut worker = Worker::new(host(dir.path(), allow_edit), allow_edit, dir.path()).await;
        let list = worker.rpc("tools/list", json!({})).await["result"].clone();
        // Однаковий і без дозволу редагування: claude.ai не перечитує переліку після ввімкнення.
        let mut expected: BTreeSet<String> = READ.map(str::to_owned).into();
        expected.extend(EDIT.map(str::to_owned));
        assert_eq!(names(&list), expected);
        // Те саме воркер показує, коли застосунку немає.
        assert_eq!(names(&worker.offline["tools/list"]), expected);
        assert_eq!(worker.offline["initialize"]["serverInfo"]["name"], "slicenv");
        assert!(worker.offline["server/discover"]["supportedVersions"].is_array(), "{}", worker.offline);

        common::no_cyrillic(&list);
        common::no_cyrillic(&worker.offline);
        let mut properties = BTreeSet::new();
        for tool in list["tools"].as_array().unwrap() {
            let hints = &tool["annotations"];
            assert!(hints["readOnlyHint"].is_boolean() && hints["destructiveHint"].is_boolean(), "{tool}");
            let name = tool["name"].as_str().unwrap();
            // Вимоги каталогу Claude (docs/CLAUDE-DIRECTORY.md).
            assert!(tool["title"].as_str().is_some_and(|t| !t.is_empty()) && hints["title"] == tool["title"], "{tool}");
            assert!(name.len() <= 64 && tool["description"].as_str().is_some_and(|d| !d.is_empty()), "{tool}");
            assert_eq!(hints["readOnlyHint"] == true, READ.contains(&name), "{tool}");
            assert_eq!(hints["destructiveHint"] == true, DESTRUCTIVE.contains(&name), "{tool}");
            property_names(&tool["inputSchema"], &mut properties);
        }
        for closed in ["discard_edits", "path", "url", "data_base64", "file", "engines", "printer"] {
            assert!(!properties.contains(closed), "{closed}");
        }
    }
}

#[tokio::test]
async fn local_tools_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut worker = Worker::new(host(dir.path(), true), true, dir.path()).await;
    let target = dir.path().join("out.3mf");
    for tool in ["open_project", "save_project", "gcode_stats", "compare_engines", "printer_status", "ui_state"] {
        assert!(!remote::allows(tool, true), "{tool}");
        let arguments = json!({"path": target, "plate": 1, "engines": ["orca:1", "orca:2"]});
        assert!(worker.tool(tool, arguments).await.is_err(), "{tool}");
    }
    assert!(!target.exists());
    // Без дозволу редагування — зрозуміла відмова, навіть якщо чат пам’ятає інструмент.
    let mut worker = Worker::new(host(dir.path(), false), false, dir.path()).await;
    for tool in EDIT {
        let err = worker.tool(tool, json!({"object": 1, "plate": 1, "upload_id": "x", "scope": "process"})).await.unwrap_err();
        assert!(err.contains("editing is off"), "{tool}: {err}");
    }
}

#[tokio::test]
async fn paths_and_data_are_not_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let mut worker = Worker::new(host(dir.path(), true), true, dir.path()).await;
    for (tool, arguments) in [
        ("render_view", json!({"path": path})),
        ("render_layers", json!({"path": path})),
        ("list_engines", json!({"path": path})),
        ("slice_plate", json!({"plate": 1, "engine": "orca:/bin/sh"})),
        ("slice_plate", json!({"plate": 1, "engine": "slicenv:../../x"})),
        ("slice_plate", json!({"plate": 1, "engine": path})),
        ("render_layers", json!({"plate": 1, "engine": "orca:/bin/sh"})),
        ("compare_engines", json!({"path": path, "plate": 1, "engines": ["orca:/bin/sh", "orca:/bin/sh"]})),
        ("pick", json!({"x": 1, "y": 1, "path": path})),
        ("add_model", json!({"upload_id": "x", "path": path})),
        ("add_model", json!({"upload_id": "x", "url": "https://example.com/a.stl"})),
        ("add_model", json!({"upload_id": "x", "data_base64": "AAAA"})),
        ("add_model", json!({"path": path})),
        ("add_model", json!({"upload_id": path})),
        ("replace_model", json!({"upload_id": "x", "path": path})),
        ("replace_model", json!({"upload_id": "x", "url": "https://example.com/a.stl"})),
        ("replace_model", json!({"upload_id": "x", "data_base64": "AAAA"})),
        ("replace_model", json!({"upload_id": path})),
        ("list_faces", json!({"object": 1, "path": path})),
        ("arrange_plate", json!({"plate": 1, "вигаданий": 1})),
        ("select_profiles", json!({"process": "Fine", "discard_edits": true})),
        ("update_plates", json!({"add": vec![json!({}); 37]})),
        ("set_overrides", json!({"scope": "machine", "values": {"nozzle_diameter": 0.8}})),
    ] {
        assert!(worker.tool(tool, arguments.clone()).await.is_err(), "{tool} {arguments}");
    }
}

/// Жодна відповідь не містить шляхів цієї машини, імені користувача чи доступу до принтера.
#[tokio::test]
async fn nothing_local_leaks() {
    let dir = tempfile::tempdir().unwrap();
    let mut worker = Worker::new(host(dir.path(), true), true, dir.path()).await;
    let mut seen = Vec::new();
    for (tool, arguments) in [
        ("project_summary", json!({})),
        ("list_profiles", json!({"kind": "machine"})),
        ("get_profile", json!({"kind": "process", "name": "Secret"})),
        ("get_profile", json!({"kind": "machine", "name": "Secret Printer"})),
        ("get_profile", json!({"kind": "process", "name": "немає"})),
        ("get_overrides", json!({})),
        ("explain_setting", json!({"key": "layer_height"})),
        ("list_faces", json!({"object": 1})),
        ("render_view", json!({"size": 128})),
        ("render_layers", json!({"plate": 1})),
        ("render_plate", json!({"plate": 1})),
        ("pick", json!({"x": 64, "y": 64, "size": 128})),
        ("slice_plate", json!({"plate": 1})),
        ("list_engines", json!({})),
        ("slice_plate", json!({"plate": 1, "engine": "orca:/bin/sh"})),
        ("transform_object", json!({"object": 1, "translate": [1, 0, 0]})),
        ("arrange_plate", json!({"plate": 1})),
        ("orient_plate", json!({"plate": 1})),
        ("lay_on_face", json!({"object": 1, "face": 0})),
        ("rename_object", json!({"object": 1, "name": "нова\nM104 S300"})),
        ("duplicate_object", json!({"object": 1})),
        ("update_plates", json!({"add": [{"name": "друга"}]})),
        ("move_to_plate", json!({"moves": [{"object": 2, "plate": 2}]})),
        ("set_layer_ranges", json!({"object": 2, "ranges": [{"min_z": 0, "max_z": 1, "values": {"wall_loops": 3}}]})),
        ("select_profiles", json!({"machine": "Printer A", "process": "Fine", "filament": "PLA"})),
        ("project_summary", json!({})),
        ("delete_objects", json!({"objects": [{"object": 1, "instance": 1}]})),
        ("delete_plate", json!({"plate": 2, "objects": "move", "to_plate": 1})),
        ("undo", json!({})),
        ("redo", json!({})),
        ("create_upload", json!({})),
        ("add_model", json!({"upload_id": "00"})),
        ("replace_model", json!({"upload_id": "00"})),
    ] {
        let reply = worker.rpc("tools/call", json!({"name": tool, "arguments": arguments})).await;
        seen.push((tool, reply.to_string()));
    }
    let summary = &seen[0].1;
    assert!(summary.contains("cube1") && !summary.contains("source_files"), "{summary}");
    assert!(seen[2].1.contains("layer_height"), "{}", seen[2].1);
    // Нові інструменти справді спрацювали, а не лише «нічого не витекло».
    for (tool, reply) in &seen {
        let missing = matches!(*tool, "add_model" | "replace_model" | "slice_plate" | "render_plate" | "render_layers");
        let expected_error = missing || reply.contains("no process profile");
        assert!(expected_error || reply.contains("\"isError\":false"), "{tool}: {reply}");
    }
    assert!(seen.iter().any(|(t, r)| *t == "rename_object" && r.contains("нова M104 S300")));
    let home = std::env::var("HOME").unwrap();
    for (tool, reply) in &seen {
        for secret in [dir.path().to_str().unwrap(), "джерело", "fixture.3mf", "SECRET", "run.sh", "/home/", &home] {
            assert!(!reply.contains(secret), "{tool}: {secret} у {reply}");
        }
    }
}

/// Модель читає англійською все: вдалі відповіді, помилки кожного інструмента, відмову в завантаженні.
/// Дані тесту — латиницею, тож кирилиця у відповіді — текст Slicenv.
#[tokio::test]
async fn replies_are_in_english() {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let mut local = session(dir.path(), true);
    local.open_project(OpenArgs { path: path.display().to_string() }).unwrap();
    let mut worker = Worker::new(Arc::new(Mutex::new(local)), true, dir.path()).await;
    let range = |from: u32, to: u32, values: Value| json!({"min_z": from, "max_z": to, "values": values});
    let bad = [
        ("explain_setting", json!({"key": "wall_loopz"})),
        ("explain_setting", json!({"key": "post_process"})),
        ("explain_setting", json!({"key": "wall_loops", "extra": 1})),
        ("explain_setting", json!({})),
        ("get_overrides", json!({"scope": "object", "object": 77})),
        ("get_overrides", json!({"scope": "plate", "plate": 77})),
        ("get_profile", json!({"kind": "process", "name": "Missing"})),
        ("list_faces", json!({"object": 77})),
        ("list_faces", json!({"object": 1, "instance": 9})),
        ("list_profiles", json!({"kind": "nozzle"})),
        ("pick", json!({"x": 900, "y": 1, "size": 128})),
        ("pick", json!({"x": 1, "y": 1, "plate": 77})),
        ("render_layers", json!({"plate": 1})),
        ("render_layers", json!({"layer": 1, "z_mm": 1.0})),
        ("render_plate", json!({"plate": 1})),
        ("render_plate", json!({"plate": 1, "size": 1})),
        ("render_view", json!({"size": 1})),
        ("render_view", json!({"view": "top", "azimuth_deg": 1.0})),
        ("slice_plate", json!({"plate": 1})),
        ("slice_plate", json!({"plate": 77})),
        ("arrange_plate", json!({"plate": 77})),
        ("arrange_plate", json!({"plate": 1, "spacing_mm": 5000})),
        ("arrange_plate", json!({"plate": 1, "spacing_mm": -1})),
        ("orient_plate", json!({"plate": 77})),
        ("delete_objects", json!({"objects": []})),
        ("delete_objects", json!({"objects": [{"object": 77}]})),
        ("delete_plate", json!({"plate": 1})),
        ("delete_plate", json!({"plate": 77, "objects": "delete"})),
        ("delete_plate", json!({"plate": 1, "objects": "move"})),
        ("delete_plate", json!({"plate": 1, "objects": "move", "to_plate": 1})),
        ("duplicate_object", json!({"object": 77})),
        ("duplicate_object", json!({"object": 1, "count": 0})),
        ("duplicate_object", json!({"object": 1, "count": 500})),
        ("duplicate_object", json!({"object": 1, "count": 60000})),
        ("lay_on_face", json!({"object": 1})),
        ("lay_on_face", json!({"object": 1, "face": 99})),
        ("lay_on_face", json!({"object": 1, "normal": [0, 0, 0]})),
        ("move_to_plate", json!({"moves": []})),
        ("move_to_plate", json!({"moves": [{"object": 1, "plate": 3}]})),
        ("move_to_plate", json!({"moves": [{"object": 1, "plate": 99}], "create_plates": true})),
        ("rename_object", json!({"object": 1, "name": " "})),
        ("rename_object", json!({"object": 77, "name": "x"})),
        ("select_profiles", json!({})),
        ("select_profiles", json!({"machine": "Missing"})),
        ("select_profiles", json!({"machine": "Printer A", "process": "Missing"})),
        ("set_layer_ranges", json!({"object": 1, "ranges": [range(0, 5, json!({}))]})),
        ("set_layer_ranges", json!({"object": 1, "ranges": [range(5, 1, json!({"wall_loops": 2}))]})),
        ("set_layer_ranges", json!({"object": 1, "ranges": [range(0, 5, json!({"wall_loops": 2})), range(4, 6, json!({"wall_loops": 3}))]})),
        ("set_layer_ranges", json!({"object": 1, "ranges": [range(0, 5, json!({"wall_loops": null}))]})),
        ("set_overrides", json!({"scope": "process"})),
        ("set_overrides", json!({"scope": "object", "values": {"wall_loops": 2}})),
        ("set_overrides", json!({"scope": "plate", "values": {"wall_loops": 2}, "plate": 1})),
        ("set_overrides", json!({"scope": "process", "values": {"wall_loops": "many"}})),
        ("set_overrides", json!({"scope": "process", "values": {"wall_loops": [1, 2]}})),
        ("set_overrides", json!({"scope": "process", "values": {"wall_loops": {}}})),
        ("set_overrides", json!({"scope": "filament", "values": {"wall_loops": 2}})),
        ("set_overrides", json!({"scope": "process", "values": {"sparse_infill_pattern": "x"}})),
        ("set_overrides", json!({"scope": "process", "values": {"post_process": "x"}})),
        ("set_overrides", json!({"scope": "filament", "values": {"filament_colour": "red"}})),
        ("transform_object", json!({"object": 77})),
        ("transform_object", json!({"object": 1, "scale": [0, 1, 1]})),
        ("transform_object", json!({"object": 1, "center_on_plate": true, "translate": [1, 0, 0]})),
        ("undo", json!({})),
        ("redo", json!({})),
        ("update_plates", json!({})),
        ("update_plates", json!({"add": vec![json!({}); 37]})),
        ("update_plates", json!({"update": [{"plate": 77, "name": "x"}]})),
        ("list_engines", json!({"path": "x"})),
        ("update_plates", json!({"order": [1, 1]})),
        ("update_plates", json!({"add": [{"bed_type": "Glass"}]})),
        ("add_model", json!({"upload_id": "00"})),
        ("replace_model", json!({"upload_id": "00"})),
    ];
    let mut failed = BTreeSet::new();
    for (tool, arguments) in bad {
        let reply = worker.rpc("tools/call", json!({"name": tool, "arguments": arguments})).await;
        assert!(reply.get("error").is_some() || reply["result"]["isError"] == true, "{tool} {arguments}: {reply}");
        common::no_cyrillic(&reply);
        failed.insert(tool);
    }
    let edits: Vec<_> = [
        ("transform_object", json!({"object": 1, "translate": [1, 0, 0]})),
        ("arrange_plate", json!({"plate": 1})),
        ("orient_plate", json!({"plate": 1})),
        ("set_overrides", json!({"scope": "object", "object": 1, "values": {"wall_loops": 2}})),
        ("set_layer_ranges", json!({"object": 1, "ranges": [range(500, 600, json!({"wall_loops": 2}))]})),
        ("update_plates", json!({"add": [{"name": "second"}], "update": [{"plate": 1, "locked": true}]})),
        ("update_plates", json!({"update": [{"plate": 1, "locked": false}]})),
        ("rename_object", json!({"object": 1, "name": "part"})),
        ("duplicate_object", json!({"object": 1})),
        ("move_to_plate", json!({"moves": [{"object": 2, "plate": 2}]})),
        ("lay_on_face", json!({"object": 1, "face": 0})),
        ("delete_objects", json!({"objects": [{"object": 2}]})),
        ("delete_plate", json!({"plate": 2})),
        ("create_upload", json!({})),
    ]
    .into_iter()
    // Назва кожного кроку історії: undo, can_undo і can_redo.
    .flat_map(|edit| [edit, ("project_summary", json!({})), ("undo", json!({})), ("project_summary", json!({})), ("redo", json!({}))])
    .collect();
    for (tool, arguments) in edits {
        let reply = worker.rpc("tools/call", json!({"name": tool, "arguments": arguments})).await;
        // Після `update_plates` пластину могло бути заблоковано — важить лише мова.
        common::no_cyrillic(&reply);
        assert!(reply["result"]["isError"] == false, "{tool} {arguments}: {reply}");
    }

    // Завантаження: відповідь теж читає модель.
    let key = worker.key().await;
    for (key, size, bytes) in [("0".repeat(64), None, &b"PK"[..]), (key.clone(), None, b"<html>"), (key, None, b"x")] {
        let reply = worker.upload(&key, size, bytes).await;
        assert_eq!(reply["t"], "up_fail", "{reply}");
        common::no_cyrillic(&reply);
    }
    let key = worker.key().await;
    let id = worker.upload(&key, None, &std::fs::read(&path).unwrap()).await["result"]["upload_id"].clone();
    for (tool, arguments) in [
        ("add_model", json!({"upload_id": id, "plate": 77})),
        ("add_model", json!({"upload_id": id, "count": 501})),
        ("add_model", json!({"upload_id": id, "count": 200})),
        ("add_model", json!({"upload_id": id})),
        ("replace_model", json!({"upload_id": id, "objects": []})),
        ("replace_model", json!({"upload_id": id, "objects": [77]})),
        ("replace_model", json!({"upload_id": id, "mapping": {"nothing": 1}})),
        ("replace_model", json!({"upload_id": id, "mapping": {"#1": 1}})),
        ("replace_model", json!({"upload_id": id})),
    ] {
        common::no_cyrillic(&worker.rpc("tools/call", json!({"name": tool, "arguments": arguments})).await);
    }

    // Без проєкту — помилка й там, де з проєктом її немає; без дозволу редагувати — відмова.
    for (edit, tools) in [(true, READ.to_vec()), (false, [&READ[..], &EDIT[..]].concat())] {
        let mut worker = Worker::new(Arc::new(Mutex::new(Session::new(edit))), edit, dir.path()).await;
        for tool in tools {
            let arguments = json!({"plate": 1, "object": 1, "x": 1, "y": 1, "key": "layer_height", "kind": "process", "name": "x"});
            let schema = worker.offline["tools/list"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == tool).unwrap()["inputSchema"].clone();
            let known = arguments.as_object().unwrap().iter().filter(|(k, _)| schema["properties"].get(k.as_str()).is_some());
            let arguments: Value = known.map(|(k, v)| (k.clone(), v.clone())).collect::<serde_json::Map<_, _>>().into();
            let reply = worker.rpc("tools/call", json!({"name": tool, "arguments": arguments})).await;
            if tool == "explain_setting" {
                assert_eq!(reply["result"]["isError"], false, "{reply}");
                continue;
            }
            common::no_cyrillic(&reply);
            if reply["result"]["isError"] == true {
                failed.insert(tool);
            }
        }
    }
    let all: BTreeSet<_> = READ.into_iter().chain(EDIT).collect();
    assert_eq!(all.difference(&failed).collect::<Vec<_>>(), Vec::<&&str>::new(), "інструменти без перевіреної помилки");
}

/// Те, що запускає програми, керує принтером, містить шлях або доступ: ні змінити, ні прочитати.
const CLOSED: [(&str, &str); 9] = [
    ("process", "post_process"), ("machine", "layer_change_gcode"), ("process", "filename_format"),
    ("filament", "filament_start_gcode"), ("filament", "filament_end_gcode"), ("machine", "machine_start_gcode"),
    ("machine", "print_host"), ("machine", "printhost_apikey"), ("machine", "printhost_cafile"),
];

#[tokio::test]
async fn text_settings_cannot_be_changed() {
    let dir = tempfile::tempdir().unwrap();
    let shared = host(dir.path(), true);
    let mut worker = Worker::new(shared.clone(), true, dir.path()).await;
    for (_, key) in CLOSED {
        for scope in ["process", "filament", "object", "plate"] {
            for value in [json!("touch /tmp/x"), json!(["touch /tmp/x"]), Value::Null] {
                let arguments = json!({"scope": scope, "object": 1, "plate": 1, "values": {"wall_loops": 9, key: value}});
                let err = worker.tool("set_overrides", arguments).await.unwrap_err();
                assert!(err.contains("is not available remotely"), "{key}: {err}");
            }
        }
    }
    // Відмова повна: дозволений сусід теж не змінився.
    let all = shared.call("get_overrides", Box::new(|s| s.get_overrides(Default::default()))).unwrap();
    assert!(!all.to_string().contains("wall_loops") && !all.to_string().contains("touch"), "{all}");
    let changed = worker.tool("set_overrides", json!({"scope": "process", "values": {"wall_loops": 4}})).await.unwrap();
    assert_eq!(changed["values"]["wall_loops"], "4");
}

/// Рядок, який стартовий G-code підставляє дослівно, з переведенням рядка дає команду принтеру.
#[tokio::test]
async fn text_values_cannot_carry_gcode() {
    let dir = tempfile::tempdir().unwrap();
    let shared = host(dir.path(), true);
    let mut worker = Worker::new(shared.clone(), true, dir.path()).await;
    for (key, value) in [
        ("filament_type", "PLA\nM104 S300\n;"), ("filament_type", "PLA"), ("filament_vendor", "x"),
        ("printer_model", "x"), ("printer_variant", "0.4"), ("filament_colour", "#FF8800\nM104 S300"),
        ("filament_colour", "red"), ("nozzle_temperature", "220\nM104 S300"),
    ] {
        for value in [json!(value), json!([value])] {
            let arguments = json!({"scope": "filament", "values": {key: value}});
            assert!(worker.tool("set_overrides", arguments).await.is_err(), "{key}={value}");
        }
    }
    let ranges = |values: Value| json!({"object": 1, "ranges": [{"min_z": 0, "max_z": 5, "values": values}]});
    for values in [
        json!({"wall_loops": 3, "post_process": "x"}), json!({"filament_type": "PLA"}), json!({"layer_change_gcode": "M104"}),
        json!({"wall_loops": "3\nM104 S300"}), json!({"вигаданий": 1}),
    ] {
        assert!(worker.tool("set_layer_ranges", ranges(values.clone())).await.is_err(), "{values}");
    }
    let colour = json!({"scope": "filament", "values": {"filament_colour": "#FF8800"}});
    assert_eq!(worker.tool("set_overrides", colour).await.unwrap()["values"]["filament_colour"], json!(["#FF8800"]));
    let set = worker.tool("set_layer_ranges", ranges(json!({"wall_loops": 3, "extruder": 1}))).await.unwrap();
    assert_eq!(set["ranges"][0]["values"]["wall_loops"], "3");
    // Діапазон, у якому людина задала недоступне чатові, чат не стирає.
    {
        shared.call("get_overrides", Box::new(|s| {
            let mut p = s.project().unwrap().clone();
            let mut ranges: Vec<_> = p.object_layer_ranges(1).unwrap().into_iter().cloned().collect();
            ranges[0].config.insert("post_process".into(), "SECRET".into());
            p.replace_layer_ranges(1, ranges)?;
            *s = Session::from_project(p, Default::default(), false, true);
            Ok(Value::Null)
        })).unwrap();
    }
    let err = worker.tool("set_layer_ranges", json!({"object": 1, "ranges": []})).await.unwrap_err();
    assert!(err.contains("the user set") && !err.contains("SECRET"), "{err}");
}

/// Вибір профілю не відкидає правок людини, а порада не веде до недоступного аргументу.
#[tokio::test]
async fn profiles_change_only_without_unsaved_edits() {
    let dir = tempfile::tempdir().unwrap();
    let shared = host(dir.path(), true);
    let mut worker = Worker::new(shared.clone(), true, dir.path()).await;
    let selected = worker.tool("select_profiles", json!({"machine": "Printer A", "process": "Fine"})).await.unwrap();
    assert_eq!(selected["selected"]["process"], "Fine");
    let edit = serde_json::from_value(json!({"scope": "process", "values": {"wall_loops": 7}})).unwrap();
    shared.call("set_overrides", Box::new(|s| s.set_overrides(edit))).unwrap();
    let err = worker.tool("select_profiles", json!({"process": "Secret"})).await.unwrap_err();
    assert!(err.contains("process.wall_loops") && err.contains("the user has to") && !err.contains("discard_edits"), "{err}");
    let kept = shared.call("get_overrides", Box::new(|s| s.get_overrides(Default::default()))).unwrap();
    assert_eq!(kept["process"]["wall_loops"], "7");
}

/// Мета людини: три деталі → три пластини одним викликом → параметри однієї → заміна однієї.
#[tokio::test]
async fn three_parts_go_to_three_plates_and_one_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let foreign = tempfile::tempdir().unwrap();
    let design = foreign.path().join("design.3mf");
    common::write_design(&design, [10.0, 30.0, 4.0]);
    let shared = Arc::new(Mutex::new(session(dir.path(), true)));
    let mut worker = Worker::new(shared, true, dir.path()).await;
    let key = worker.key().await;
    let upload = worker.upload(&key, None, &std::fs::read(&design).unwrap()).await["result"]["upload_id"].clone();
    let added = worker.tool("add_model", json!({"upload_id": upload})).await.unwrap();
    let ids: Vec<u64> = (0..3).map(|i| added["added"][i]["object"].as_u64().unwrap()).collect();

    let moves: Vec<_> = ids.iter().zip(1..).map(|(id, plate)| json!({"object": id, "plate": plate})).collect();
    let moved = worker.tool("move_to_plate", json!({"moves": moves, "create_plates": true})).await.unwrap();
    assert_eq!(moved["new_plates"], 2, "{moved}");
    let tune = json!({"scope": "object", "object": ids[1], "values": {"wall_loops": 6}});
    worker.tool("set_overrides", tune).await.unwrap();
    let before = worker.tool("project_summary", json!({})).await.unwrap();

    let key = worker.key().await;
    let part = worker.upload(&key, None, obj_box([20.0, 20.0, 45.0]).as_bytes()).await["result"]["upload_id"].clone();
    let replaced = worker.tool("replace_model", json!({"upload_id": part, "objects": [ids[1]]})).await.unwrap();
    assert_eq!(replaced["replaced"][0]["instances"][0]["size_mm"][2], 45.0, "{replaced}");
    let after = worker.tool("project_summary", json!({})).await.unwrap();
    for (i, id) in ids.iter().enumerate() {
        let (old, new) = (&before["plates"][i]["objects"], &after["plates"][i]["objects"]);
        assert_eq!((new.as_array().unwrap().len(), new[0]["object"].as_u64()), (1, Some(*id)), "{after}");
        assert_eq!(i == 1, old != new, "змінилася лише друга деталь");
    }
    let own = worker.tool("get_overrides", json!({"scope": "object", "object": ids[1]})).await.unwrap();
    assert_eq!(own["values"]["wall_loops"], "6");
}

#[tokio::test]
async fn text_settings_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let mut project = project::Project::load(&path).unwrap();
    for (_, key) in CLOSED {
        project.objects[0].config.insert(key.into(), "SECRET".into());
    }
    project.objects[0].config.insert("wall_loops".into(), "5".into());
    let overrides: std::collections::BTreeMap<_, _> = ["process", "filament", "machine"]
        .map(|scope| {
            let values = CLOSED.iter().filter(|(s, _)| *s == scope);
            (scope, values.map(|(_, key)| (key.to_string(), json!("SECRET"))).collect::<serde_json::Map<_, _>>())
        })
        .into();
    let mut session = Session::from_project(project, path, false, true);
    for (scope, values) in overrides {
        let args = serde_json::from_value(json!({"scope": scope, "values": values})).unwrap();
        session.set_overrides(args).unwrap();
    }
    let shared = Arc::new(Mutex::new(session));
    let local = shared.lock().unwrap().get_overrides(Default::default()).unwrap().to_string();
    assert!(local.contains("post_process") && local.contains("printhost_apikey"), "локально їх видно: {local}");

    let mut worker = Worker::new(shared.clone(), true, dir.path()).await;
    let all = worker.tool("get_overrides", json!({})).await.unwrap().to_string();
    assert!(all.contains("wall_loops"), "{all}");
    let mut replies = vec![all];
    for scope in ["process", "filament", "machine", "object", "plate"] {
        replies.push(worker.tool("get_overrides", json!({"scope": scope})).await.unwrap().to_string());
    }
    replies.push(worker.tool("project_summary", json!({})).await.unwrap().to_string());
    replies.push(worker.tool("set_overrides", json!({"scope": "object", "object": 1, "values": {"wall_loops": 6}})).await.unwrap().to_string());
    for reply in &replies {
        assert!(!reply.contains("SECRET"), "{reply}");
        for (_, key) in CLOSED {
            assert!(!reply.contains(key), "{key}: {reply}");
        }
    }
    // `clear` скидає видиме, а приховане лишає: інакше чат змінював би те, чого не бачить.
    for scope in ["process", "filament", "object"] {
        let out = worker.tool("set_overrides", json!({"scope": scope, "object": 1, "clear": true})).await.unwrap();
        assert!(!out.to_string().contains("wall_loops"), "{out}");
    }
    let kept = shared.lock().unwrap().get_overrides(Default::default()).unwrap();
    assert_eq!(kept["process"]["post_process"], json!(["SECRET"]), "{kept}");
    assert_eq!(kept["objects"][0]["values"]["post_process"], "SECRET", "{kept}");
    assert!(!kept.to_string().contains("wall_loops"), "{kept}");
    for (kind, key) in CLOSED {
        let err = worker.tool("get_profile", json!({"kind": kind, "name": "Base", "keys": [key]})).await.unwrap_err();
        assert!(err.contains("is not available remotely"), "{key}: {err}");
    }
}

fn obj_box([x, y, z]: [f64; 3]) -> String {
    let mut out = String::new();
    for i in 0..8 {
        let side = |bit: u32, size: f64| if i >> bit & 1 == 1 { size } else { 0.0 };
        out += &format!("v {} {} {}\n", side(0, x), side(1, y), side(2, z));
    }
    for quad in ["1 3 4 2", "5 6 8 7", "1 2 6 5", "3 7 8 4", "1 5 7 3", "2 4 8 6"] {
        out += &format!("f {quad}\n");
    }
    out
}

/// Змінити одну деталь: нова версія стає на місце старої, решта не рухається.
#[tokio::test]
async fn one_part_is_replaced_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let mut project = project::Project::load(&path).unwrap();
    project.objects[0].config.insert("post_process".into(), "SECRET".into());
    project.objects[0].config.insert("wall_loops".into(), "5".into());
    let object = project.objects[0].id;
    let before = project.instance_bounds(project::InstanceRef { object, instance: 0 }).unwrap().unwrap();
    let shared = Arc::new(Mutex::new(Session::from_project(project, path, false, true)));
    let mut worker = Worker::new(shared.clone(), true, dir.path()).await;
    let summary = worker.tool("project_summary", json!({})).await.unwrap();

    let key = worker.key().await;
    let done = worker.upload(&key, None, obj_box([12.0, 8.0, 30.0]).as_bytes()).await;
    let id = done["result"]["upload_id"].as_str().unwrap().to_owned();
    // Файл прив’язано лише до `objects`; без пари за назвою вистачає одного об’єкта.
    let out = worker.tool("replace_model", json!({"upload_id": id, "objects": [object]})).await.unwrap();
    let replaced = out["replaced"].as_array().unwrap();
    assert_eq!((replaced.len(), &replaced[0]["object"], out["added"].as_array().unwrap().len()), (1, &json!(object), 0), "{out}");
    assert_eq!(replaced[0]["instances"][0]["size_mm"], json!([12.0, 8.0, 30.0]), "{out}");
    for secret in ["SECRET", "post_process", "source_files", dir.path().to_str().unwrap()] {
        assert!(!out.to_string().contains(secret), "{secret}: {out}");
    }

    let after = worker.tool("project_summary", json!({})).await.unwrap();
    let others = |v: &Value| -> Vec<Value> {
        let plates = v["plates"].as_array().unwrap().iter();
        plates.flat_map(|p| p["objects"].as_array().unwrap().clone()).filter(|o| o["object"] != object).collect()
    };
    assert_eq!(others(&summary), others(&after));
    {
        let session = shared.lock().unwrap();
        let project = session.project().unwrap();
        let bounds = project.instance_bounds(project::InstanceRef { object, instance: 0 }).unwrap().unwrap();
        let shift = ((bounds.min + bounds.max) / 2.0 - (before.min + before.max) / 2.0).truncate().length();
        assert!(shift < 0.01, "деталь зсунулася на {shift}");
        let config = &project.object(object).unwrap().config;
        // Налаштування людини лишилися, зокрема ті, яких чат не бачить.
        assert_eq!(config.get("wall_loops").map(String::as_str), Some("5"));
        assert_eq!(config.get("post_process").map(String::as_str), Some("SECRET"));
    }
    worker.tool("undo", json!({})).await.unwrap();
    let undone = worker.tool("project_summary", json!({})).await.unwrap();
    assert_eq!(undone["plates"], summary["plates"]);

    // Той самий файл через mapping.
    let mapping = json!({"upload_id": id, "mapping": {"#1": object}});
    assert_eq!(worker.tool("replace_model", mapping).await.unwrap()["replaced"][0]["object"], object);
    assert!(worker.tool("replace_model", json!({"upload_id": id, "objects": [9999]})).await.is_err());
}

#[tokio::test]
async fn an_uploaded_model_reaches_the_project() {
    let dir = tempfile::tempdir().unwrap();
    // Чужий 3MF із тим, чого віддалений клієнт сам задати не може.
    let foreign = tempfile::tempdir().unwrap();
    let path = common::write_fixture(foreign.path());
    let mut project = project::Project::load(&path).unwrap();
    let config = &mut project.objects[0].config;
    config.insert("post_process".into(), "touch /tmp/x".into());
    config.insert("wall_loops".into(), "5".into());
    config.insert("top_shell_layers".into(), "5\nM104 S300".into());
    config.insert("filament_type".into(), "PLA\nM104 S300".into());
    project.objects[0].volumes[0].set_source_file(Path::new("/etc/passwd"));
    project.save_3mf(&path).unwrap();
    let bytes = std::fs::read(&path).unwrap();

    let shared = Arc::new(Mutex::new(session(dir.path(), true)));
    let mut worker = Worker::new(shared.clone(), true, dir.path()).await;
    let upload = worker.tool("create_upload", json!({})).await.unwrap();
    let url = upload["url"].as_str().unwrap();
    let key = url.rsplit('/').next().unwrap().to_owned();
    assert_eq!((upload["expires_in_s"].as_u64(), key.len()), (Some(600), 64));
    assert!(url.starts_with("http://127.0.0.1:") && upload["curl"].as_str().unwrap().contains(url));

    let done = worker.upload(&key, Some(bytes.len() as u64), &bytes).await;
    assert_eq!(done["result"]["format"], "3mf", "{done}");
    let id = done["result"]["upload_id"].as_str().unwrap().to_owned();
    // Адреса одноразова.
    assert_eq!(worker.upload(&key, None, &bytes).await["t"], "up_fail");

    let added = worker.tool("add_model", json!({"upload_id": id})).await.unwrap();
    assert_eq!(added["added"].as_array().unwrap().len(), 2, "{added}");
    assert_eq!(added["new_project"], true);
    // Відкинуте названо, але без значень.
    let warnings = added["warnings"].to_string();
    for key in ["post_process", "top_shell_layers", "filament_type"] {
        assert!(warnings.contains(key), "{key}: {warnings}");
    }
    assert!(!warnings.contains("wall_loops") && !warnings.contains("M104"), "{warnings}");
    let view = worker.rpc("tools/call", json!({"name": "render_view", "arguments": {}})).await;
    assert_eq!(view["result"]["content"][0]["type"], "image");
    assert!(view.to_string().len() < 150_000 + 5_000);

    let session = shared.lock().unwrap();
    let object = &session.project().unwrap().objects[0];
    assert_eq!(object.config.get("wall_loops").map(String::as_str), Some("5"));
    for key in ["post_process", "top_shell_layers", "filament_type"] {
        assert!(!object.config.contains_key(key), "{key}");
    }
    assert!(object.volumes[0].source_file().is_none());
}

#[tokio::test]
async fn oversized_and_wrong_files_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut worker = Worker::new(host(dir.path(), true), true, dir.path()).await;
    const MAX: usize = 30 * 1024 * 1024;
    let key = worker.key().await;
    assert_eq!(worker.upload(&key, Some(MAX as u64 + 1), &[]).await["t"], "up_fail");
    // Розмір не заявлено: межа діє й на льоту.
    let key = worker.key().await;
    let reply = worker.upload(&key, None, &vec![0; MAX + 1]).await;
    assert_eq!((reply["t"].as_str(), reply["status"].as_u64()), (Some("up_fail"), Some(413)));
    let key = worker.key().await;
    assert_eq!(worker.upload(&key, None, b"<html>").await["status"], 422);
    // Стиснене до мегабайта, а розпаковане — понад бюджет завантаження (512 МБ).
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("3D/3dmodel.model", zip::write::SimpleFileOptions::default()).unwrap();
    let zeros = vec![0u8; 1 << 20];
    for _ in 0..513 {
        std::io::Write::write_all(&mut zip, &zeros).unwrap();
    }
    let bomb = zip.finish().unwrap().into_inner();
    let key = worker.key().await;
    let id = worker.upload(&key, None, &bomb).await["result"]["upload_id"].clone();
    let err = worker.tool("add_model", json!({"upload_id": id})).await.unwrap_err();
    assert!(err.contains("zip bomb"), "{err}");
    assert_eq!(worker.upload(&"0".repeat(64), None, b"PK").await["t"], "up_fail");
}

#[tokio::test]
async fn reconnects_with_the_token_hash_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut worker = Worker::new(host(dir.path(), false), false, dir.path()).await;
    let sent = format!("{:?}", worker.headers);
    assert!(!sent.contains(&worker.credentials.client_token), "воркер отримує лише хеш токена");
    assert_eq!(worker.headers["x-slicenv-client-hash"].len(), 64);
    // Обрив без Close: застосунок сам повертається.
    let (socket, headers) = {
        drop(std::mem::replace(&mut worker.socket, dummy().await));
        accept(&worker.listener).await
    };
    assert_eq!(headers["authorization"], worker.headers["authorization"]);
    worker.socket = socket;
    worker.hello().await;
    assert!(worker.tool("project_summary", json!({})).await.is_ok());
    // Замінило інше вікно — не перепідключатися по колу.
    let close = tokio_tungstenite::tungstenite::protocol::CloseFrame { code: 4001.into(), reason: "".into() };
    worker.socket.close(Some(close)).await.unwrap();
    for _ in 0..50 {
        if let mcp::relay::State::Stopped(error) = worker.link.state() {
            return assert!(error.contains("інше вікно"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("застосунок не зупинився: {:?}", worker.link.state());
}

/// Сокет-заглушка, щоб забрати справжній із `Worker`.
async fn dummy() -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    tokio_tungstenite::WebSocketStream::from_raw_socket(
        client,
        tokio_tungstenite::tungstenite::protocol::Role::Client,
        None,
    )
    .await
}

/// Без відкритого проєкту чат або створює його сам, або чує, що саме має ввімкнути людина.
#[tokio::test]
async fn a_chat_can_start_a_project() {
    let dir = tempfile::tempdir().unwrap();
    let empty = |edit| -> Arc<dyn Host> { Arc::new(Mutex::new(Session::new(edit))) };
    let mut worker = Worker::new(empty(true), true, dir.path()).await;
    let err = worker.tool("project_summary", json!({})).await.unwrap_err();
    assert!(err.contains("create_upload"), "{err}");
    let created = worker.tool("new_project", json!({})).await.unwrap();
    assert_eq!(created["plates"][0]["objects"], json!([]), "{created}");
    assert!(created.get("path").is_none(), "{created}");
    worker.tool("project_summary", json!({})).await.unwrap();

    let mut worker = Worker::new(empty(false), false, dir.path()).await;
    for (tool, arguments) in [("project_summary", json!({})), ("render_view", json!({})), ("get_overrides", json!({}))] {
        let err = worker.tool(tool, arguments).await.unwrap_err();
        assert!(err.contains("editing from the chat is off") && err.contains("Allow editing from the chat"), "{tool}: {err}");
    }
}

/// Спільний сервер: без підтвердження людини запит не виконується, навіть якщо сервер його пропустив.
#[tokio::test]
async fn the_shared_server_reaches_only_confirmed_chats() {
    use mcp::{
        oauth::{Account, Answer, Code},
        relay::{Address, start_shared},
    };
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = Address::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
    let account = Arc::new(Account::open(&dir.path().join("mcp-claude.json"), &address).unwrap());
    let link = start_shared(address, account.clone(), host(dir.path(), true), &dir.path().join("u"), || {}).unwrap();
    let (socket, headers) = accept(&listener).await;
    assert_eq!(headers["x-slicenv-mode"], "oauth");
    let credentials = mcp::relay::Credentials::load_or_create(&dir.path().join("own"), &Address::parse("wss://x.example").unwrap()).unwrap();
    let mut worker = Worker::shared(listener, socket, headers, credentials, link).await;

    assert!(account.request_code().unwrap());
    let hash = worker.frame().await["hash"].clone();
    worker.send(json!({"t": "code", "hash": hash, "expires_in": 300})).await;
    wait(|| matches!(account.code(), Some(Code::Ready { .. }))).await;
    worker.send(json!({"t": "auth_request", "id": "r1", "client": "Claude", "host": "claude.ai", "redirect": "claude.ai",
        "country": "UA", "number": 42, "expires_in": 300})).await;
    wait(|| account.request().is_some_and(|r| r.number == 42)).await;
    assert_eq!(account.code(), None, "код уже використано");

    let call = |grant: Value| json!({"t": "req", "id": 9, "session": "", "headers": {}, "grant": grant,
        "body": json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}).to_string()});
    // Доки людина не відповіла — і для вигаданого чи відсутнього дозволу — відмова.
    for grant in [json!("0123"), Value::Null] {
        worker.send(call(grant)).await;
        assert_eq!(worker.frame().await["t"], "ack");
        assert_eq!(worker.frame().await["status"], 403);
        assert_eq!(worker.frame().await["t"], "end");
    }
    account.answer("r1", Answer::View).unwrap();
    let grant = worker.frame().await["grant"].clone();
    worker.send(json!({"t": "grants", "ids": [grant]})).await;
    worker.send(call(grant.clone())).await;
    assert_eq!(worker.frame().await["t"], "ack");
    assert_eq!(names(&worker.finish(9).await[0]["result"]).len(), READ.len() + EDIT.len());
    assert_eq!(account.grants()[0].host, "claude.ai");

    // Право редагувати — саме цього дозволу й діє з наступного виклику; читати можна завжди.
    let tool = |name: &str| json!({"t": "req", "id": 9, "session": "", "headers": {}, "grant": grant,
        "body": json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": {}}}).to_string()});
    for (edit, name, refused) in [(false, "new_project", true), (false, "project_summary", false), (true, "new_project", false), (false, "new_project", true)] {
        account.set_edit(grant.as_str().unwrap(), edit).unwrap();
        worker.send(tool(name)).await;
        assert_eq!(worker.frame().await["t"], "ack");
        let reply = worker.finish(9).await.pop().unwrap()["result"].take();
        assert_eq!(reply["isError"] == true, refused, "{edit} {name}: {reply}");
        assert_eq!(reply.to_string().contains("Allow editing from the chat"), refused);
    }

    account.disconnect(grant.as_str().unwrap()).unwrap();
    assert_eq!(worker.frame().await, json!({"t": "revoke", "ids": [grant]}));
    worker.send(call(grant)).await;
    worker.frame().await;
    assert_eq!(worker.frame().await["status"], 403);
}

/// Кілька комп’ютерів: застосунок каже про себе в `hello`, питає людину й підписує результати.
#[tokio::test]
async fn a_joined_computer_signs_its_results() {
    use mcp::{
        oauth::{Account, Answer},
        relay::{Address, start_shared},
    };
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = Address::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
    let account = Arc::new(Account::open(&dir.path().join("mcp-claude.json"), &address).unwrap());
    account.set_name("Майстерня").unwrap();
    let link = start_shared(address, account.clone(), host(dir.path(), true), &dir.path().join("u"), || {}).unwrap();
    let (mut socket, headers) = accept(&listener).await;
    use futures_util::StreamExt as _;
    let hello: Value = serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!((&hello["computers"], &hello["name"]), (&json!(true), &json!("Майстерня")));
    // Ці слова воркер каже кожному чатові, зокрема й тому, якому дозволено лише дивитися.
    for method in ["initialize", "server/discover"] {
        let text = hello["offline"][method]["instructions"].as_str().unwrap();
        assert!(text.contains("may have allowed only viewing") && text.contains("To send a model: create_upload"), "{method}: {text}");
    }
    let credentials = mcp::relay::Credentials::load_or_create(&dir.path().join("own"), &Address::parse("wss://x.example").unwrap()).unwrap();
    let mut worker = Worker::after_hello(listener, socket, headers, credentials, link);

    worker.send(json!({"t": "join_request", "id": "j", "name": "Linux", "number": 17, "expires_in": 300})).await;
    wait(|| account.request().is_some_and(|r| r.computer.as_deref() == Some("Linux") && r.number == 17)).await;
    account.answer("j", Answer::View).unwrap();
    let reply = worker.frame().await;
    let grant = reply["grant"].clone();
    assert_eq!(reply, json!({"t": "join_reply", "id": "j", "grant": grant}));
    worker.send(json!({"t": "grants", "ids": [grant]})).await;
    worker.send(json!({"t": "computers", "name": "Майстерня 2", "members": [{"device": "d", "name": "Mac", "online": null, "bonds": ["b"]}],
        "homes": [{"grant": grant, "name": "Linux 2", "label": "Майстерня 3"}]})).await;
    wait(|| account.grants().iter().any(|g| g.via.as_deref() == Some("Linux 2")) && account.computers().len() == 1).await;
    assert_eq!((account.label().as_str(), account.grants()[0].label.as_deref()), ("Майстерня 2", Some("Майстерня 3")));
    assert_eq!(account.computers()[0].online, None);

    let call = |name: &str, computer: Value| json!({"t": "req", "id": 9, "session": "", "headers": {}, "grant": grant, "computer": computer,
        "body": json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": {}}}).to_string()});
    for (name, computer, signed) in [
        ("project_summary", json!("Linux \"2\""), true), ("new_project", json!("Linux \"2\""), true), ("project_summary", Value::Null, false),
    ] {
        worker.send(call(name, computer)).await;
        assert_eq!(worker.frame().await["t"], "ack");
        let reply = worker.finish(9).await.pop().unwrap();
        let last = reply["result"]["content"].as_array().unwrap().last().unwrap()["text"].as_str().unwrap().to_owned();
        assert_eq!(last == r#"Computer: "Linux \"2\"""#, signed, "{reply}");
    }
}

/// Вхід через Google у кадрах: застосунок каже, що вміє його, і розуміє кожну відповідь сервера.
#[tokio::test]
async fn the_account_frames_reach_the_account() {
    use futures_util::StreamExt as _;
    use mcp::{
        oauth::{Account, Act, Answer, Place, Problem, Step, Words},
        relay::{Address, State, start_shared},
    };
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = Address::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
    let account = Arc::new(Account::open(&dir.path().join("mcp-claude.json"), &address).unwrap());
    let link = start_shared(address, account.clone(), host(dir.path(), true), &dir.path().join("u"), || {}).unwrap();
    let (mut socket, headers) = accept(&listener).await;
    let hello: Value = serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(hello["account"], true);
    let credentials = mcp::relay::Credentials::load_or_create(&dir.path().join("own"), &Address::parse("wss://x.example").unwrap()).unwrap();
    let mut worker = Worker::after_hello(listener, socket, headers, credentials, link);
    // Сервер без входу мовчить, а кадр новішого сервера зв’язку не рве.
    worker.send(json!({"t": "grants", "ids": []})).await;
    worker.send(json!({"t": "account_of_the_future", "x": 1})).await;
    assert!(!account.account_view().available);

    worker.send(json!({"t": "account", "signed_in": false, "computers": null})).await;
    wait(|| account.account_view().available).await;
    assert!(account.sign_in(Words::default()).unwrap());
    let begin = worker.frame().await;
    let login = "0123456789abcdef0123456789abcdef_0123456789abcdef0123456789abcdef";
    worker.send(json!({"t": "account_login", "state": begin["state"], "login": login, "expires_in": 300})).await;
    wait(|| matches!(account.account_view().step, Some(Step::Browser { .. }))).await;
    let link = account.take_link().unwrap();
    assert!(link.starts_with("http://127.0.0.1:") && link.ends_with(&format!("/account/start?login={login}")), "{link}");
    let back = format!("http://127.0.0.1:{}/account?state={}&code={}", begin["port"], begin["state"].as_str().unwrap(), "ab".repeat(32));
    assert_eq!(reqwest::get(back).await.unwrap().status(), 200);
    assert_eq!(worker.frame().await["t"], "account_finish");
    worker.send(json!({"t": "account", "signed_in": true, "computers": null})).await;
    assert_eq!(worker.frame().await, json!({"t": "account_list"}));
    worker.send(json!({"t": "account", "signed_in": true, "computers": [
        {"device": "d", "name": "Linux", "logins": [{"id": "l", "client": "Claude", "host": "claude.ai", "state": "free"},
            {"id": "m", "client": "Claude", "host": "claude.ai", "state": "new-state"}]},
        {"device": "e", "name": "Mac", "logins": null}]})).await;
    wait(|| account.account_view().computers.is_some_and(|c| c.len() == 2)).await;
    let computers = account.account_view().computers.unwrap();
    assert_eq!(computers[0].logins.as_ref().unwrap()[1].state, Place::Unknown);
    assert_eq!(computers[1].logins, None);
    assert!(account.add_here("d", "l", Answer::Edit).unwrap());
    let grant = worker.frame().await["grant"].clone();
    worker.send(json!({"t": "grants", "ids": [grant]})).await;
    worker.send(json!({"t": "account_added", "grant": grant, "why": null})).await;
    assert_eq!(worker.frame().await, json!({"t": "account_list"}));
    assert_eq!(account.take_added().as_deref(), Some("Linux"));
    assert!(account.grants()[0].edit);
    worker.send(json!({"t": "account_failed", "act": "list", "why": "failed"})).await;
    wait(|| account.account_view().problem == Some((Act::List, Problem::Failed))).await;
    worker.send(json!({"t": "account_changed"})).await;
    assert_eq!(worker.frame().await, json!({"t": "account_list"}));
    assert_eq!(worker.link.state(), State::Connected);
}

/// Вимкнений чи вичерпаний спільний сервер називає причину, а застосунок не стукає щохвилини.
#[tokio::test]
async fn the_shared_server_explains_a_refusal() {
    use mcp::{oauth::Account, relay::{Address, State, start_shared}};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    for (reason, words) in [("paused", "тимчасово вимкнено"), ("busy", "вичерпав денну межу"), ("device-limit", "денну межу")] {
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = Address::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
        let account = Arc::new(Account::open(&dir.path().join("a"), &address).unwrap());
        let link = start_shared(address, account, host(dir.path(), false), &dir.path().join("u"), || {}).unwrap();
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = stream.read(&mut [0; 4096]).await.unwrap();
        let reply = format!("HTTP/1.1 503 X\r\nx-slicenv-reason: {reason}\r\ncontent-length: 0\r\n\r\n");
        stream.write_all(reply.as_bytes()).await.unwrap();
        wait(|| matches!(link.state(), State::Retrying { .. })).await;
        let State::Retrying { error, after, refused: true } = link.state() else { unreachable!() };
        assert!(error.contains(words) && after.as_secs() > 400, "{error} {after:?}");
    }
}

async fn wait(done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("не дочекались");
}
