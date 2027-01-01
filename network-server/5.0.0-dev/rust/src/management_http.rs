use crate::management_library::LibraryManagement;
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::config::Config;
use crate::management_settings::ManagementSettings;
use crate::management_state::MANAGEMENT_PORT;
use serde_json::Value;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAX_HEADER: usize = 8192;
const MAX_BODY: usize = 256 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

type Snapshot = dyn Fn() -> io::Result<Value> + Send + Sync + 'static;
pub type LiveRegistry = std::sync::Mutex<crate::control_sync::SyncRegistry>;

fn respond(stream: &mut TcpStream, status: &str, body: &[u8]) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

/// Enumerate directories only. No file contents, configuration
/// changes, mounts or scans are performed by this endpoint.
fn browse_folders(request: &Value) -> io::Result<Value> {
    use std::path::{Component, Path};

    const MAX_DIRS: usize = 1024;
    const MAX_VISITED: usize = 8192;

    let invalid = || io::Error::new(
        io::ErrorKind::InvalidInput,
        "Invalid folder selection",
    );

    let object = request.as_object().ok_or_else(invalid)?;

    if object.len() != 1 {
        return Err(invalid());
    }

    let selection = object.get("path").ok_or_else(invalid)?;

    if selection.is_null() {
        let mut entries = Vec::new();

        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;

            let drives = unsafe { GetLogicalDrives() };

            if drives == 0 {
                return Err(io::Error::last_os_error());
            }

            for i in 0..26u32 {
                if drives & (1u32 << i) != 0 {
                    let path = format!("{}:\\", char::from(b'A' + i as u8));

                    entries.push(serde_json::json!({
                        "name": path,
                        "path": path
                    }));
                }
            }
        }

        #[cfg(not(windows))]
        {
            entries.push(serde_json::json!({
                "name": "/",
                "path": "/"
            }));
        }

        return Ok(serde_json::json!({
            "path": null,
            "parent": null,
            "entries": entries,
            "truncated": false
        }));
    }

    let selected = selection.as_str().ok_or_else(invalid)?;

    if selected.is_empty()
        || selected.len() > 4096
        || selected.contains('\0')
    {
        return Err(invalid());
    }

    let path = Path::new(selected);

    if !path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(invalid());
    }

    let mut list = Vec::<(String, String)>::new();
    let mut truncated = false;

    for (index, item) in std::fs::read_dir(path)?.enumerate() {
        if index >= MAX_VISITED || list.len() >= MAX_DIRS {
            truncated = true;
            break;
        }

        let Ok(item) = item else { continue };

        // Do not follow symbolic links while enumerating.
        let Ok(kind) = item.file_type() else { continue };

        if !kind.is_dir() {
            continue;
        }

        let name = item.file_name();
        let full = item.path();

        let (Some(name), Some(full)) =
            (name.to_str(), full.to_str())
        else {
            continue;
        };

        if full.len() <= 4096 {
            list.push((name.to_owned(), full.to_owned()));
        }
    }

    list.sort_by(|a, b| {
        a.0.to_lowercase().cmp(&b.0.to_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });

    let entries: Vec<Value> = list.into_iter()
        .map(|(name, path)| serde_json::json!({
            "name": name,
            "path": path
        }))
        .collect();

    let parent = path.parent()
        .filter(|p| p.is_absolute())
        .and_then(Path::to_str);

    Ok(serde_json::json!({
        "path": selected,
        "parent": parent,
        "entries": entries,
        "truncated": truncated
    }))
}

fn handle(
    stream: &mut TcpStream,
    snapshot: &Snapshot,
    settings: Option<&ManagementSettings>,
    library: Option<&LibraryManagement>,
    ssd_settings: Option<&crate::ssd_settings::Store>,
    live_registry: Option<&LiveRegistry>,
) -> io::Result<()> {
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;

    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut header = Vec::with_capacity(1024);
    let mut buf = [0u8; 1024];

    loop {
        if header.len() >= MAX_HEADER {
            return respond(
                stream,
                "431 Request Header Fields Too Large",
                br#"{"error":"header too large"}"#,
            );
        }

        let remaining = deadline.saturating_duration_since(Instant::now());

        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTP request timeout",
            ));
        }

        stream.set_read_timeout(Some(remaining))?;

        let limit = buf.len().min(MAX_HEADER - header.len());
        let n = stream.read(&mut buf[..limit])?;

        if n == 0 {
            return Ok(());
        }

        header.extend_from_slice(&buf[..n]);

        if header.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }

    let header_end = header.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;

    let text = match std::str::from_utf8(&header[..header_end]) {
        Ok(text) => text,
        Err(_) => {
            return respond(stream, "400 Bad Request", br#"{"error":"invalid request"}"#);
        }
    };

    let line = text.lines().next().unwrap_or("");
    let parts: Vec<_> = line.split_ascii_whitespace().collect();

    if parts.len() != 3 || !matches!(parts[2], "HTTP/1.0" | "HTTP/1.1") {
        return respond(stream, "400 Bad Request", br#"{"error":"invalid request"}"#);
    }

    let mut headers = std::collections::BTreeMap::new();

    for line in text.lines().skip(1).filter(|l| !l.is_empty()) {
        let Some((name, value)) = line.split_once(':') else {
            return respond(stream, "400 Bad Request", br#"{"error":"invalid header"}"#);
        };

        if headers
            .insert(name.to_ascii_lowercase(), value.trim())
            .is_some()
        {
            return respond(
                stream,
                "400 Bad Request",
                br#"{"error":"duplicate header"}"#,
            );
        }
    }

    let port = stream.local_addr()?.port();
    let local_host = format!("localhost:{port}");
    let local_ip = format!("127.0.0.1:{port}");

    let host = headers.get("host").copied().unwrap_or("");

    if !matches!(host, "localhost" | "127.0.0.1") && host != local_host && host != local_ip {
        return respond(stream, "403 Forbidden", br#"{"error":"invalid host"}"#);
    }

    if let Some(origin) = headers.get("origin") {
        if *origin != format!("http://{local_host}") && *origin != format!("http://{local_ip}") {
            return respond(stream, "403 Forbidden", br#"{"error":"invalid origin"}"#);
        }
    }

    if headers.contains_key("transfer-encoding") {
        return respond(
            stream,
            "400 Bad Request",
            br#"{"error":"transfer encoding unsupported"}"#,
        );
    }

    if matches!(parts[1], "/api/scan" | "/api/clear-cache" | "/api/folders") {
        let Some(library) = library else {
            return respond(
                stream,
                "404 Not Found",
                br#"{"error":"library management unavailable"}"#,
            );
        };

        if parts[0] == "GET" && parts[1] == "/api/scan" {
            let body = serde_json::to_vec(&library.status()).map_err(io::Error::other)?;

            return respond(stream, "200 OK", &body);
        }

        if parts[0] == "GET" && parts[1] == "/api/folders" {
            let Some(settings) = settings else {
                return respond(
                    stream,
                    "503 Service Unavailable",
                    br#"{"error":"settings unavailable"}"#,
                );
            };

            let saved = settings.snapshot()?;
            let state = snapshot()?;

            let body = serde_json::to_vec(&serde_json::json!({
                "active": state["running"]["roots"],
                "saved": saved.roots
            }))
            .map_err(io::Error::other)?;

            return respond(stream, "200 OK", &body);
        }

        if parts[0] != "POST" || parts[1] == "/api/folders" {
            return respond(
                stream,
                "405 Method Not Allowed",
                br#"{"error":"method not allowed"}"#,
            );
        }

        if headers.get("x-monkey-management").copied() != Some("1") {
            return respond(
                stream,
                "403 Forbidden",
                br#"{"error":"management header required"}"#,
            );
        }

        if headers
            .get("content-length")
            .copied()
            .is_some_and(|v| v != "0")
            || header.len() != header_end
        {
            return respond(
                stream,
                "400 Bad Request",
                br#"{"error":"request body not allowed"}"#,
            );
        }

        if parts[1] == "/api/scan" {
            let result = match settings {
                Some(settings) => match settings.snapshot() {
                    Ok(candidate) => library.start_saved_scan(candidate),
                    Err(error) => Err(error),
                },
                None => library.start_scan(),
            };

            return match result {
                Ok(started) => {
                    let body = serde_json::to_vec(&serde_json::json!({
                        "started": started,
                        "status": library.status()
                    }))
                    .map_err(io::Error::other)?;

                    respond(stream, "200 OK", &body)
                }
                Err(_) => respond(
                    stream,
                    "503 Service Unavailable",
                    br#"{"error":"scan could not start"}"#,
                ),
            };
        }

        library.clear_cache();

        return respond(stream, "200 OK", br#"{"cleared":true}"#);
    }

    if parts[0] == "POST"
        && matches!(parts[1], "/api/settings" | "/api/browse-folders" | "/api/ssd-settings" | "/api/runtime-settings")
    {
        let Some(settings) = settings else {
            return respond(
                stream,
                "405 Method Not Allowed",
                br#"{"error":"read only"}"#,
            );
        };

        if headers.get("content-type").copied() != Some("application/json") {
            return respond(
                stream,
                "415 Unsupported Media Type",
                br#"{"error":"JSON required"}"#,
            );
        }

        if headers.get("x-monkey-management").copied() != Some("1") {
            return respond(
                stream,
                "403 Forbidden",
                br#"{"error":"management header required"}"#,
            );
        }

        let Some(length) = headers
            .get("content-length")
            .and_then(|v| v.parse::<usize>().ok())
        else {
            return respond(
                stream,
                "411 Length Required",
                br#"{"error":"content length required"}"#,
            );
        };

        if length == 0 || length > MAX_BODY {
            return respond(
                stream,
                "413 Payload Too Large",
                br#"{"error":"invalid body size"}"#,
            );
        }

        let mut body = header[header_end..].to_vec();

        if body.len() > length {
            return respond(
                stream,
                "400 Bad Request",
                br#"{"error":"unexpected body data"}"#,
            );
        }

        while body.len() < length {
            let remaining = deadline.saturating_duration_since(Instant::now());

            if remaining.is_zero() {
                return respond(
                    stream,
                    "408 Request Timeout",
                    br#"{"error":"body timeout"}"#,
                );
            }

            stream.set_read_timeout(Some(remaining))?;

            let limit = buf.len().min(length - body.len());
            let n = stream.read(&mut buf[..limit])?;

            if n == 0 {
                return respond(stream, "400 Bad Request", br#"{"error":"incomplete body"}"#);
            }

            body.extend_from_slice(&buf[..n]);
        }

        let value: Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(_) => {
                return respond(stream, "400 Bad Request", br#"{"error":"invalid JSON"}"#);
            }
        };

        if parts[1] == "/api/runtime-settings" {
            if !stream.peer_addr()?.ip().is_loopback() {
                return respond(stream, "403 Forbidden", br#"{"error":"local management required"}"#);
            }
            let Some(registry) = live_registry else {
                return respond(stream, "503 Service Unavailable", br#"{"error":"CONTROL unavailable"}"#);
            };
            let Ok(mut registry) = registry.try_lock() else {
                return respond(stream, "409 Conflict", br#"{"error":"CONTROL busy; retry"}"#);
            };
            let result = registry.issue_live_settings(&body, Instant::now());
            drop(registry);
            return match result {
                Ok(value) => respond(stream, "202 Accepted", &serde_json::to_vec(&value).map_err(io::Error::other)?),
                Err(e) if e.kind() == io::ErrorKind::InvalidInput =>
                    respond(stream, "400 Bad Request", br#"{"error":"invalid live settings"}"#),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock =>
                    respond(stream, "409 Conflict", br#"{"error":"session changed, unsupported mode or command pending"}"#),
                Err(_) => respond(stream, "503 Service Unavailable", br#"{"error":"CONTROL unavailable"}"#),
            };
        }

        if parts[1] == "/api/ssd-settings" {
            let Some(store) = ssd_settings else {
                return respond(stream, "503 Service Unavailable", br#"{"error":"SSD settings unavailable"}"#);
            };
            return match store.exchange(&body) {
                Ok(value) => respond(stream, "200 OK", &serde_json::to_vec(&value).map_err(io::Error::other)?),
                Err(e) if e.kind() == io::ErrorKind::InvalidInput =>
                    respond(stream, "400 Bad Request", br#"{"error":"invalid SSD title settings"}"#),
                Err(_) => respond(stream, "500 Internal Server Error", br#"{"error":"SSD settings storage failed"}"#),
            };
        }

        if parts[1] == "/api/browse-folders" {
            if !stream.peer_addr()?.ip().is_loopback() {
                return respond(
                    stream,
                    "403 Forbidden",
                    br#"{"error":"local management required"}"#,
                );
            }

            return match browse_folders(&value) {
                Ok(result) => {
                    let body = serde_json::to_vec(&result)
                        .map_err(io::Error::other)?;

                    respond(stream, "200 OK", &body)
                }
                Err(_) => respond(
                    stream,
                    "400 Bad Request",
                    br#"{"error":"Cannot open the selected folder"}"#,
                ),
            };
        }

        // Require a complete configuration, not a partial replacement.
        let expected = serde_json::to_value(Config::default()).map_err(io::Error::other)?;

        let complete = match (value.as_object(), expected.as_object()) {
            (Some(actual), Some(expected)) => {
                actual.len() == expected.len()
                    && expected.keys().all(|key| actual.contains_key(key))
            }
            _ => false,
        };

        if !complete {
            return respond(
                stream,
                "400 Bad Request",
                br#"{"error":"complete configuration required"}"#,
            );
        }

        let candidate: Config = match serde_json::from_value(value) {
            Ok(config) => config,
            Err(_) => {
                return respond(
                    stream,
                    "400 Bad Request",
                    br#"{"error":"invalid configuration"}"#,
                );
            }
        };

        if candidate.port == MANAGEMENT_PORT {
            return respond(
                stream,
                "400 Bad Request",
                br#"{"error":"DATA and MANAGEMENT ports conflict"}"#,
            );
        }

        if let Err(error) = candidate.validate() {
            let body = serde_json::to_vec(&serde_json::json!({"error": error.to_string()}))
                .map_err(io::Error::other)?;

            return respond(stream, "400 Bad Request", &body);
        }

        return match settings.update(candidate) {
            Ok(changed) => {
                let body = serde_json::to_vec(&serde_json::json!({
                    "saved": true,
                    "changed": changed
                }))
                .map_err(io::Error::other)?;

                respond(stream, "200 OK", &body)
            }
            Err(_) => respond(
                stream,
                "503 Service Unavailable",
                br#"{"error":"settings save failed"}"#,
            ),
        };
    }

    if parts[0] != "GET" {
        return respond(
            stream,
            "405 Method Not Allowed",
            br#"{"error":"method not allowed"}"#,
        );
    }

    if parts[1] == "/api/settings" {
        return match settings {
            Some(settings) => match settings.snapshot() {
                Ok(config) => {
                    let body = serde_json::to_vec(&config).map_err(io::Error::other)?;

                    respond(stream, "200 OK", &body)
                }
                Err(_) => respond(
                    stream,
                    "503 Service Unavailable",
                    br#"{"error":"settings unavailable"}"#,
                ),
            },
            None => respond(
                stream,
                "404 Not Found",
                br#"{"error":"settings unavailable"}"#,
            ),
        };
    }

    if parts[1] == "/" {
        let body = include_bytes!("../ui/index.html");

        write!(
            stream,
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/html; charset=utf-8\r\n\
             Content-Length: {}\r\n\
             Cache-Control: no-store\r\n\
             X-Content-Type-Options: nosniff\r\n\
             X-Frame-Options: DENY\r\n\
             Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'\r\n\
             Connection: close\r\n\r\n",
            body.len()
        )?;

        return stream.write_all(body);
    }

    match parts[1] {
        "/api/state" => match snapshot() {
            Ok(value) => {
                let body = serde_json::to_vec(&value).map_err(io::Error::other)?;

                respond(stream, "200 OK", &body)
            }
            Err(_) => respond(
                stream,
                "503 Service Unavailable",
                br#"{"error":"state unavailable"}"#,
            ),
        },

        _ => respond(stream, "404 Not Found", br#"{"error":"not found"}"#),
    }
}

pub struct ManagementHttp {
    address: SocketAddr,
    stopping: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ManagementHttp {
    pub fn start<F>(snapshot: F) -> io::Result<Self>
    where
        F: Fn() -> io::Result<Value> + Send + Sync + 'static,
    {
        Self::start_on(MANAGEMENT_PORT, snapshot)
    }

    pub fn start_on<F>(port: u16, snapshot: F) -> io::Result<Self>
    where
        F: Fn() -> io::Result<Value> + Send + Sync + 'static,
    {
        Self::start_internal(port, snapshot, None, None, None, None)
    }

    pub fn start_with_settings<F>(
        port: u16,
        snapshot: F,
        settings: Arc<ManagementSettings>,
    ) -> io::Result<Self>
    where
        F: Fn() -> io::Result<Value> + Send + Sync + 'static,
    {
        Self::start_internal(port, snapshot, Some(settings), None, None, None)
    }

    pub fn start_with_library<F>(
        port: u16,
        snapshot: F,
        settings: Arc<ManagementSettings>,
        library: Arc<LibraryManagement>,
    ) -> io::Result<Self>
    where
        F: Fn() -> io::Result<Value> + Send + Sync + 'static,
    {
        Self::start_internal(port, snapshot, Some(settings), Some(library), None, None)
    }

    pub fn start_with_library_and_ssd_settings<F>(
        port: u16, snapshot: F, settings: Arc<ManagementSettings>,
        library: Arc<LibraryManagement>, ssd_settings: Arc<crate::ssd_settings::Store>,
    ) -> io::Result<Self>
    where F: Fn() -> io::Result<Value> + Send + Sync + 'static,
    {
        Self::start_internal(port, snapshot, Some(settings), Some(library), Some(ssd_settings), None)
    }

    pub fn start_with_runtime_controls<F>(
        port: u16, snapshot: F, settings: Arc<ManagementSettings>,
        library: Arc<LibraryManagement>, ssd_settings: Arc<crate::ssd_settings::Store>,
        live_registry: Option<Arc<LiveRegistry>>,
    ) -> io::Result<Self>
    where F: Fn() -> io::Result<Value> + Send + Sync + 'static,
    {
        Self::start_internal(port, snapshot, Some(settings), Some(library),
            Some(ssd_settings), live_registry)
    }

    fn start_internal<F>(
        port: u16,
        snapshot: F,
        settings: Option<Arc<ManagementSettings>>,
        library: Option<Arc<LibraryManagement>>,
        ssd_settings: Option<Arc<crate::ssd_settings::Store>>,
        live_registry: Option<Arc<LiveRegistry>>,
    ) -> io::Result<Self>
    where
        F: Fn() -> io::Result<Value> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        listener.set_nonblocking(true)?;

        let address = listener.local_addr()?;
        let stopping = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stopping);

        let snapshot: Arc<Snapshot> = Arc::new(snapshot);

        let worker = thread::Builder::new()
            .name("management-http".into())
            .spawn(move || {
                while !flag.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            // Windows may inherit nonblocking mode from the
                            // listener. The HTTP handler owns a bounded
                            // blocking request/write deadline on every host.
                            if stream.set_nonblocking(false).is_err() {
                                continue;
                            }
                            let _ = handle(
                                &mut stream,
                                snapshot.as_ref(),
                                settings.as_deref(),
                                library.as_deref(),
                                ssd_settings.as_deref(),
                                live_registry.as_deref(),
                            );
                        }

                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                        }

                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self {
            address,
            stopping,
            worker: Some(worker),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    pub fn stop(&mut self) -> io::Result<()> {
        self.stopping.store(true, Ordering::Release);

        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| io::Error::other("Management worker panicked"))?;
        }

        Ok(())
    }
}

impl Drop for ManagementHttp {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn server() -> ManagementHttp {
        ManagementHttp::start_on(0, || {
            Ok(json!({
                "engine": "rust",
                "stats": {"network_bytes": 4096}
            }))
        })
        .unwrap()
    }

    fn request(server: &ManagementHttp, request: &[u8]) -> String {
        let mut stream = TcpStream::connect(server.local_addr()).unwrap();

        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        stream.write_all(request).unwrap();

        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();

        response
    }

    #[test]
    fn management_waits_for_request_after_accept() {
        let server = server();
        let mut stream = TcpStream::connect(server.local_addr()).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        // Force accept to occur before the first bytes arrive.
        thread::sleep(Duration::from_millis(100));
        stream.write_all(b"GET /api/state HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        // A later browser request must still be served independently.
        assert!(request(&server, b"GET /api/state HTTP/1.1\r\nHost: localhost\r\n\r\n").starts_with("HTTP/1.1 200 OK"));
    }

    #[test]
    fn embedded_dashboard_returns_html() {
        let server = server();

        let response = request(&server, b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n");

        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("Content-Type: text/html"));
        assert!(response.contains("X-Frame-Options: DENY"));
        assert!(response.contains("Content-Security-Policy:"));
        assert!(response.contains("img-src data:;"));

        let body = response.split_once("\r\n\r\n").unwrap().1;

        assert_eq!(body, include_str!("../ui/index.html"));
        assert!(body.contains("Monkey Network Server"));
        assert!(body.contains("/api/state"));
    }

    #[test]
    fn dashboard_rejects_external_host() {
        let server = server();

        let response = request(&server, b"GET / HTTP/1.1\r\nHost: external.example\r\n\r\n");

        assert!(response.starts_with("HTTP/1.1 403"));
    }

    #[test]
    fn dashboard_rejects_post() {
        let server = server();

        let response = request(&server, b"POST / HTTP/1.1\r\nHost: localhost\r\n\r\n");

        assert!(response.starts_with("HTTP/1.1 405"));
    }

    #[test]
    fn state_returns_json() {
        let server = server();

        let response = request(
            &server,
            b"GET /api/state HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );

        assert!(response.starts_with("HTTP/1.1 200 OK"));

        let body = response.split_once("\r\n\r\n").unwrap().1;
        let value: Value = serde_json::from_str(body).unwrap();

        assert_eq!(value["engine"], "rust");
        assert_eq!(value["stats"]["network_bytes"], 4096);
    }

    #[test]
    fn unknown_route_is_rejected() {
        let server = server();

        let response = request(&server, b"GET /missing HTTP/1.1\r\nHost: localhost\r\n\r\n");

        assert!(response.starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn writes_are_rejected() {
        let server = server();

        let response = request(
            &server,
            b"POST /api/settings HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );

        assert!(response.starts_with("HTTP/1.1 405"));
    }

    #[test]
    fn malformed_request_is_rejected() {
        let server = server();

        let response = request(&server, b"INVALID\r\n\r\n");

        assert!(response.starts_with("HTTP/1.1 400"));
    }

    #[test]
    fn unavailable_state_is_reported() {
        let server = ManagementHttp::start_on(0, || Err(io::Error::other("fixture"))).unwrap();

        let response = request(
            &server,
            b"GET /api/state HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );

        assert!(response.starts_with("HTTP/1.1 503"));
    }

    #[test]
    fn listener_is_local_only() {
        let server = server();
        assert!(server.local_addr().ip().is_loopback());
    }

    #[test]
    fn shutdown_releases_listener() {
        let mut server = server();
        let address = server.local_addr();

        server.stop().unwrap();

        let _listener = TcpListener::bind(address).unwrap();
    }

    #[test]
    fn occupied_port_is_rejected() {
        let server = server();

        assert!(ManagementHttp::start_on(server.local_addr().port(), || Ok(json!({})),).is_err());
    }
}

#[cfg(test)]
mod settings_http_tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        server: ManagementHttp,
        path: PathBuf,
        settings: Arc<ManagementSettings>,
    }

    impl Fixture {
        fn new() -> Self {
            Self::with_live(None)
        }

        fn with_live(live: Option<Arc<LiveRegistry>>) -> Self {
            let dir = loop {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                let dir = std::env::temp_dir()
                    .join(format!("monkey-http-settings-{}-{id}", std::process::id()));

                match std::fs::create_dir(&dir) {
                    Ok(()) => break dir,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => panic!("{e}"),
                }
            };

            let path = dir.join("config.json");

            let settings =
                Arc::new(ManagementSettings::new(path.clone(), Config::default()).unwrap());

            let pending = Arc::clone(&settings);

            let server = ManagementHttp::start_internal(
                0,
                move || {
                    let saved = pending.snapshot()?;
                    Ok(serde_json::json!({
                        "restart_required": saved != Config::default(),
                        "settings": saved
                    }))
                },
                Some(Arc::clone(&settings)),
                None, None, live,
            )
            .unwrap();

            Self {
                server,
                path,
                settings,
            }
        }

        fn request(&self, bytes: &[u8]) -> String {
            let mut stream = TcpStream::connect(self.server.local_addr()).unwrap();

            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();

            stream.write_all(bytes).unwrap();

            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();

            response
        }

        fn post(&self, body: &[u8], extra: &str) -> String {
            let mut request = format!(
                "POST /api/settings HTTP/1.1\r\n\
                 Host: localhost\r\n\
                 Content-Type: application/json\r\n\
                 X-Monkey-Management: 1\r\n\
                 Content-Length: {}\r\n\
                 {}\r\n",
                body.len(),
                extra
            )
            .into_bytes();

            request.extend_from_slice(body);

            self.request(&request)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.server.stop();
            let _ = std::fs::remove_dir_all(self.path.parent().unwrap());
        }
    }

    #[test]
    fn live_settings_http_requires_management_header_and_queues_exact_session() {
        use crate::control_wire::*;
        let registry=Arc::new(LiveRegistry::new(crate::control_sync::SyncRegistry::default()));
        let r=SyncRequest {
            archive:[7;16], session:11, sequence:1, ack_id:0, ack_state:ACK_NONE,
            active_mode:2, usb_state:2, learning_mode:1, used_blocks:0,
            min_mib:256, target_mib:256, max_mib:32768, free_bytes:UNKNOWN_U64,
            build_done:0, build_total:0, root:b"fixture",
        };
        let policy=PolicySnapshot {
            ssd_enabled:true, update_during_game:true, automatic_mode:false,
            cache_writable:false, lan_source:SOURCE_UNKNOWN, usb_source:SOURCE_UNKNOWN,
            lan_lanes:4, usb_adaptive:SETTING_UNKNOWN, min_mib:256, initial_mib:256, max_mib:32768,
        };
        let mut bytes=[0;MAX_BODY];
        let n=r.encode_with_policy(&policy,&mut bytes).unwrap();
        let peer="127.0.0.1".parse().unwrap();
        registry.lock().unwrap().exchange(peer,&bytes[..n],Instant::now()).unwrap();
        let f=Fixture::with_live(Some(Arc::clone(&registry)));
        let body=serde_json::to_vec(&serde_json::json!({
            "session":"11","archive":"07".repeat(16),"root":"fixture",
            "kind":"source_roles","usb_reader":true,"usb_filler":false,"ssd_assist":true
        })).unwrap();
        let request=|header: &str| {
            let mut req=format!(
                "POST /api/runtime-settings HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n{header}Content-Length: {}\r\n\r\n",body.len()
            ).into_bytes();
            req.extend_from_slice(&body);
            f.request(&req)
        };
        assert!(request("").starts_with("HTTP/1.1 403 Forbidden"));
        assert!(request("X-Monkey-Management: 1\r\n").starts_with("HTTP/1.1 202 Accepted"));
        assert!(request("X-Monkey-Management: 1\r\n").starts_with("HTTP/1.1 409 Conflict"));
        let reply=registry.lock().unwrap().exchange(peer,&bytes[..n],Instant::now()).unwrap();
        assert_eq!(reply.command,CMD_SOURCE_ROLES);
        assert_eq!(decode_source_roles(reply.argument),Some((true,false,true)));
    }

    fn browse_request(
        f: &Fixture,
        value: Value,
        management_header: bool,
        origin: &str,
    ) -> String {
        let body = serde_json::to_vec(&value).unwrap();

        let header = if management_header {
            "X-Monkey-Management: 1\r\n"
        } else {
            ""
        };

        let mut packet = format!(
            "POST /api/browse-folders HTTP/1.1\r\n\
             Host: localhost\r\n\
             Content-Type: application/json\r\n\
             {}{}Content-Length: {}\r\n\r\n",
            header, origin, body.len()
        ).into_bytes();

        packet.extend_from_slice(&body);

        f.request(&packet)
    }

    #[test]
    fn folder_browser_http_lists_only_directories() {
        let f = Fixture::new();
        let root = f.path.parent().unwrap();

        std::fs::create_dir(root.join("Games")).unwrap();
        std::fs::create_dir(root.join("Archives")).unwrap();
        std::fs::write(root.join("not-a-folder.txt"), b"fixture").unwrap();

        let response = browse_request(
            &f,
            serde_json::json!({"path": root}),
            true,
            "",
        );

        assert!(response.starts_with("HTTP/1.1 200"));

        let body = response.split_once("\r\n\r\n").unwrap().1;
        let result: Value = serde_json::from_str(body).unwrap();

        let names: Vec<_> = result["entries"].as_array().unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();

        assert_eq!(names, vec!["Archives", "Games"]);

        assert_eq!(f.settings.snapshot().unwrap(), Config::default());
    }

    #[test]
    fn folder_browser_http_lists_roots() {
        let f = Fixture::new();

        let response = browse_request(
            &f,
            serde_json::json!({"path": null}),
            true,
            "",
        );

        assert!(response.starts_with("HTTP/1.1 200"));

        let result: Value = serde_json::from_str(
            response.split_once("\r\n\r\n").unwrap().1
        ).unwrap();

        let roots = result["entries"].as_array().unwrap();

        assert!(!roots.is_empty());

        for row in roots {
            assert!(std::path::Path::new(
                row["path"].as_str().unwrap()
            ).is_absolute());
        }
    }

    #[test]
    fn folder_browser_http_requires_local_management_header() {
        let f = Fixture::new();
        let query = serde_json::json!({"path": null});

        assert!(browse_request(
            &f, query.clone(), false, ""
        ).starts_with("HTTP/1.1 403"));

        assert!(browse_request(
            &f,
            query,
            true,
            "Origin: https://example.com\r\n",
        ).starts_with("HTTP/1.1 403"));
    }

    #[test]
    fn folder_browser_http_rejects_invalid_paths() {
        let f = Fixture::new();

        assert!(browse_request(
            &f,
            serde_json::json!({"path": "relative/path"}),
            true,
            "",
        ).starts_with("HTTP/1.1 400"));

        assert!(browse_request(
            &f,
            serde_json::json!({"path": 123}),
            true,
            "",
        ).starts_with("HTTP/1.1 400"));
    }

    #[test]
    fn reads_current_settings() {
        let f = Fixture::new();

        let response = f.request(b"GET /api/settings HTTP/1.1\r\nHost: localhost\r\n\r\n");

        assert!(response.starts_with("HTTP/1.1 200"));

        let body = response.split_once("\r\n\r\n").unwrap().1;
        let config: Config = serde_json::from_str(body).unwrap();

        assert_eq!(config, Config::default());
    }

    #[test]
    fn saves_complete_configuration() {
        let f = Fixture::new();

        let config = Config {
            connections: 8,
            ..Config::default()
        };

        let body = serde_json::to_vec(&config).unwrap();

        assert!(f.post(&body, "").starts_with("HTTP/1.1 200"));

        assert_eq!(Config::load(&f.path).unwrap(), config);
        assert_eq!(f.settings.snapshot().unwrap(), config);

        let state = f.request(b"GET /api/state HTTP/1.1\r\nHost: localhost\r\n\r\n");

        let value: Value = serde_json::from_str(state.split_once("\r\n\r\n").unwrap().1).unwrap();

        assert_eq!(value["restart_required"], true);
    }

    #[test]
    fn rejects_invalid_configuration() {
        let f = Fixture::new();

        let config = Config {
            connections: 0,
            ..Config::default()
        };

        let body = serde_json::to_vec(&config).unwrap();

        assert!(f.post(&body, "").starts_with("HTTP/1.1 400"));
        assert!(!f.path.exists());
    }

    #[test]
    fn rejects_partial_configuration() {
        let f = Fixture::new();

        assert!(
            f.post(br#"{"connections":8}"#, "")
                .starts_with("HTTP/1.1 400")
        );

        assert!(!f.path.exists());
    }

    #[test]
    fn rejects_foreign_host() {
        let f = Fixture::new();

        let response = f.request(b"GET /api/state HTTP/1.1\r\nHost: example.com\r\n\r\n");

        assert!(response.starts_with("HTTP/1.1 403"));
    }

    #[test]
    fn rejects_foreign_origin() {
        let f = Fixture::new();
        let body = serde_json::to_vec(&Config::default()).unwrap();

        assert!(
            f.post(&body, "Origin: https://example.com\r\n")
                .starts_with("HTTP/1.1 403")
        );

        assert!(!f.path.exists());
    }

    #[test]
    fn rejects_missing_management_header() {
        let f = Fixture::new();

        let response = f.request(
            b"POST /api/settings HTTP/1.1\r\n\
              Host: localhost\r\n\
              Content-Type: application/json\r\n\
              Content-Length: 2\r\n\r\n{}",
        );

        assert!(response.starts_with("HTTP/1.1 403"));
    }

    #[test]
    fn rejects_oversized_body() {
        let f = Fixture::new();

        let response = f.request(
            b"POST /api/settings HTTP/1.1\r\n\
              Host: localhost\r\n\
              Content-Type: application/json\r\n\
              X-Monkey-Management: 1\r\n\
              Content-Length: 262145\r\n\r\n",
        );

        assert!(response.starts_with("HTTP/1.1 413"));
    }

    #[test]
    fn rejects_management_port_conflict() {
        let f = Fixture::new();

        let config = Config {
            port: MANAGEMENT_PORT,
            ..Config::default()
        };

        let body = serde_json::to_vec(&config).unwrap();

        assert!(f.post(&body, "").starts_with("HTTP/1.1 400"));
    }

    #[test]
    fn failed_save_keeps_previous_state() {
        let f = Fixture::new();

        std::fs::create_dir(&f.path).unwrap();

        let config = Config {
            connections: 8,
            ..Config::default()
        };

        let body = serde_json::to_vec(&config).unwrap();

        assert!(f.post(&body, "").starts_with("HTTP/1.1 503"));

        assert_eq!(f.settings.snapshot().unwrap(), Config::default());
    }
}
