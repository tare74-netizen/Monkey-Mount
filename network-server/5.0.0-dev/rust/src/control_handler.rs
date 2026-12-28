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
    let mut source_session: Option<crate::control_stream::Session> = None;
    let mut bound: Option<([u8; 16], u64, Vec<u8>)> = None;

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

        // A negotiated stream record is strictly one-way. Never put a
        // response on this socket: that would corrupt the next legacy
        // CONTROL response. Invalid stream data closes the connection.
        if request.op == crate::control_stream::OP_STREAM_RECORD {
            let session = source_session.as_mut().ok_or_else(||
                io::Error::new(io::ErrorKind::InvalidData, "CONTROL stream not negotiated"))?;
            let payload = session.decode(&request)?;
            match dispatcher.submit_stream(payload) {
                crate::telemetry_queue::SubmitResult::Accepted
                | crate::telemetry_queue::SubmitResult::Full => continue,
                _ => return Err(io::Error::other("CONTROL telemetry queue unavailable")),
            }
        }

        let reply = if request.op == crate::control_stream::OP_STREAM_OPEN {
            // Bind the stream to a successful game CONTROL_SYNC on THIS
            // socket (same peer, archive, root and session). No new lease
            // or optimization permission is granted by stream negotiation.
            match crate::control_stream::Session::open(&request) {
                Ok(session) if source_session.is_none() && bound.as_ref().is_some_and(
                    |(archive, id, root)| session.archive() == archive
                        && session.id() == *id && session.root() == root.as_slice()
                ) => {
                    source_session = Some(session);
                    crate::data_dispatch::Reply::ok(0, Vec::new())
                }
                _ => crate::data_dispatch::Reply::error(crate::protocol::STATUS_INVALID),
            }
        } else {
            // Preserve all legacy control calls, including OP9.
            let reported = if request.op == crate::protocol::OP_CONTROL_SYNC {
                crate::control_wire::decode_request(&request.payload)
                    .filter(|r| r.active_mode != crate::control_wire::MODE_PREPARATION)
                    .map(|r| (r.archive, r.session, r.root.to_vec()))
            } else { None };
            let sync = request.op == crate::protocol::OP_CONTROL_SYNC;
            let response = dispatcher.execute_from(request, peer);
            if sync && response.status == crate::protocol::STATUS_OK {
                if bound != reported {
                    source_session = None;
                }
                bound = reported;
            }
            response
        };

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

    fn stream_sync(client: &mut TcpStream) {stream_sync_version(client,false)}
    fn stream_sync_version(client: &mut TcpStream, diagnostic:bool) {
        use crate::control_wire::{SyncRequest, UNKNOWN_U32, UNKNOWN_U64, MAX_BODY};
        let sync = SyncRequest {
            archive: [42;16], session: 123, sequence: 1, ack_id: 0,
            ack_state: 0, active_mode: 2, usb_state: 2, learning_mode: 0,
            used_blocks: UNKNOWN_U32, min_mib: 0, target_mib: 0,
            max_mib: 0, free_bytes: UNKNOWN_U64, build_done: 0,
            build_total: 0, root: b"root",
        };
        let mut b=[0;MAX_BODY];
        let n=sync.encode(&mut b).unwrap();
        client.write_all(&frame(OP_CONTROL_SYNC, 10, &b[..n])).unwrap();
        let mut reply=[0;RESPONSE_SIZE];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(&reply[..4],MAGIC);
        assert_eq!(u32::from_be_bytes(reply[4..8].try_into().unwrap()),STATUS_OK);
        assert_eq!(u32::from_be_bytes(reply[8..12].try_into().unwrap()),10);
        let n=u32::from_be_bytes(reply[20..24].try_into().unwrap()) as usize;
        assert_eq!(n,crate::control_wire::REPLY_LEN);
        client.read_exact(&mut vec![0;n]).unwrap();
        let mut request=crate::control_stream::tests::open_request();
        if diagnostic {request.payload[..4].copy_from_slice(b"MTS2");}
        client.write_all(&frame(request.op,11,&request.payload)).unwrap();
        assert_eq!(response(client,11),STATUS_OK);
    }

    #[test]
    fn one_way_records_coexist_with_legacy_control_replies() {
        let (tx,rx)=channel(8);
        let dispatcher=ControlDispatcher::new(tx);
        let (mut client,server)=socket_pair();
        let worker=thread::spawn(move || handle(server,&dispatcher));
        stream_sync(&mut client);
        let mut bytes=Vec::new();
        for seq in 1..=3 {
            let r=crate::control_stream::tests::read_request(seq,seq as u8);
            bytes.extend_from_slice(&frame(r.op,0,&r.payload));
        }
        // Split a TCP header, then send multiple records in one write.
        // Neither framing case may create a per-record response.
        client.write_all(&bytes[..13]).unwrap();
        client.write_all(&bytes[13..]).unwrap();
        client.write_all(&frame(OP_TELEMETRY,99,&[7])).unwrap();
        assert_eq!(response(&mut client,99),STATUS_OK);
        for source in [crate::telemetry_decode::Source::Lan,
            crate::telemetry_decode::Source::Usb,crate::telemetry_decode::Source::Ssd]
        {
            let body=rx.try_receive().unwrap();
            let b=crate::telemetry_decode::decode(&body).unwrap();
            assert_eq!(b.events[0].source,source);
            assert_eq!(b.events[0].latency_us,400);
        }
        assert_eq!(rx.try_receive().unwrap(),vec![7]);
        drop(client);
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn usb_diagnostic_is_one_way_and_internal_marker_cannot_be_spoofed() {
        let (tx,rx)=channel(8);
        let dispatcher=ControlDispatcher::new(tx);
        let (mut client,server)=socket_pair();
        let worker=thread::spawn(move || handle(server,&dispatcher));
        stream_sync_version(&mut client,true);
        let wire=crate::control_stream::tests::diagnostic_wire(1);
        client.write_all(&frame(crate::control_stream::OP_STREAM_RECORD,0,&wire)).unwrap();
        let internal=crate::control_stream::tests::diagnostic_internal();
        client.write_all(&frame(OP_TELEMETRY,99,&internal)).unwrap();
        assert_eq!(response(&mut client,99),STATUS_INVALID);
        let received=rx.try_receive().unwrap();
        assert_eq!(received,internal);
        assert!(rx.try_receive().is_err());
        drop(client);
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn stream_full_queue_does_not_send_overflow_reply() {
        let (tx,rx)=channel(1);
        let observer=tx.clone();
        let dispatcher=ControlDispatcher::new(tx);
        let (mut client,server)=socket_pair();
        let worker=thread::spawn(move || handle(server,&dispatcher));
        stream_sync(&mut client);
        for seq in 1..=3 {
            let r=crate::control_stream::tests::read_request(seq,1);
            client.write_all(&frame(r.op,0,&r.payload)).unwrap();
        }
        // Existing command synchronizes the assertion with the reader;
        // the next response must be this command, not the stream events.
        client.write_all(&frame(OP_CATALOG,99,&[])).unwrap();
        assert_eq!(response(&mut client,99),STATUS_INVALID);
        assert_eq!(observer.stats().dropped_full,2);
        assert_eq!(crate::telemetry_decode::decode(&rx.try_receive().unwrap()).unwrap().events.len(),1);
        drop(client);
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn stream_requires_negotiation() {
        let (tx,_)=channel(4);
        let dispatcher=ControlDispatcher::new(tx);
        let (mut client,server)=socket_pair();
        let worker=thread::spawn(move || handle(server,&dispatcher));
        let r=crate::control_stream::tests::open_request();
        client.write_all(&frame(r.op,1,&r.payload)).unwrap();
        assert_eq!(response(&mut client,1),STATUS_INVALID);
        let r=crate::control_stream::tests::read_request(1,1);
        client.write_all(&frame(r.op,0,&r.payload)).unwrap();
        assert!(worker.join().unwrap().is_err());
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
