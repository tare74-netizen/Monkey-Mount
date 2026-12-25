// SPDX-License-Identifier: GPL-3.0-or-later

use crate::protocol::*;
use crate::server_dispatch::{ConnectionContext, ServerDispatcher};

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub const CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let duration = deadline.saturating_duration_since(Instant::now());

    if duration.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "BNP2 connection deadline exceeded",
        ));
    }

    Ok(duration)
}

struct DeadlineReader<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream
            .set_read_timeout(Some(remaining(self.deadline)?))?;

        self.stream.read(buffer)
    }
}

struct DeadlineWriter<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Write for DeadlineWriter<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.stream
            .set_write_timeout(Some(remaining(self.deadline)?))?;

        self.stream.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

pub fn handle(mut stream: TcpStream, server: &ServerDispatcher) -> io::Result<()> {
    stream.set_nodelay(true)?;

    let mut connection = ConnectionContext::new();

    loop {
        let request = {
            let mut reader = DeadlineReader {
                stream: &mut stream,
                deadline: Instant::now() + CONNECTION_TIMEOUT,
            };

            match Request::read_from(&mut reader) {
                Ok(request) => request,

                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(());
                }

                Err(error) => return Err(error),
            }
        };

        let reply = server.execute_connection(&request, &mut connection);

        {
            let mut writer = DeadlineWriter {
                stream: &mut stream,
                deadline: Instant::now() + CONNECTION_TIMEOUT,
            };

            reply.write(&mut writer, request.id)?;
        }

        // Match legacy accounting: only successfully
        // transmitted OP3/OP5 payload bytes.
        if reply.status == STATUS_OK && matches!(request.op, OP_READ | OP_MIRROR_READ) {
            server.stats().record_sent(reply.body.len() as u64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RamCache;
    use crate::config::Config;
    use crate::reader::ReadEngine;

    use std::net::TcpListener;
    use std::sync::Arc;
    use std::thread;

    fn server() -> ServerDispatcher {
        let config = Config::default();

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(
            config.cache_bytes(),
        ))));

        ServerDispatcher::new(config, engine).unwrap()
    }

    fn frame(op: u32, id: u32, offset: u64, length: u32, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();

        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&op.to_be_bytes());
        bytes.extend_from_slice(&id.to_be_bytes());
        bytes.extend_from_slice(&offset.to_be_bytes());

        bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());

        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(payload);

        bytes
    }

    fn response(stream: &mut TcpStream) -> (u32, u32, u64, Vec<u8>) {
        let mut h = [0u8; RESPONSE_SIZE];

        stream.read_exact(&mut h).unwrap();

        assert_eq!(&h[..4], MAGIC);

        let status = u32::from_be_bytes(h[4..8].try_into().unwrap());

        let id = u32::from_be_bytes(h[8..12].try_into().unwrap());

        let value = u64::from_be_bytes(h[12..20].try_into().unwrap());

        let size = u32::from_be_bytes(h[20..24].try_into().unwrap()) as usize;

        assert!(size <= MAX_PAYLOAD);

        let mut body = vec![0u8; size];

        stream.read_exact(&mut body).unwrap();

        (status, id, value, body)
    }

    #[test]
    fn persistent_bnp2_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();

        let address = listener.local_addr().unwrap();

        let worker = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();

            handle(stream, &server())
        });

        let mut client = TcpStream::connect(address).unwrap();

        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        client.write_all(&frame(OP_CATALOG, 10, 0, 0, b"")).unwrap();

        let (status, id, value, body) = response(&mut client);

        assert_eq!(status, STATUS_OK);
        assert_eq!(id, 10);
        assert_eq!(value, 0);
        assert_eq!(body, b"[]");

        client
            .write_all(&frame(OP_READ, 11, 0, 4096, b"missing.pak"))
            .unwrap();

        let (status, id, _, body) = response(&mut client);

        assert_eq!(status, STATUS_NOT_FOUND);
        assert_eq!(id, 11);
        assert!(body.is_empty());

        client.write_all(&frame(OP_STATS, 12, 0, 0, b"")).unwrap();

        let (status, id, _, body) = response(&mut client);

        assert_eq!(status, STATUS_OK);
        assert_eq!(id, 12);

        let stats: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(stats["failures"], 1);
        assert_eq!(stats["network_bytes"], 0);

        drop(client);

        worker.join().unwrap().unwrap();
    }

    #[test]
    fn malformed_header_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();

        let address = listener.local_addr().unwrap();

        let worker = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();

            handle(stream, &server())
        });

        let mut client = TcpStream::connect(address).unwrap();

        let mut bytes = frame(OP_CATALOG, 1, 0, 0, b"");

        bytes[..4].copy_from_slice(b"BAD!");

        client.write_all(&bytes).unwrap();

        drop(client);

        let error = worker.join().unwrap().unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn expired_deadline_rejected() {
        let error = remaining(Instant::now() - Duration::from_secs(1)).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
