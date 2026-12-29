//! `slice_plate` віддалено з фіктивним рушієм: без шляхів у відповіді, скасування лише свого чату.
//! Окремий процес: тека кешу — з оточення.
#![cfg(unix)]
mod common;

use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use common::relay::Worker;
use mcp::{Session, session::OpenArgs};
use serde_json::json;

#[test]
fn remote_slicing() {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: один тест у процесі, інших потоків ще немає.
    unsafe {
        std::env::set_var("XDG_CACHE_HOME", dir.path().join("cache"));
        std::env::set_var("HOME", dir.path().join("home"));
    }
    tokio::runtime::Runtime::new().unwrap().block_on(run(dir.path()));
}

async fn run(dir: &std::path::Path) {
    let script = dir.join("orca");
    let slow = dir.join("slow");
    let pid = dir.join("pid");
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
if [ "$1" = "--help" ]; then printf 'OrcaSlicer-01.10.01.50\n --slice --outputdir --load-settings --load-filaments\n'; exit 0; fi
if [ -e '{slow}' ]; then echo $$ > '{pid}'; exec sleep 60; fi
cat > plate_1.gcode <<'G'
; HEADER_BLOCK_START
; model printing time: 50s; total estimated time: 1m 0s
; total layer number: 3
; HEADER_BLOCK_END
;LAYER_CHANGE
;Z:0.2
G1 X1 Y1
G1 X2 Y1 E1
; filament used [g] = 1.25
; layer_height = 0.2
G
exit 0
"#,
            slow = slow.display(),
            pid = pid.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let engine = slicer::Engine { kind: slicer::EngineKind::Orca, path: script };
    let root = dir.join("profiles");
    common::write_profiles(&root);
    let store = slicer::PresetStore::open_with_own_root(&root, &dir.join("own")).unwrap();
    let mut session = Session::new(false).with_presets(Some(engine), Arc::new(store));
    let fixture = common::write_fixture(dir);
    session.open_project(OpenArgs { path: fixture.display().to_string() }).unwrap();
    let mut worker = Worker::new(Arc::new(Mutex::new(session)), false, dir).await;

    let arguments = json!({"plate": 1, "machine": "Printer A", "process": "Fine", "filament": "PLA"});
    let result = worker.tool("slice_plate", arguments.clone()).await.unwrap();
    assert_eq!((&result["filament_g"], &result["print_time_s"]), (&json!(1.25), &json!(60)), "{result}");
    assert!(result.get("gcode_3mf").is_none() && !result.to_string().contains(dir.to_str().unwrap()), "{result}");

    // Шари цієї нарізки: зображення й типи ліній, без шляху до G-code.
    let reply = worker.rpc("tools/call", json!({"name": "render_layers", "arguments": {"plate": 1, "size": 128}})).await;
    let result = &reply["result"];
    assert_eq!(result["content"][0]["type"], "image", "{reply}");
    assert_eq!(result["structuredContent"]["layers_total"], 1, "{reply}");
    assert!(result["structuredContent"]["line_types"][0]["length_mm"].is_number(), "{reply}");
    assert!(!reply.to_string().contains(dir.to_str().unwrap()) && !reply.to_string().contains("gcode"), "{reply}");

    // Довга нарізка: чужий чат з тим самим номером запиту її не зупиняє, свій — зупиняє.
    fs::write(&slow, "").unwrap();
    let mut other = arguments;
    other["process"] = json!("Base");
    let call = json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "slice_plate", "arguments": other}});
    let id = worker.request("чат А", call).await;
    assert_eq!(worker.frame().await["t"], "head");
    let started = Instant::now();
    while !pid.exists() {
        assert!(started.elapsed() < Duration::from_secs(20), "рушій не запустився");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let engine_pid = fs::read_to_string(&pid).unwrap().trim().to_owned();
    // `ps`, а не `/proc`: на macOS його немає. Порожньо — процесу немає, `Z` — уже завершився.
    let running = || {
        let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", &engine_pid]).output().unwrap();
        let stat = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        !stat.is_empty() && !stat.starts_with('Z')
    };
    let cancel = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 5}});
    let note = worker.request("чат Б", cancel.clone()).await;
    worker.finish(note).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(running(), "чужий чат не скасовує");
    worker.request("чат А", cancel).await;
    assert_eq!(worker.frame().await, json!({"t": "end", "id": id}));
    let started = Instant::now();
    while running() {
        assert!(started.elapsed() < Duration::from_secs(10), "рушій не зупинено");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
