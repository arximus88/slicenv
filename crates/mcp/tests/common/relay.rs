//! Удаваний воркер: приймає WebSocket застосунку й говорить кадрами протоколу.
use std::{path::Path, sync::Arc, time::Duration};

use futures_util::{SinkExt as _, StreamExt as _};
use mcp::{
    host::Host,
    relay::{self, Address, Credentials, Relay, State},
};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request, Response},
        http::HeaderMap,
    },
};

pub struct Worker {
    pub listener: TcpListener,
    pub socket: WebSocketStream<TcpStream>,
    pub headers: HeaderMap,
    /// Тіло `hello`.
    pub offline: Value,
    pub credentials: Credentials,
    pub link: Relay,
    next: u32,
}

pub async fn accept(listener: &TcpListener) -> (WebSocketStream<TcpStream>, HeaderMap) {
    let (stream, _) = tokio::time::timeout(Duration::from_secs(20), listener.accept()).await.unwrap().unwrap();
    let mut headers = HeaderMap::new();
    let socket = tokio_tungstenite::accept_hdr_async(stream, |r: &Request, response: Response| {
        headers = r.headers().clone();
        Ok::<_, ErrorResponse>(response)
    })
    .await
    .unwrap();
    (socket, headers)
}

impl Worker {
    pub async fn new(host: Arc<dyn Host>, allow_edit: bool, dir: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = Address::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
        let credentials = Credentials::load_or_create(&dir.join("mcp-relay.json"), &address).unwrap();
        let link = relay::start(address, credentials.clone(), allow_edit, host, &dir.join("uploads"), || {}).unwrap();
        let (socket, headers) = accept(&listener).await;
        let mut worker = Self { listener, socket, headers, offline: Value::Null, credentials, link, next: 1 };
        worker.hello().await;
        worker
    }

    /// Застосунок, що підключився до спільного сервера; `credentials` тут не використовуються.
    pub async fn shared(listener: TcpListener, socket: WebSocketStream<TcpStream>, headers: HeaderMap, credentials: Credentials, link: Relay) -> Self {
        let mut worker = Self { listener, socket, headers, offline: Value::Null, credentials, link, next: 1 };
        worker.hello().await;
        worker
    }

    /// Те саме, коли `hello` тест уже прочитав сам.
    pub fn after_hello(listener: TcpListener, socket: WebSocketStream<TcpStream>, headers: HeaderMap, credentials: Credentials, link: Relay) -> Self {
        Self { listener, socket, headers, offline: Value::Null, credentials, link, next: 1 }
    }

    pub async fn hello(&mut self) {
        let hello = self.frame().await;
        assert_eq!(hello["t"], "hello");
        self.offline = hello["offline"].clone();
        assert_eq!(self.link.state(), State::Connected);
    }

    pub async fn send(&mut self, frame: Value) {
        self.socket.send(Message::text(frame.to_string())).await.unwrap();
    }

    /// Наступний текстовий кадр застосунку.
    pub async fn frame(&mut self) -> Value {
        loop {
            let next = tokio::time::timeout(Duration::from_secs(30), self.socket.next()).await;
            match next.expect("застосунок мовчить").expect("зв’язок закрито").unwrap() {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                _ => continue,
            }
        }
    }

    /// Надсилає запит MCP і повертає номер кадру.
    pub async fn request(&mut self, session: &str, body: Value) -> u32 {
        self.next += 1;
        let id = self.next;
        self.send(json!({"t": "req", "id": id, "session": session, "headers": {}, "body": body.to_string()})).await;
        assert_eq!(self.frame().await, json!({"t": "ack", "id": id}));
        id
    }

    /// Усі повідомлення JSON-RPC у відповіді на запит `id`.
    pub async fn finish(&mut self, id: u32) -> Vec<Value> {
        let mut text = String::new();
        loop {
            let frame = self.frame().await;
            assert_eq!(frame["id"], id, "{frame}");
            match frame["t"].as_str().unwrap() {
                "head" => {}
                "data" => text += frame["text"].as_str().unwrap(),
                "end" => break,
                other => panic!("неочікуваний кадр {other}"),
            }
        }
        text.lines().filter_map(|l| serde_json::from_str(l.strip_prefix("data:")?.trim()).ok()).collect()
    }

    pub async fn rpc(&mut self, method: &str, params: Value) -> Value {
        let id = self.request("чат", json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).await;
        self.finish(id).await.pop().expect("відповідь")
    }

    /// Результат інструмента; `Err` — текст помилки.
    pub async fn tool(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        let reply = self.rpc("tools/call", json!({"name": name, "arguments": arguments})).await;
        if let Some(error) = reply.get("error") {
            return Err(error["message"].to_string());
        }
        let result = &reply["result"];
        if result["isError"] == true {
            return Err(result["content"][0]["text"].as_str().unwrap().to_owned());
        }
        Ok(result["structuredContent"].clone())
    }

    /// Передає файл, як воркер: останній кадр застосунку — `up_done` або `up_fail`.
    pub async fn upload(&mut self, key: &str, size: Option<u64>, bytes: &[u8]) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(json!({"t": "up_begin", "id": id, "key": key, "size": size})).await;
        let ready = self.frame().await;
        if ready["t"] != "up_ready" {
            return ready;
        }
        let mut sent = 0;
        for chunk in bytes.chunks(256 * 1024) {
            let mut message = id.to_le_bytes().to_vec();
            message.extend_from_slice(chunk);
            self.socket.send(Message::binary(message)).await.unwrap();
            sent += chunk.len();
            let ack = self.frame().await;
            if ack["t"] != "up_ack" {
                return ack;
            }
            assert_eq!(ack["bytes"], sent);
        }
        self.send(json!({"t": "up_end", "id": id})).await;
        self.frame().await
    }

    /// Видає адресу через `create_upload` і повертає ключ із неї.
    pub async fn key(&mut self) -> String {
        let upload = self.tool("create_upload", json!({})).await.unwrap();
        upload["url"].as_str().unwrap().rsplit('/').next().unwrap().to_owned()
    }
}
