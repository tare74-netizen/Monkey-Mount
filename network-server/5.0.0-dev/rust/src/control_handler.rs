// SPDX-License-Identifier: GPL-3.0-or-later

use crate::control_dispatch::ControlDispatcher;
use crate::protocol::Request;

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let duration = deadline.saturating_duration_since(Instant::now());

    if duration.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "CONTROL deadline expired",
        ));
    }

    Ok(duration)
}

// Windows duplicated socket handles do not reliably wake another thread's
// blocked recv on shutdown. In the runtime only, poll nonblocking CONTROL
// I/O with the same absolute deadline and an explicit cancellation flag.
// Partial request/response progress remains in the existing protocol reader.
const STOP_POLL: Duration = Duration::from_millis(5);

fn poll_control<T>(
    deadline: Instant,
    stopping: &AtomicBool,
    mut operation: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    loop {
        if stopping.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "CONTROL stopping",
            ));
        }
        remaining(deadline)?;
        match operation() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(remaining(deadline)?.min(STOP_POLL));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

struct ControlReader<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
    stopping: Option<&'a AtomicBool>,
}

impl Read for ControlReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if cfg!(target_os = "windows") {
            if let Some(stopping) = self.stopping {
                return poll_control(self.deadline, stopping, || self.stream.read(buffer));
            }
        }
        self.stream
            .set_read_timeout(Some(remaining(self.deadline)?))?;

        self.stream.read(buffer)
    }
}

struct ControlWriter<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
    stopping: Option<&'a AtomicBool>,
}

impl Write for ControlWriter<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if cfg!(target_os = "windows") {
            if let Some(stopping) = self.stopping {
                return poll_control(self.deadline, stopping, || self.stream.write(buffer));
            }
        }
        self.stream
            .set_write_timeout(Some(remaining(self.deadline)?))?;

        self.stream.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

pub fn handle(stream: TcpStream, dispatcher: &ControlDispatcher) -> io::Result<()> {
    handle_with_timeout(stream, dispatcher, CONTROL_TIMEOUT)
}

pub(crate) fn handle_interruptible(
    stream: TcpStream,
    dispatcher: &ControlDispatcher,
    stopping: &AtomicBool,
) -> io::Result<()> {
    handle_impl(stream, dispatcher, CONTROL_TIMEOUT, Some(stopping))
}

fn handle_with_timeout(
    stream: TcpStream,
    dispatcher: &ControlDispatcher,
    timeout: Duration,
) -> io::Result<()> {
    handle_impl(stream, dispatcher, timeout, None)
}

fn handle_impl(
    mut stream: TcpStream,
    dispatcher: &ControlDispatcher,
    timeout: Duration,
    stopping: Option<&AtomicBool>,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    if cfg!(target_os = "windows") && stopping.is_some() {
        stream.set_nonblocking(true)?;
    }
    let peer = stream.peer_addr()?.ip();

    loop {
        let request = {
            let mut reader = ControlReader {
                stream: &mut stream,
                deadline: Instant::now() + timeout,
                stopping,
            };

            match Request::read_from(&mut reader) {
                Ok(request) => request,

                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(());
                }

                Err(error) => return Err(error),
            }
        };

        let id = request.id;

        let reply = dispatcher.execute_from(request, peer);

        let mut writer = ControlWriter {
            stream: &mut stream,
            deadline: Instant::now() + timeout,
            stopping,
        };

        reply.write(&mut writer, id)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::*;
    use crate::telemetry_queue::channel;

    use std::net::TcpListener;
    use std::sync::mpsc::TryRecvError;
    use std::thread;

    fn socket_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();

        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();

        let (server, _) = listener.accept().unwrap();

        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        client
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        (client, server)
    }

    fn frame(op: u32, id: u32, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();

        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&op.to_be_bytes());
        bytes.extend_from_slice(&id.to_be_bytes());
        bytes.extend_from_slice(&0u64.to_be_bytes());

        bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());

        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(payload);

        bytes
    }

    fn response(client: &mut TcpStream, expected_id: u32) -> u32 {
        let mut header = [0u8; RESPONSE_SIZE];

        client.read_exact(&mut header).unwrap();

        assert_eq!(&header[..4], MAGIC);

        assert_eq!(
            u32::from_be_bytes(header[8..12].try_into().unwrap()),
            expected_id
        );

        assert_eq!(&header[12..24], &[0u8; 12]);

        u32::from_be_bytes(header[4..8].try_into().unwrap())
    }

    #[test]
    fn persistent_control_connection() {
        let (tx, rx) = channel(4);
        let dispatcher = ControlDispatcher::new(tx);

        let (mut client, server) = socket_pair();

        let worker = thread::spawn(move || handle(server, &dispatcher));

        for id in 1..=3u32 {
            client
                .write_all(&frame(OP_TELEMETRY, id, &[id as u8]))
                .unwrap();

            assert_eq!(response(&mut client, id), STATUS_OK);
        }

        for id in 1..=3u8 {
            assert_eq!(rx.try_receive().unwrap(), vec![id]);
        }

        drop(client);

        worker.join().unwrap().unwrap();
    }

    #[test]
    fn data_requests_are_rejected() {
        let (tx, rx) = channel(4);
        let dispatcher = ControlDispatcher::new(tx);

        let (mut client, server) = socket_pair();

        let worker = thread::spawn(move || handle(server, &dispatcher));

        client.write_all(&frame(OP_CATALOG, 1, &[])).unwrap();

        assert_eq!(response(&mut client, 1), STATUS_INVALID);

        client
            .write_all(&frame(OP_READ, 2, b"fixture.pak"))
            .unwrap();

        assert_eq!(response(&mut client, 2), STATUS_INVALID);

        assert_eq!(rx.try_receive(), Err(TryRecvError::Empty));

        // A rejected DATA request cannot upgrade
        // this connection into a DATA connection.

        client.write_all(&frame(OP_TELEMETRY, 3, &[7])).unwrap();

        assert_eq!(response(&mut client, 3), STATUS_OK);

        assert_eq!(rx.try_receive().unwrap(), vec![7]);

        drop(client);

        worker.join().unwrap().unwrap();
    }

    #[test]
    fn full_queue_returns_overflow() {
        let (tx, rx) = channel(1);
        let dispatcher = ControlDispatcher::new(tx);

        let (mut client, server) = socket_pair();

        let worker = thread::spawn(move || handle(server, &dispatcher));

        client.write_all(&frame(OP_TELEMETRY, 1, &[1])).unwrap();

        assert_eq!(response(&mut client, 1), STATUS_OK);

        client.write_all(&frame(OP_TELEMETRY, 2, &[2])).unwrap();

        assert_eq!(response(&mut client, 2), STATUS_OVERFLOW);

        assert_eq!(rx.try_receive().unwrap(), vec![1]);

        drop(client);

        worker.join().unwrap().unwrap();
    }

    #[test]
    fn malformed_frame_closes_handler() {
        let (tx, rx) = channel(4);
        let dispatcher = ControlDispatcher::new(tx);

        let (mut client, server) = socket_pair();

        let worker = thread::spawn(move || handle(server, &dispatcher));

        let mut bytes = frame(OP_TELEMETRY, 1, &[1]);

        bytes[0] = 0;

        client.write_all(&bytes).unwrap();

        let error = worker.join().unwrap().unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        assert_eq!(rx.try_receive(), Err(TryRecvError::Disconnected));
    }

    #[test]
    fn idle_connection_times_out() {
        let (tx, _rx) = channel(4);
        let dispatcher = ControlDispatcher::new(tx);

        let (_client, server) = socket_pair();

        let error =
            handle_with_timeout(server, &dispatcher, Duration::from_millis(100)).unwrap_err();

        assert!(matches!(
            error.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn expired_deadline_is_rejected() {
        let error = remaining(Instant::now() - Duration::from_secs(1)).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
