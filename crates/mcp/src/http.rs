//! Loopback-only Streamable HTTP with bearer authentication before MCP session handling.
use crate::{Server, host::Host};
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
    middleware::{self, Next},
    response::Response,
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use std::future::IntoFuture;
use std::{
    net::{Ipv4Addr, TcpListener},
    path::Path,
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

/// Типовий порт нових установок. Поза діапазонами, з яких порти роздають самі системи: 1024–15000
/// (Windows після `netsh int ipv4 set dynamicport`, звідти ж резервує Hyper-V), 32768–60999 (Linux),
/// 49152–65535 (IANA і типовий для Windows).
pub const DEFAULT_PORT: u16 = 17357;
/// Де шукати вільний порт — між тими самими діапазонами.
const FREE_PORTS: std::ops::RangeInclusive<u16> = 15001..=32767;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortProblem {
    /// EADDRINUSE, 10048.
    Busy,
    /// EACCES, 10013: зарезервований системою або доступний лише адміністратору.
    Forbidden,
}

/// Порт не дістався, і допоможе лише інший. Решта помилок лишається собою.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortError {
    pub port: u16,
    pub problem: PortProblem,
}
impl PortError {
    fn new(port: u16, error: &std::io::Error) -> Option<Self> {
        let problem = match error.kind() {
            std::io::ErrorKind::AddrInUse => PortProblem::Busy,
            std::io::ErrorKind::PermissionDenied => PortProblem::Forbidden,
            _ => return None,
        };
        Some(Self { port, problem })
    }
}
impl std::fmt::Display for PortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let port = self.port;
        match self.problem {
            PortProblem::Busy => write!(f, "Порт {port} уже зайняла інша програма. Закрий її або візьми вільний порт."),
            PortProblem::Forbidden => write!(f, "Система не дозволяє порт {port}: він зарезервований. У Windows так робить Hyper-V, і після перезавантаження резервування змінюються. Візьми вільний порт."),
        }
    }
}
impl std::error::Error for PortError {}

/// Порт на 127.0.0.1, який зараз справді відкривається; `None` — жодного.
pub fn free_port() -> Option<u16> {
    free_port_where(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok())
}
/// Перебирає весь діапазон від типового порту. Крок 101, бо Hyper-V резервує блоками по 100:
/// сусідній порт, найімовірніше, теж заборонений.
fn free_port_where(free: impl Fn(u16) -> bool) -> Option<u16> {
    let first = u32::from(*FREE_PORTS.start());
    let count = u32::from(*FREE_PORTS.end()) - first + 1;
    (0..count)
        .map(|i| (first + (u32::from(DEFAULT_PORT) - first + i * 101) % count) as u16)
        .find(|&port| free(port))
}

pub struct HttpServer {
    pub port: u16,
    cancel: CancellationToken,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for HttpServer {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn start(
    port: u16,
    token: String,
    allow_edit: bool,
    host: Arc<dyn Host>,
) -> Result<HttpServer> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .map_err(|e| PortError::new(port, &e).map_or_else(|| e.into(), anyhow::Error::new))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let cancel = CancellationToken::new();
    let shutdown = cancel.clone();
    let runtime = tokio::runtime::Runtime::new()?;
    let thread = std::thread::Builder::new()
        .name("mcp-http".into())
        .spawn(move || {
            runtime.block_on(async move {
                let mut config = StreamableHttpServerConfig::default();
                config.cancellation_token = shutdown.clone();
                config.json_response = true;
                // Типові 4 МБ замалі для моделі в `add_model.data_base64`.
                config.max_request_body_bytes = crate::import::MAX_REQUEST_BYTES;
                let service = StreamableHttpService::new(
                    move || Ok(Server::with_host(allow_edit, host.clone())),
                    Arc::new(LocalSessionManager::default()),
                    config,
                );
                let expected = format!("Bearer {token}");
                let router =
                    Router::new()
                        .nest_service("/mcp", service)
                        .layer(middleware::from_fn(
                            move |req: Request<Body>, next: Next| {
                                let expected = expected.clone();
                                async move {
                                    if req
                                        .headers()
                                        .get_all("origin")
                                        .iter()
                                        .any(|v| !v.to_str().is_ok_and(loopback_origin))
                                    {
                                        return Response::builder()
                                            .status(StatusCode::FORBIDDEN)
                                            .body(Body::empty())
                                            .unwrap();
                                    }
                                    if req
                                        .headers()
                                        .get("authorization")
                                        .and_then(|v| v.to_str().ok())
                                        != Some(expected.as_str())
                                    {
                                        return Response::builder()
                                            .status(StatusCode::UNAUTHORIZED)
                                            .header("www-authenticate", "Bearer")
                                            .body(Body::empty())
                                            .unwrap();
                                    }
                                    next.run(req).await
                                }
                            },
                        ));
                let listener =
                    tokio::net::TcpListener::from_std(listener).expect("validated listener");
                tokio::select! {
                    _ = shutdown.cancelled() => {},
                    _ = axum::serve(listener, router).into_future() => {},
                }
            });
            runtime.shutdown_background();
        })?;
    Ok(HttpServer {
        port,
        cancel,
        thread: Some(thread),
    })
}
fn loopback_origin(origin: &str) -> bool {
    url::Url::parse(origin).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.username().is_empty()
            && u.password().is_none()
            && match u.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                Some(url::Host::Domain(name)) => name == "localhost",
                None => false,
            }
    })
}
pub fn token(path: &Path, regenerate: bool) -> Result<String> {
    if !regenerate && path.exists() {
        let value = std::fs::read_to_string(path)?;
        ensure!(
            value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()),
            "некоректний MCP-токен"
        );
        paths::fs_mode::set_mode(path, 0o600)?;
        return Ok(value);
    }
    let parent = path.parent().context("немає каталогу конфігурації")?;
    std::fs::create_dir_all(parent)?;
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("генерація токена: {e}"))?;
    let value: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    paths::fs_mode::set_file_mode(file.as_file(), 0o600)?;
    use std::io::Write;
    file.write_all(value.as_bytes())?;
    file.persist(path)?;
    Ok(value)
}
#[cfg(test)]
mod tests {
    use super::*;

    struct NoHost;
    impl Host for NoHost {
        fn call(&self, _: &'static str, _: crate::host::Operation) -> Result<serde_json::Value> {
            unreachable!()
        }
        fn prepare_slice(&self, _: crate::session::SliceArgs) -> Result<crate::session::SliceJob> {
            unreachable!()
        }
    }

    #[test]
    fn a_busy_port_is_named_and_a_free_one_starts() {
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let error = start(port, "t".into(), false, Arc::new(NoHost)).err().unwrap();
        assert_eq!(error.downcast_ref(), Some(&PortError { port, problem: PortProblem::Busy }));
        assert!(!error.to_string().contains("os error"));

        // Між пошуком і стартом порт може забрати паралельний тест чи інша програма.
        let started = (0..20).find_map(|_| {
            let port = free_port().unwrap();
            start(port, "t".into(), false, Arc::new(NoHost)).ok().map(|s| (port, s.port))
        });
        let (asked, got) = started.unwrap();
        assert_eq!(asked, got);
    }

    #[test]
    fn port_errors_are_recognised_by_system_code() {
        #[cfg(windows)]
        let (busy, forbidden) = (10048, 10013);
        #[cfg(not(windows))]
        let (busy, forbidden) = (libc::EADDRINUSE, libc::EACCES);
        let problem = |code| PortError::new(7357, &std::io::Error::from_raw_os_error(code)).map(|e| e.problem);
        assert_eq!(problem(busy), Some(PortProblem::Busy));
        assert_eq!(problem(forbidden), Some(PortProblem::Forbidden));
        assert_eq!(PortError::new(1, &std::io::ErrorKind::OutOfMemory.into()), None);
    }

    #[test]
    fn free_port_starts_from_the_default_and_leaves_reserved_blocks() {
        assert_eq!(free_port_where(|_| true), Some(DEFAULT_PORT));
        // Hyper-V зарезервував блок, у якому типовий порт.
        let port = free_port_where(|p| !(17300..17400).contains(&p)).unwrap();
        assert!(!(17300..17400).contains(&port));
        // Знаходиться навіть єдиний вільний, а з чужих діапазонів не береться жоден.
        assert_eq!(free_port_where(|p| p == 15001), Some(15001));
        assert_eq!(free_port_where(|p| p == 32767), Some(32767));
        assert_eq!(free_port_where(|p| !FREE_PORTS.contains(&p)), None);
        assert!(FREE_PORTS.contains(&DEFAULT_PORT));
    }

    #[test]
    fn origins_and_tokens() {
        for value in ["http://127.0.0.1:17357", "http://localhost", "https://[::1]"] {
            assert!(loopback_origin(value));
        }
        for value in [
            "null",
            "http://evil.test",
            "http://localhost.evil.test",
            "http://127.0.0.1@evil.test",
        ] {
            assert!(!loopback_origin(value));
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        let a = token(&path, false).unwrap();
        assert_eq!(a, token(&path, false).unwrap());
        assert_ne!(a, token(&path, true).unwrap());
        #[cfg(unix)]
        assert_eq!(
            paths::fs_mode::mode(&std::fs::metadata(path).unwrap()),
            Some(0o600)
        );
    }
}
