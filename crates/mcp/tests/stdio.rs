//! End-to-end: справжній процес `slicenv-mcp` по stdio — initialize → tools/list → tools/call.
mod common;

use std::{
    io::{BufRead as _, BufReader, Write as _},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, channel},
    time::Duration,
};

use serde_json::{Value, json};

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next: u64,
}

impl Client {
    fn start(args: &[&str], env: &[(&str, &str)]) -> Self {
        Self::start_with(args, env, &[])
    }

    fn start_with(args: &[&str], env: &[(&str, &str)], remove: &[&str]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_slicenv-mcp"));
        for key in remove {
            command.env_remove(key);
        }
        let mut child = command
            .args(args)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
        let mut c = Self {
            child,
            stdin,
            lines,
            next: 0,
        };
        let init = c.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        assert_eq!(init["result"]["serverInfo"]["name"], "slicenv");
        c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        c
    }

    /// Без змінних, якими можна вказати рушій чи профілі напряму: так видно, що сервер сам
    /// знаходить рушій.
    fn start_clean(args: &[&str], env: &[(&str, &str)]) -> Self {
        Self::start_with(args, env, &["BAMBU_STUDIO", "ORCA_SLICER", "SLICENV_PROFILE_ROOT", "ORCA_PROFILE_ROOT"])
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(60))
                .expect("сервер мовчить");
            // Кожен рядок stdout — валідний JSON-RPC; сторонній вивід зіпсував би протокол.
            let message: Value =
                serde_json::from_str(&line).unwrap_or_else(|e| panic!("не JSON: {line:?}: {e}"));
            if message["id"] == id {
                return message;
            }
        }
    }

    fn tool_names(&mut self) -> Vec<String> {
        let list = self.request("tools/list", json!({}));
        let mut names: Vec<String> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name": tool, "arguments": arguments}))
    }

    /// `tools/call` з `progressToken`; повертає id запиту, відповідь читає [`Self::collect`].
    fn call_with_progress(&mut self, tool: &str, arguments: Value) -> u64 {
        self.next += 1;
        let id = self.next;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
            "name": tool, "arguments": arguments, "_meta": {"progressToken": format!("p{id}")}
        }}));
        id
    }

    /// Повідомлення до відповіді на `id`; `on_progress` бачить кожен `notifications/progress`.
    fn collect(&mut self, id: u64, mut on_progress: impl FnMut(&mut Self, &Value)) -> (Value, Vec<Value>) {
        let mut progress = Vec::new();
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(60)).expect("сервер мовчить");
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["method"] == "notifications/progress" {
                assert_eq!(message["params"]["progressToken"], format!("p{id}"));
                on_progress(self, &message["params"]);
                progress.push(message["params"].clone());
            } else if message["id"] == id {
                return (message, progress);
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Так запускає програми перевірка winget: без аргументів і без клієнта.
#[test]
fn closed_stdin_before_initialize_is_a_clean_exit() {
    let status = Command::new(env!("CARGO_BIN_EXE_slicenv-mcp"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}

#[test]
fn read_only_server_lists_only_read_tools_and_summarizes_a_project() {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let mut c = Client::start(&[], &[]);

    let names = c.tool_names();
    for read in [
        "open_project",
        "project_summary",
        "list_profiles",
        "get_profile",
        "explain_setting",
        "gcode_stats",
        "list_engines",
        "slice_plate",
        "compare_engines",
        "printer_status",
        "get_overrides",
        "render_plate",
        "render_view",
        "pick",
        "list_faces",
    ] {
        assert!(names.contains(&read.to_owned()), "немає {read}: {names:?}");
    }
    for edit in [
        "new_project",
        "add_model",
        "replace_model",
        "update_plates",
        "delete_plate",
        "move_to_plate",
        "duplicate_object",
        "delete_objects",
        "rename_object",
        "set_layer_ranges",
        "select_profiles",
        "transform_object",
        "arrange_plate",
        "set_overrides",
        "lay_on_face",
        "undo",
        "redo",
        "save_project",
        // Без вікна стану UI немає.
        "ui_state",
    ] {
        assert!(
            !names.contains(&edit.to_owned()),
            "{edit} має бути відсутній без --allow-edit"
        );
    }

    let reply = c.call("project_summary", json!({}));
    assert_eq!(
        reply["result"]["isError"], true,
        "до open_project проєкту немає"
    );

    c.call("open_project", json!({"path": path}));
    let reply = c.call("project_summary", json!({}));
    assert_eq!(reply["result"]["isError"], false);
    let plates = &reply["result"]["structuredContent"]["plates"];
    assert_eq!(plates[0]["objects"].as_array().unwrap().len(), 2);
    assert_eq!(
        plates[0]["objects"][0]["size_mm"],
        json!([20.0, 20.0, 20.0])
    );

    // render_plate у stdio немає чим малювати: зрозуміла помилка, а не збій.
    let reply = c.call("render_plate", json!({"plate": 1}));
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("only in the Slicenv app"), "{text}");

    // render_view же рендерить на CPU сам: image-контент і камера кадру.
    let reply = c.call(
        "render_view",
        json!({"plate": 1, "view": "top", "size": 128}),
    );
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert_eq!(reply["result"]["content"][0]["type"], "image", "{reply}");
    assert_eq!(reply["result"]["content"][0]["mimeType"], "image/png");
    let structured = &reply["result"]["structuredContent"];
    assert_eq!(structured["size_px"], 128);
    assert_eq!(structured["view"], "top");
    assert_eq!(structured["objects"].as_array().unwrap().len(), 2);
    assert!(structured["image_base64"].is_null(), "base64 лишається в image-контенті");
    // Pick за камерою кадру влучає в куб 1 (центр 40, 50, 10 у світі).
    let camera = &structured["camera"];
    let axis = |key: &str| {
        let a = camera[key].as_array().unwrap();
        (
            a[0].as_f64().unwrap(),
            a[1].as_f64().unwrap(),
            a[2].as_f64().unwrap(),
        )
    };
    let (t, r, u) = (axis("target_mm"), axis("right"), axis("up"));
    let point = [40.0, 50.0, 10.0];
    let ppm = camera["px_per_mm"].as_f64().unwrap();
    let size = camera["size_px"].as_f64().unwrap();
    let d = [point[0] - t.0, point[1] - t.1, point[2] - t.2];
    let dv = |a: (f64, f64, f64)| a.0 * d[0] + a.1 * d[1] + a.2 * d[2];
    let (x, y) = (
        (dv(r) * ppm + size / 2.0).floor() as u32,
        (size / 2.0 - dv(u) * ppm).floor() as u32,
    );
    let reply = c.call(
        "pick",
        json!({"x": x, "y": y, "plate": 1, "view": "top", "size": 128}),
    );
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let pick = &reply["result"]["structuredContent"];
    assert_eq!(pick["hit"], true, "{pick}");
    assert_eq!(pick["object"], 1);
    assert_eq!(pick["point_mm"][2], 20.0, "згори найближча поверхня — верх куба");

    // Виклик відсутнього інструмента (зміни) — помилка протоколу, не виконання.
    let reply = c.call(
        "transform_object",
        json!({"object": 1, "translate": [1, 0, 0]}),
    );
    assert!(
        reply["error"].is_object() || reply["result"]["isError"] == true,
        "{reply}"
    );
}

#[test]
fn allow_edit_server_edits_with_undo() {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let mut c = Client::start(&["--allow-edit"], &[]);
    assert!(c.tool_names().contains(&"transform_object".to_owned()));

    c.call("open_project", json!({"path": path}));
    let moved = c.call(
        "transform_object",
        json!({"object": 1, "translate": [0, 10, 0]}),
    );
    assert_eq!(moved["result"]["structuredContent"]["bounds_min"][1], 50.0);
    c.call("undo", json!({}));
    let summary = c.call("project_summary", json!({}));
    assert_eq!(
        summary["result"]["structuredContent"]["plates"][0]["objects"][0]["bounds_min"][1],
        40.0
    );

    let set = c.call(
        "set_overrides",
        json!({"scope": "object", "object": 1, "values": {"wall_loops": 4}}),
    );
    assert_eq!(set["result"]["structuredContent"]["values"], json!({"wall_loops": "4"}), "{set}");
    let bad = c.call(
        "set_overrides",
        json!({"scope": "object", "object": 1, "values": {"wall_loopz": 4}}),
    );
    assert_eq!(bad["result"]["isError"], true, "{bad}");
    let got = c.call("get_overrides", json!({"scope": "object", "object": 1}));
    assert_eq!(got["result"]["structuredContent"]["values"], json!({"wall_loops": "4"}), "{got}");
    c.call("undo", json!({}));
    let got = c.call("get_overrides", json!({}));
    assert_eq!(got["result"]["structuredContent"]["objects"], json!([]), "{got}");
    let faces = c.call("list_faces", json!({"object": 2, "limit": 3}));
    assert_eq!(faces["result"]["structuredContent"]["total"], 6, "{faces}");
    let laid = c.call("lay_on_face", json!({"object": 2, "normal": [0, 0, 1]}));
    assert_eq!(laid["result"]["structuredContent"]["bounds_min"][2], 0.0, "{laid}");
}

#[test]
fn replace_model_over_stdio() {
    let dir = tempfile::tempdir().unwrap();
    let (v1, v2) = (dir.path().join("v1.3mf"), dir.path().join("v2.3mf"));
    common::write_design(&v1, [10.0, 30.0, 4.0]);
    common::write_design(&v2, [10.0, 45.0, 4.0]);
    let mut c = Client::start(&["--allow-edit"], &[]);
    c.call("open_project", json!({"path": v1}));
    let reply = c.call("replace_model", json!({"path": v2}));
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let out = &reply["result"]["structuredContent"];
    assert_eq!(out["replaced"][1]["instances"][0]["size_mm"][2], 45.0, "{out}");
    let bad = c.call("replace_model", json!({"path": v2, "mapping": {"немає": 1}}));
    assert_eq!(bad["result"]["isError"], true, "{bad}");
    c.call("undo", json!({}));
    let summary = c.call("project_summary", json!({}));
    let objects = &summary["result"]["structuredContent"]["plates"][0]["objects"];
    assert_eq!(objects[1]["size_mm"][2], 30.0, "{summary}");
}

#[test]
fn plates_and_ranges_over_stdio() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v1.3mf");
    common::write_design(&path, [10.0, 30.0, 4.0]);
    let mut c = Client::start(&["--allow-edit"], &[]);
    let list = c.request("tools/list", json!({}));
    for (name, destructive) in [
        ("update_plates", false),
        ("delete_plate", true),
        ("move_to_plate", false),
        ("duplicate_object", false),
        ("delete_objects", true),
        ("rename_object", false),
        ("set_layer_ranges", false),
        ("select_profiles", true),
    ] {
        let tool = list["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(tool["annotations"]["destructiveHint"], destructive, "{name}");
        assert_ne!(tool["annotations"]["readOnlyHint"], true, "{name}");
        // Ці інструменти доступні й віддалено: жодних шляхів до файлів.
        assert!(!tool["inputSchema"].to_string().contains("\"path\""), "{name}");
    }
    c.call("open_project", json!({"path": path}));
    let moves = json!([{"object": 2, "plate": 2}, {"object": 3, "plate": 3}]);
    let moved = c.call("move_to_plate", json!({"moves": moves, "create_plates": true}));
    assert_eq!(moved["result"]["structuredContent"]["new_plates"], 2, "{moved}");
    let bad = c.call("delete_plate", json!({"plate": 2}));
    assert_eq!(bad["result"]["isError"], true, "{bad}");
    let ranges = json!([{"min_z": 0, "max_z": 2, "values": {"wall_loops": 5}}]);
    let set = c.call("set_layer_ranges", json!({"object": 3, "ranges": ranges}));
    assert_eq!(set["result"]["structuredContent"]["ranges"][0]["values"]["wall_loops"], "5", "{set}");
    c.call("undo", json!({}));
    c.call("undo", json!({}));
    let summary = c.call("project_summary", json!({}));
    assert_eq!(summary["result"]["structuredContent"]["plates"].as_array().unwrap().len(), 1, "{summary}");
}

#[test]
fn printer_status_without_credentials_is_a_clear_error() {
    let mut c = Client::start(&[], &[("BAMBU_STUDIO_CONFIG", "/nonexistent/bambu-studio")]);
    let reply = c.call("printer_status", json!({}));
    assert_eq!(reply["result"]["isError"], true);
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Bambu Studio"), "{text}");
}

#[test]
#[ignore = "потрібен справжній проєкт: SLICENV_REAL_3MF"]
fn summarizes_a_real_project_when_present() {
    let path = std::env::var_os("SLICENV_REAL_3MF").map(std::path::PathBuf::from).expect("немає SLICENV_REAL_3MF");
    let mut c = Client::start(&[], &[]);
    let reply = c.call("open_project", json!({"path": path}));
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let object = &reply["result"]["structuredContent"]["plates"][0]["objects"][0];
    assert!(object["triangles"].as_u64().unwrap() > 1000);
    assert!(object["size_mm"][2].as_f64().unwrap() > 10.0);
}

/// Фіктивний рушій, встановлений менеджером Slicenv: без власних JSON-профілів (як Orca 2.5
/// з `.opc`), профілі — у бібліотеці `<data>/slicenv/profiles/orca/<версія>`.
fn fake_managed_orca(data: &std::path::Path, version: &str) -> std::path::PathBuf {
    fake_managed_orca_with(data, version, "#!/bin/sh\nexit 1\n")
}

fn fake_managed_orca_with(data: &std::path::Path, version: &str, script: &str) -> std::path::PathBuf {
    use std::fs;
    let root = data.join("slicenv/engines/orca").join(version);
    fs::create_dir_all(root.join("bin")).unwrap();
    let exe = root.join("bin/orca-slicer");
    fs::write(&exe, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(
        root.join("manifest.json"),
        json!({"managed": true, "family": "orca", "version": version,
               "executable_path": exe}).to_string(),
    )
    .unwrap();
    let catalog = data.join("slicenv/profiles/orca").join(version);
    for (dir, name, extra) in [
        ("machine", "Fake Printer 0.4 nozzle", json!({"printable_area": ["0x0", "180x0", "180x180", "0x180"]})),
        ("process", "0.20mm Fake", json!({"compatible_printers": ["Fake Printer 0.4 nozzle"]})),
        ("filament", "Fake PLA", json!({"compatible_printers": ["Fake Printer 0.4 nozzle"]})),
    ] {
        let path = catalog.join("BBL").join(dir);
        fs::create_dir_all(&path).unwrap();
        let mut value = json!({"name": name, "type": dir, "instantiation": "true", "from": "system"});
        value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        fs::write(path.join(format!("{name}.json")), value.to_string()).unwrap();
    }
    fs::write(catalog.join("BBL.json"), json!({"name": "BBL", "version": "1"}).to_string()).unwrap();
    fs::write(
        catalog.join("catalog.json"),
        json!({"family": "orca", "version": version, "vendors": ["BBL"]}).to_string(),
    )
    .unwrap();
    exe
}

/// Раніше `slicenv-mcp` шукав рушій лише в PATH і системних теках, тож керовані рушії
/// й бібліотека профілів були йому невидимі, хоч застосунок їх бачив.
#[test]
fn sees_profiles_of_engine_installed_by_manager() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    // Корінь даних там, де його шукає `paths::data_home` на цій ОС: `$XDG_DATA_HOME` на Linux,
    // `~/Library/Application Support` на macOS, `%LOCALAPPDATA%` на Windows.
    let data = if cfg!(target_os = "macos") {
        h.join("Library/Application Support")
    } else if cfg!(windows) {
        h.join("Local")
    } else {
        h.join("d")
    };
    let exe = fake_managed_orca(&data, "2.5.0");
    // Активний рушій — як після встановлення через менеджер (`engines.json`). Без цього на
    // машині зі справжнім рушієм (/Applications/OrcaSlicer.app на macOS, Program Files на
    // Windows, /opt на Linux) пошук системних установок випереджав керований і тест падав.
    let config = if cfg!(target_os = "macos") {
        data.clone()
    } else if cfg!(windows) {
        h.join("Roaming")
    } else {
        h.join("c")
    };
    std::fs::create_dir_all(config.join("slicenv")).unwrap();
    std::fs::write(
        config.join("slicenv/engines.json"),
        json!({"active": {"kind": "orca", "path": exe}}).to_string(),
    )
    .unwrap();
    let empty_path = h.join("empty-bin");
    std::fs::create_dir_all(&empty_path).unwrap();
    let env = [
        ("HOME", h.to_str().unwrap().to_owned()),
        ("XDG_CONFIG_HOME", h.join("c").to_str().unwrap().to_owned()),
        ("XDG_DATA_HOME", data.to_str().unwrap().to_owned()),
        ("XDG_CACHE_HOME", h.join("k").to_str().unwrap().to_owned()),
        ("XDG_STATE_HOME", h.join("s").to_str().unwrap().to_owned()),
        ("USERPROFILE", h.to_str().unwrap().to_owned()),
        ("APPDATA", h.join("Roaming").to_str().unwrap().to_owned()),
        ("LOCALAPPDATA", h.join("Local").to_str().unwrap().to_owned()),
        // Без системних рушіїв з PATH (на машині розробника є /usr/bin/bambustudio).
        ("PATH", empty_path.to_str().unwrap().to_owned()),
        ("SLICENV_CLOUD_OFF", "1".into()),
        ("SLICENV_LAN_OFF", "1".into()),
    ];
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut c = Client::start_clean(&[], &env);

    let machines = c.call("list_profiles", json!({"kind": "machine"}));
    let names = &machines["result"]["structuredContent"]["names"];
    assert!(
        names.as_array().is_some_and(|n| n.contains(&json!("Fake Printer 0.4 nozzle"))),
        "{machines}"
    );
    for kind in ["process", "filament"] {
        let reply = c.call(
            "list_profiles",
            json!({"kind": kind, "machine": "Fake Printer 0.4 nozzle"}),
        );
        assert_eq!(reply["result"]["structuredContent"]["count"], 1, "{kind}: {reply}");
    }
    let profile = c.call(
        "get_profile",
        json!({"kind": "machine", "name": "Fake Printer 0.4 nozzle", "keys": ["printable_area"]}),
    );
    assert_eq!(
        profile["result"]["structuredContent"]["values"]["printable_area"],
        json!(["0x0", "180x0", "180x180", "0x180"]),
        "{profile}"
    );
}


/// Оточення з керованим фіктивним OrcaSlicer (`script`) як активним рушієм; без PATH.
#[cfg(target_os = "linux")]
fn managed_engine_env(h: &std::path::Path, script: &str) -> Vec<(String, String)> {
    let exe = fake_managed_orca_with(&h.join("d"), "2.5.0", script);
    std::fs::create_dir_all(h.join("c/slicenv")).unwrap();
    std::fs::write(
        h.join("c/slicenv/engines.json"),
        json!({"active": {"kind": "orca", "path": exe}}).to_string(),
    )
    .unwrap();
    let empty_path = h.join("empty-bin");
    std::fs::create_dir_all(&empty_path).unwrap();
    [
        ("HOME", h.to_path_buf()),
        ("XDG_CONFIG_HOME", h.join("c")),
        ("XDG_DATA_HOME", h.join("d")),
        ("XDG_CACHE_HOME", h.join("k")),
        ("XDG_STATE_HOME", h.join("s")),
        ("PATH", empty_path),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_str().unwrap().to_owned()))
    .chain([("SLICENV_CLOUD_OFF".into(), "1".into()), ("SLICENV_LAN_OFF".into(), "1".into())])
    .collect()
}

#[cfg(target_os = "linux")]
const FAKE_PROFILES: &str = r#"{"plate": 1, "machine": "Fake Printer 0.4 nozzle", "process": "0.20mm Fake", "filament": "Fake PLA"}"#;

/// Як OrcaSlicer з `--debug 4`: рядки `default_status_callback` у `00000.log` робочої теки.
#[cfg(target_os = "linux")]
#[test]
fn slice_reports_engine_progress() {
    let home = tempfile::tempdir().unwrap();
    let script = r#"#!/bin/sh
PATH=/usr/bin:/bin
if [ "$1" = "--help" ]; then printf 'OrcaSlicer-01.10.01.50\n --debug --slice --outputdir --load-settings --load-filaments\n'; exit 0; fi
log() { echo "[2026-11-16 10:00:00] [info] default_status_callback: percent=$1, message=$2, message_type=0" >> 00000.log; sleep 0.4; }
log 10 "Generating perimeters"
log 35 "Generating infill regions"
log 80 "Generating G-code: layer 1"
log 80 "Generating G-code: layer 2"
cat > plate_1.gcode <<'G'
; HEADER_BLOCK_START
; model printing time: 50s; total estimated time: 1m 0s
; total layer number: 2
; HEADER_BLOCK_END
G1 X1 Y1
G1 X2 Y1 E1
; filament used [g] = 1.25
G
exit 0
"#;
    let env = managed_engine_env(home.path(), script);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let fixture = common::write_fixture(home.path());
    let mut c = Client::start_clean(&[], &env);
    c.call("open_project", json!({"path": fixture}));
    let id = c.call_with_progress("slice_plate", serde_json::from_str(FAKE_PROFILES).unwrap());
    let (reply, progress) = c.collect(id, |_, _| {});
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert_eq!(reply["result"]["structuredContent"]["filament_g"], 1.25, "{reply}");
    let values: Vec<f64> = progress.iter().map(|p| p["progress"].as_f64().unwrap()).collect();
    assert!(values.windows(2).all(|w| w[1] > w[0]), "прогрес має зростати: {values:?}");
    assert!(progress.iter().all(|p| p["total"] == 100.0));
    let messages: Vec<&str> = progress.iter().filter_map(|p| p["message"].as_str()).collect();
    for expected in ["Generating perimeters", "Generating G-code: layer 1", "Generating G-code: layer 2"] {
        assert!(messages.contains(&expected), "немає «{expected}»: {messages:?}");
    }
    assert!(values.contains(&35.0) && values.iter().any(|v| *v > 80.0 && *v < 81.0), "{values:?}");

    // Без progressToken сповіщень немає — лише відповідь.
    let reply = c.call("slice_plate", serde_json::from_str(FAKE_PROFILES).unwrap());
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}

/// `notifications/cancelled` зупиняє процес рушія (kill за PID). Відповіді на скасований запит
/// за специфікацією MCP немає: rmcp її відкидає, тож клієнт чекає лише на зупинку рушія.
#[cfg(target_os = "linux")]
#[test]
fn cancelled_slice_stops_the_engine() {
    let home = tempfile::tempdir().unwrap();
    let pid_file = home.path().join("engine.pid");
    let script = format!(
        r#"#!/bin/sh
PATH=/usr/bin:/bin
if [ "$1" = "--help" ]; then printf 'OrcaSlicer-01.10.01.50\n --debug --slice --outputdir --load-settings --load-filaments\n'; exit 0; fi
echo $$ > '{}'
echo "[info] default_status_callback: percent=5, message=Slicing mesh, message_type=0" >> 00000.log
exec sleep 60
"#,
        pid_file.display()
    );
    let env = managed_engine_env(home.path(), &script);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let fixture = common::write_fixture(home.path());
    let mut c = Client::start_clean(&[], &env);
    c.call("open_project", json!({"path": fixture}));
    let id = c.call_with_progress("slice_plate", serde_json::from_str(FAKE_PROFILES).unwrap());
    // Чекаємо на перший етап рушія — тоді процес точно запущено.
    loop {
        let line = c.lines.recv_timeout(Duration::from_secs(30)).expect("рушій так і не повідомив прогрес");
        let message: Value = serde_json::from_str(&line).unwrap();
        assert_ne!(message["id"], id, "нарізка завершилась до скасування: {message}");
        if message["params"]["message"] == "Slicing mesh" {
            break;
        }
    }
    let pid = std::fs::read_to_string(&pid_file).unwrap().trim().to_owned();
    let alive = || std::path::Path::new(&format!("/proc/{pid}")).exists();
    assert!(alive());
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                  "params": {"requestId": id, "reason": "test"}}));
    let started = std::time::Instant::now();
    while alive() {
        assert!(started.elapsed() < Duration::from_secs(10), "процес рушія {pid} живий після скасування");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Сервер живий і далі відповідає.
    let reply = c.call("project_summary", json!({}));
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}
