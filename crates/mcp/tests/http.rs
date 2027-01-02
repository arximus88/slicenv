mod common;
use mcp::{Session, host::Host};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn authenticated_http_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let mut session = Session::new(false);
    session
        .open_project(mcp::session::OpenArgs {
            path: path.display().to_string(),
        })
        .unwrap();
    let host: Arc<dyn Host> = Arc::new(Mutex::new(session));
    let token = mcp::http::token(&dir.path().join("token"), false).unwrap();
    let server = mcp::http::start(0, token.clone(), false, host).unwrap();
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{}/mcp", server.port);
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}});
    assert_eq!(
        client.post(&url).json(&init).send().await.unwrap().status(),
        401
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .header("origin", "http://evil.example")
            .json(&init)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let response = client
        .post(&url)
        .bearer_auth(&token)
        .header("accept", "application/json, text/event-stream")
        .json(&init)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let session = response.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let value: Value = decode(response).await;
    assert!(value["result"]["capabilities"]["tools"].is_object());
    let initialized = client
        .post(&url)
        .bearer_auth(&token)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-session-id", &session)
        .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .send()
        .await
        .unwrap();
    assert!(initialized.status().is_success());
    for (method, params) in [
        ("tools/list", json!({})),
        (
            "tools/call",
            json!({"name":"project_summary","arguments":{}}),
        ),
    ] {
        let response = client
            .post(&url)
            .bearer_auth(&token)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &session)
            .json(&json!({"jsonrpc":"2.0","id":2,"method":method,"params":params}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let value: Value = decode(response).await;
        assert!(value.get("error").is_none(), "{value}");
        if method == "tools/list" {
            assert!(
                value["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|t| t["name"] == "project_summary")
            );
            assert!(
                !value["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|t| t["name"] == "transform_object")
            );
        } else {
            assert_eq!(
                value["result"]["structuredContent"]["plates"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
        } // No open project in this host.
    }
}

#[test]
fn tool_layer_through_host() {
    let host: Arc<dyn Host> = Arc::new(Mutex::new(Session::new(false)));
    let result = host
        .call(
            "explain_setting",
            Box::new(|s| {
                s.explain_setting(mcp::session::ExplainArgs {
                    key: "layer_height".into(),
                })
            }),
        )
        .unwrap();
    assert_eq!(result["key"], "layer_height");
    assert!(host.call("undo", Box::new(|s| s.undo())).is_err());
}

#[test]
fn host_edits_share_state_and_undo() {
    let dir = tempfile::tempdir().unwrap();
    let path = common::write_fixture(dir.path());
    let host: Arc<dyn Host> = Arc::new(Mutex::new(Session::new(true)));
    host.call(
        "open_project",
        Box::new(move |s| {
            s.open_project(mcp::session::OpenArgs {
                path: path.display().to_string(),
            })
        }),
    )
    .unwrap();
    let before = host
        .call("project_summary", Box::new(|s| s.project_summary()))
        .unwrap();
    host.call(
        "transform_object",
        Box::new(|s| {
            s.transform_object(
                serde_json::from_value(json!({"object":1,"scale":[0.5,0.5,0.5]})).unwrap(),
            )
        }),
    )
    .unwrap();
    let after = host
        .call("project_summary", Box::new(|s| s.project_summary()))
        .unwrap();
    assert_ne!(before["plates"], after["plates"]);
    host.call("undo", Box::new(|s| s.undo())).unwrap();
    let restored = host
        .call("project_summary", Box::new(|s| s.project_summary()))
        .unwrap();
    assert_eq!(before["plates"], restored["plates"]);
}

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// GUI-хост: `ui_state` є в `tools/list` і віддає знімок стану вікна як є.
struct UiHost(Mutex<Session>);
impl Host for UiHost {
    fn has_ui(&self) -> bool {
        true
    }
    fn ui_state(&self) -> anyhow::Result<Value> {
        Ok(json!({"page": "prepare", "camera": [0.5, 0.3, 300.0, 128.0, 128.0, 0.0]}))
    }
    fn render_plate(&self, args: mcp::session::RenderArgs) -> anyhow::Result<(Vec<u8>, Value)> {
        Ok((PNG_MAGIC.to_vec(), json!({"plate": args.plate, "size_px": args.size_px()?})))
    }
    fn call(&self, name: &'static str, op: mcp::host::Operation) -> anyhow::Result<Value> {
        self.0.call(name, op)
    }
    fn prepare_slice(
        &self,
        args: mcp::session::SliceArgs,
    ) -> anyhow::Result<mcp::session::SliceJob> {
        self.0.prepare_slice(args)
    }
}

#[tokio::test]
async fn ui_state_only_on_gui_hosts() {
    for (host, listed) in [
        (Arc::new(Mutex::new(Session::new(false))) as Arc<dyn Host>, false),
        (Arc::new(UiHost(Mutex::new(Session::new(false)))) as Arc<dyn Host>, true),
    ] {
        let server = mcp::http::start(0, "token".into(), false, host).unwrap();
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{}/mcp", server.port);
        let post = |body: Value, session: Option<String>| {
            let mut request = client
                .post(&url)
                .bearer_auth("token")
                .header("accept", "application/json, text/event-stream");
            if let Some(session) = session {
                request = request.header("mcp-session-id", session);
            }
            request.json(&body).send()
        };
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}});
        let response = post(init, None).await.unwrap();
        let session = response.headers()["mcp-session-id"].to_str().unwrap().to_owned();
        post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}), Some(session.clone()))
            .await
            .unwrap();
        let list = decode(
            post(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}), Some(session.clone()))
                .await
                .unwrap(),
        )
        .await;
        let tools = list["result"]["tools"].as_array().unwrap();
        common::no_cyrillic(&list);
        let tool = tools.iter().find(|t| t["name"] == "ui_state");
        assert_eq!(tool.is_some(), listed, "{list}");
        if let Some(tool) = tool {
            assert_eq!(tool["annotations"]["readOnlyHint"], true);
            let reply = decode(
                post(
                    json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ui_state","arguments":{}}}),
                    Some(session.clone()),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(reply["result"]["structuredContent"]["page"], "prepare", "{reply}");
        }
        // render_plate є в обох: застосунок віддає PNG як image-контент, stdio-хост — помилку.
        let reply = decode(
            post(
                json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"render_plate","arguments":{"plate":1,"size":256}}}),
                Some(session),
            )
            .await
            .unwrap(),
        )
        .await;
        let result = &reply["result"];
        if listed {
            assert_eq!(result["isError"], false, "{reply}");
            assert_eq!(result["content"][0]["type"], "image", "{reply}");
            assert_eq!(result["content"][0]["mimeType"], "image/png");
            use base64::Engine as _;
            let png = base64::engine::general_purpose::STANDARD
                .decode(result["content"][0]["data"].as_str().unwrap())
                .unwrap();
            assert_eq!(png, PNG_MAGIC);
            assert_eq!(result["structuredContent"]["size_px"], 256);
        } else {
            assert_eq!(result["isError"], true, "{reply}");
            let text = result["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("only in the Slicenv app"), "{text}");
        }
    }
}

#[test]
fn restart_releases_port_and_rotates_authorization() {
    let host: Arc<dyn Host> = Arc::new(Mutex::new(Session::new(false)));
    let server = mcp::http::start(0, "first".into(), false, host.clone()).unwrap();
    let port = server.port;
    drop(server);
    let replacement = mcp::http::start(port, "second".into(), true, host).unwrap();
    assert_eq!(replacement.port, port);
}

async fn decode(response: reqwest::Response) -> Value {
    let body = response.text().await.unwrap();
    if let Ok(value) = serde_json::from_str(&body) {
        return value;
    }
    let data = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .find(|data| !data.trim().is_empty())
        .expect(&body);
    serde_json::from_str(data).expect(&body)
}

/// Типовий ліміт тіла запиту в `rmcp` (4 МБ) замалий для моделі в `data_base64`.
#[tokio::test]
async fn add_model_accepts_a_multi_megabyte_body() {
    use base64::Engine as _;
    let dir = tempfile::tempdir().unwrap();
    let host: Arc<dyn Host> = Arc::new(Mutex::new(Session::new(true)));
    let token = mcp::http::token(&dir.path().join("token"), false).unwrap();
    let server = mcp::http::start(0, token.clone(), true, host).unwrap();
    let url = format!("http://127.0.0.1:{}/mcp", server.port);
    let client = reqwest::Client::new();
    let post = |session: Option<String>, body: Value| {
        let mut request = client
            .post(&url)
            .bearer_auth(&token)
            .header("accept", "application/json, text/event-stream");
        if let Some(session) = session {
            request = request.header("mcp-session-id", session);
        }
        request.json(&body).send()
    };
    let response = post(None, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})).await.unwrap();
    let session = response.headers()["mcp-session-id"].to_str().unwrap().to_owned();
    post(Some(session.clone()), json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await.unwrap();

    // 100 000 трикутників — 5 МБ STL, 6,7 МБ base64.
    let count = 100_000u32;
    let mut stl = vec![0u8; 80];
    stl.extend(count.to_le_bytes());
    for i in 0..count {
        let z = (i % 100) as f32 * 0.1;
        for v in [0.0, 0.0, 1.0, 0.0, 0.0, z, 20.0, 0.0, z, 0.0, 20.0, z] {
            stl.extend(f32::to_le_bytes(v));
        }
        stl.extend([0, 0]);
    }
    let data = base64::engine::general_purpose::STANDARD.encode(stl);
    let response = post(Some(session), json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"add_model","arguments":{"data_base64":data}}})).await.unwrap();
    assert_eq!(response.status(), 200);
    let value: Value = decode(response).await;
    let out = &value["result"]["structuredContent"];
    assert_eq!(out["added"][0]["triangles"], count, "{value}");
}

/// Веб-агент надсилає нову версію 3MF вмістом: заміна видима в тому самому проєкті хоста.
#[tokio::test]
async fn replace_model_over_http_needs_edit_permission() {
    use base64::Engine as _;
    let dir = tempfile::tempdir().unwrap();
    let (v1, v2) = (dir.path().join("v1.3mf"), dir.path().join("v2.3mf"));
    common::write_design(&v1, [10.0, 30.0, 4.0]);
    common::write_design(&v2, [18.0, 30.0, 4.0]);
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&v2).unwrap());
    for allow_edit in [true, false] {
        let mut session = Session::new(allow_edit);
        session.open_project(mcp::session::OpenArgs { path: v1.display().to_string() }).unwrap();
        let host: Arc<dyn Host> = Arc::new(Mutex::new(session));
        let server = mcp::http::start(0, "token".into(), allow_edit, host.clone()).unwrap();
        let url = format!("http://127.0.0.1:{}/mcp", server.port);
        let client = reqwest::Client::new();
        let post = |session: Option<String>, body: Value| {
            let mut request = client
                .post(&url)
                .bearer_auth("token")
                .header("accept", "application/json, text/event-stream");
            if let Some(session) = session {
                request = request.header("mcp-session-id", session);
            }
            request.json(&body).send()
        };
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}});
        let response = post(None, init).await.unwrap();
        let id = response.headers()["mcp-session-id"].to_str().unwrap().to_owned();
        post(Some(id.clone()), json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await.unwrap();
        let list = post(Some(id.clone()), json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}})).await.unwrap();
        let list = decode(list).await;
        let listed = list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "replace_model");
        assert_eq!(listed, allow_edit);
        if !allow_edit {
            continue;
        }
        let call = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"replace_model","arguments":{"data_base64":data}}});
        let value = decode(post(Some(id), call).await.unwrap()).await;
        let out = &value["result"]["structuredContent"];
        assert_eq!(out["replaced"][0]["instances"][0]["size_mm"][2], 18.0, "{value}");
        let summary = host.call("project_summary", Box::new(|s| s.project_summary())).unwrap();
        assert_eq!(summary["plates"][0]["objects"][0]["size_mm"][2], 18.0);
    }
}

/// Розкладка на пластини по HTTP: дозвіл редагування вирішує, чи є інструменти взагалі.
#[tokio::test]
async fn plate_tools_over_http_need_edit_permission() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v1.3mf");
    common::write_design(&path, [10.0, 30.0, 4.0]);
    for allow_edit in [true, false] {
        let mut session = Session::new(allow_edit);
        session.open_project(mcp::session::OpenArgs { path: path.display().to_string() }).unwrap();
        let host: Arc<dyn Host> = Arc::new(Mutex::new(session));
        let server = mcp::http::start(0, "token".into(), allow_edit, host.clone()).unwrap();
        let url = format!("http://127.0.0.1:{}/mcp", server.port);
        let client = reqwest::Client::new();
        let post = |session: Option<&str>, body: Value| {
            let mut request = client
                .post(&url)
                .bearer_auth("token")
                .header("accept", "application/json, text/event-stream");
            if let Some(session) = session {
                request = request.header("mcp-session-id", session);
            }
            request.json(&body).send()
        };
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}});
        let response = post(None, init).await.unwrap();
        let id = response.headers()["mcp-session-id"].to_str().unwrap().to_owned();
        post(Some(&id), json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await.unwrap();
        let list = decode(post(Some(&id), json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}})).await.unwrap()).await;
        let tools = list["result"]["tools"].as_array().unwrap();
        for name in mcp::session::EDIT_TOOLS {
            assert_eq!(tools.iter().any(|t| t["name"] == *name), allow_edit, "{name}");
        }
        if !allow_edit {
            continue;
        }
        for (name, arguments) in [
            ("move_to_plate", json!({"moves": [{"object": 2, "plate": 2}, {"object": 3, "plate": 3}], "create_plates": true})),
            ("update_plates", json!({"update": [{"plate": 2, "name": "гвинт", "locked": true}]})),
            ("duplicate_object", json!({"object": 1, "count": 2})),
        ] {
            let call = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":name,"arguments":arguments}});
            let value = decode(post(Some(&id), call).await.unwrap()).await;
            assert_eq!(value["result"]["isError"], false, "{value}");
        }
        let summary = host.call("project_summary", Box::new(|s| s.project_summary())).unwrap();
        let counts: Vec<_> = summary["plates"].as_array().unwrap().iter().map(|p| p["objects"].as_array().unwrap().len()).collect();
        assert_eq!(counts, [3, 1, 1]);
        assert_eq!(summary["plates"][1]["locked"], true);
    }
}
