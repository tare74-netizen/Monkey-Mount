// SPDX-License-Identifier: GPL-3.0-or-later

use crate::management_state::MANAGEMENT_PORT;
use serde_json::Value;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAX_HEADER: usize = 8192;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

type Snapshot = dyn Fn() -> io::Result<Value> + Send + Sync + 'static;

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

fn handle(stream: &mut TcpStream, snapshot: &Snapshot) -> io::Result<()> {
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

    let text = match std::str::from_utf8(&header) {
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

    if parts[0] != "GET" {
        return respond(
            stream,
            "405 Method Not Allowed",
            br#"{"error":"read only"}"#,
        );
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
                            let _ = handle(&mut stream, snapshot.as_ref());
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
