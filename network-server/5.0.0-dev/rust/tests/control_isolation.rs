// SPDX-License-Identifier: GPL-3.0-or-later

use monkey_network_server::cache::RamCache;
use monkey_network_server::config::{Config, Root};
use monkey_network_server::control_dispatch::ControlDispatcher;
use monkey_network_server::control_runtime::ControlRuntime;
use monkey_network_server::control_server::ControlServer;
use monkey_network_server::protocol::*;
use monkey_network_server::reader::ReadEngine;
use monkey_network_server::server_dispatch::ServerDispatcher;
use monkey_network_server::tcp_server::TcpServer;
use monkey_network_server::telemetry_queue::channel;

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

static NEXT: AtomicU64 = AtomicU64::new(0);

const BLOCK: usize = 256 * 1024;
const ROUNDS: u32 = 128;

struct Fixture {
    root: PathBuf,
    data: Vec<u8>,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "monkey-isolation-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));

        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("sce_sys")).unwrap();

        fs::write(root.join("eboot.bin"), b"fixture").unwrap();
        fs::write(root.join("ampr_zstd.index"), b"fixture").unwrap();
        fs::write(root.join("sce_sys/param.json"), b"{}").unwrap();

        let data: Vec<u8> = (0..BLOCK * 16).map(|n| (n % 251) as u8).collect();

        fs::write(root.join("data.pak"), &data).unwrap();

        Self { root, data }
    }

    fn config(&self) -> Config {
        Config {
            roots: vec![Root {
                path: self.root.to_string_lossy().into_owned(),
                alias: String::new(),
            }],
            connections: 2,
            control_connections: 2,
            cache_mib: 16,
            prefetch_mib: 0,
            adaptive: false,
            ..Config::default()
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct DataRuntime {
    server: Arc<TcpServer>,
    worker: Option<JoinHandle<()>>,
}

impl DataRuntime {
    fn start(mut config: Config) -> Self {
        let reservation = TcpListener::bind("127.0.0.1:0").unwrap();

        config.port = reservation.local_addr().unwrap().port();

        let cache = Arc::new(RamCache::new(config.cache_bytes()));
        let engine = Arc::new(ReadEngine::new(cache));

        let dispatcher = Arc::new(ServerDispatcher::new(config, engine).unwrap());

        drop(reservation);

        let server = Arc::new(TcpServer::bind(dispatcher).unwrap());

        let worker = {
            let server = Arc::clone(&server);
            thread::spawn(move || server.run().unwrap())
        };

        Self {
            server,
            worker: Some(worker),
        }
    }

    fn connect(&self) -> TcpStream {
        connect(self.server.local_addr().unwrap())
    }
}

impl Drop for DataRuntime {
    fn drop(&mut self) {
        self.server.stop();

        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn connect(address: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(address).unwrap();

    stream.set_nodelay(true).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();

    stream
}

fn wait_until(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);

    while !condition() {
        assert!(Instant::now() < deadline, "Condition timed out");
        thread::sleep(Duration::from_millis(5));
    }
}

fn request(
    stream: &mut TcpStream,
    op: u32,
    id: u32,
    offset: u64,
    length: u32,
    payload: &[u8],
) -> (u32, Vec<u8>) {
    let mut frame = Vec::new();

    frame.extend_from_slice(MAGIC);
    frame.extend_from_slice(&op.to_be_bytes());
    frame.extend_from_slice(&id.to_be_bytes());
    frame.extend_from_slice(&offset.to_be_bytes());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(payload);

    stream.write_all(&frame).unwrap();

    let mut header = [0u8; RESPONSE_SIZE];

    stream.read_exact(&mut header).unwrap();

    assert_eq!(&header[..4], MAGIC);
    assert_eq!(u32::from_be_bytes(header[8..12].try_into().unwrap()), id);

    let status = u32::from_be_bytes(header[4..8].try_into().unwrap());

    let size = u32::from_be_bytes(header[20..24].try_into().unwrap()) as usize;

    assert!(size <= MAX_PAYLOAD);

    let mut body = vec![0u8; size];
    stream.read_exact(&mut body).unwrap();

    (status, body)
}

fn verify_read(stream: &mut TcpStream, data: &[u8], id: u32) {
    let offset = (id as usize % 16) * BLOCK;

    let (status, body) = request(
        stream,
        OP_READ,
        id,
        offset as u64,
        BLOCK as u32,
        b"data.pak",
    );

    assert_eq!(status, STATUS_OK);
    assert_eq!(body.as_slice(), &data[offset..offset + BLOCK]);
}

#[test]
fn independent_connection_quotas() {
    let fixture = Fixture::new();
    let data = DataRuntime::start(fixture.config());

    let (tx, _rx) = channel(8);

    let mut control = ControlRuntime::start(
        ControlServer::bind("127.0.0.1:0", 2).unwrap(),
        fixture.config(),
        ControlDispatcher::new(tx),
    )
    .unwrap();

    let mut d1 = data.connect();
    let mut d2 = data.connect();

    let mut c1 = connect(control.local_addr().unwrap());
    let mut c2 = connect(control.local_addr().unwrap());

    wait_until(|| {
        data.server.connection_stats().active == 2 && control.connection_stats().active == 2
    });

    let d3 = data.connect();
    let c3 = connect(control.local_addr().unwrap());

    wait_until(|| {
        data.server.connection_stats().rejected == 1 && control.connection_stats().rejected == 1
    });

    verify_read(&mut d1, &fixture.data, 1);
    verify_read(&mut d2, &fixture.data, 2);

    for stream in [&mut c1, &mut c2] {
        let (status, body) = request(stream, OP_TELEMETRY, 3, 0, 0, b"event");

        assert_eq!(status, STATUS_OK);
        assert!(body.is_empty());
    }

    drop(d3);
    drop(c3);

    control.stop().unwrap();

    assert_eq!(control.connection_stats().active, 0);
    assert_eq!(data.server.connection_stats().active, 2);

    verify_read(&mut d1, &fixture.data, 4);
    verify_read(&mut d2, &fixture.data, 5);
}

#[test]
fn full_telemetry_queue_does_not_block_data() {
    let fixture = Fixture::new();
    let data = DataRuntime::start(fixture.config());

    let (tx, rx) = channel(1);
    let counters = tx.clone();

    let mut control = ControlRuntime::start(
        ControlServer::bind("127.0.0.1:0", 2).unwrap(),
        fixture.config(),
        ControlDispatcher::new(tx),
    )
    .unwrap();

    let mut client = connect(control.local_addr().unwrap());

    let (status, _) = request(&mut client, OP_TELEMETRY, 1, 0, 0, b"first");

    assert_eq!(status, STATUS_OK);

    let mut reader = data.connect();

    thread::scope(|scope| {
        let sender = scope.spawn(|| {
            for id in 0..ROUNDS {
                let (status, body) = request(&mut client, OP_TELEMETRY, id + 2, 0, 0, b"overflow");

                assert_eq!(status, STATUS_OVERFLOW);
                assert!(body.is_empty());
            }
        });

        for id in 0..ROUNDS {
            verify_read(&mut reader, &fixture.data, id);
        }

        sender.join().unwrap();
    });

    assert_eq!(counters.stats().accepted, 1);
    assert_eq!(counters.stats().dropped_full, u64::from(ROUNDS));
    assert_eq!(rx.try_receive().unwrap(), b"first");

    control.stop().unwrap();

    verify_read(&mut reader, &fixture.data, 999);
}

#[test]
fn control_port_cannot_execute_data_reads() {
    let fixture = Fixture::new();

    let (tx, rx) = channel(8);

    let mut control = ControlRuntime::start(
        ControlServer::bind("127.0.0.1:0", 2).unwrap(),
        fixture.config(),
        ControlDispatcher::new(tx),
    )
    .unwrap();

    let mut client = connect(control.local_addr().unwrap());

    let (status, body) = request(&mut client, OP_READ, 1, 0, BLOCK as u32, b"data.pak");

    assert_eq!(status, STATUS_INVALID);
    assert!(body.is_empty());

    assert!(rx.try_receive().is_err());

    control.stop().unwrap();
}

const BENCH_READS: u32 = 4096;
const BENCH_WARMUP: u32 = 128;

fn percentile(samples: &[f64], p: f64) -> f64 {
    let index = ((samples.len() - 1) as f64 * p).ceil() as usize;

    samples[index]
}

fn measure_data(label: &str, stream: &mut TcpStream, data: &[u8]) {
    for id in 0..BENCH_WARMUP {
        verify_read(stream, data, id);
    }

    let mut samples = Vec::with_capacity(BENCH_READS as usize);

    let started = Instant::now();

    for id in 0..BENCH_READS {
        let request_started = Instant::now();

        verify_read(stream, data, id);

        samples.push(request_started.elapsed().as_secs_f64() * 1_000_000.0);
    }

    let elapsed = started.elapsed().as_secs_f64();

    let bytes = u64::from(BENCH_READS) * BLOCK as u64;

    let mbps = bytes as f64 / elapsed / 1_000_000.0;

    let average = samples.iter().sum::<f64>() / samples.len() as f64;

    samples.sort_by(|a, b| a.total_cmp(b));

    println!(
        "BENCH {} bytes={} seconds={:.6} MB/s={:.2} \
         avg_us={:.2} p50_us={:.2} p95_us={:.2} \
         p99_us={:.2} max_us={:.2}",
        label,
        bytes,
        elapsed,
        mbps,
        average,
        percentile(&samples, 0.50),
        percentile(&samples, 0.95),
        percentile(&samples, 0.99),
        samples[samples.len() - 1],
    );
}

#[test]
#[ignore = "Explicit performance benchmark"]
fn benchmark_data_control_isolation() {
    use monkey_network_server::telemetry_worker::TelemetryWorker;
    use std::sync::atomic::AtomicBool;

    let fixture = Fixture::new();
    let data = DataRuntime::start(fixture.config());
    let mut reader = data.connect();

    println!("=== DATA CONTROL BENCHMARK ===");
    println!("Block bytes: {}", BLOCK);
    println!("Reads per measurement: {}", BENCH_READS);
    println!("Warmup reads: {}", BENCH_WARMUP);
    println!("Transport: localhost TCP");
    println!("Data source: warmed 4 MiB fixture");

    measure_data("A1_CONTROL_OFF", &mut reader, &fixture.data);

    let (tx, rx) = channel(1024);
    let counters = tx.clone();

    let mut worker = TelemetryWorker::start(rx, |_| Ok(())).unwrap();

    let mut control = ControlRuntime::start(
        ControlServer::bind("127.0.0.1:0", 2).unwrap(),
        fixture.config(),
        ControlDispatcher::new(tx),
    )
    .unwrap();

    let address = control.local_addr().unwrap();

    let idle_client = connect(address);

    wait_until(|| control.active_clients() == 1);

    measure_data("B1_CONTROL_IDLE", &mut reader, &fixture.data);

    drop(idle_client);

    wait_until(|| control.active_clients() == 0);

    let stopping = AtomicBool::new(false);
    let sent = AtomicU64::new(0);

    thread::scope(|scope| {
        let mut senders = Vec::new();

        for lane in 0..2u32 {
            let stopping = &stopping;
            let sent = &sent;

            senders.push(scope.spawn(move || {
                let mut client = connect(address);
                let payload = vec![lane as u8; 4096];
                let mut id = 0u32;

                while !stopping.load(Ordering::Acquire) {
                    let (status, body) = request(&mut client, OP_TELEMETRY, id, 0, 0, &payload);

                    assert!(status == STATUS_OK || status == STATUS_OVERFLOW);

                    assert!(body.is_empty());

                    sent.fetch_add(1, Ordering::Relaxed);

                    id = id.wrapping_add(1);
                }
            }));
        }

        // Always stop senders if a measurement panics.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wait_until(|| control.active_clients() == 2 && sent.load(Ordering::Relaxed) >= 100);

            measure_data("C1_CONTROL_BUSY", &mut reader, &fixture.data);

            measure_data("C2_CONTROL_BUSY", &mut reader, &fixture.data);
        }));

        stopping.store(true, Ordering::Release);

        for sender in senders {
            sender.join().unwrap();
        }

        if let Err(error) = result {
            std::panic::resume_unwind(error);
        }
    });

    let stats = counters.stats();

    assert_eq!(
        sent.load(Ordering::Relaxed),
        stats.accepted + stats.dropped_full,
    );

    assert_eq!(stats.dropped_invalid, 0);
    assert_eq!(stats.dropped_closed, 0);

    println!(
        "TELEMETRY sent={} accepted={} dropped_full={}",
        sent.load(Ordering::Relaxed),
        stats.accepted,
        stats.dropped_full,
    );

    wait_until(|| worker.stats().processed == stats.accepted);

    println!(
        "WORKER processed={} processed_bytes={} failed={}",
        worker.stats().processed,
        worker.stats().processed_bytes,
        worker.stats().failed,
    );

    assert_eq!(worker.stats().failed, 0);

    let idle_client = connect(address);

    wait_until(|| control.active_clients() == 1);

    measure_data("B2_CONTROL_IDLE", &mut reader, &fixture.data);

    drop(idle_client);

    control.stop().unwrap();
    drop(control);

    worker.stop().unwrap();

    measure_data("A2_CONTROL_OFF", &mut reader, &fixture.data);

    assert_eq!(data.server.connection_stats().active, 1);

    println!("=== DATA CONTROL BENCHMARK COMPLETE ===");
}


#[test]
fn control_sync_is_control_only() {
    use monkey_network_server::control_wire::{
        SyncRequest, decode_reply, CMD_NONE,
        ACK_NONE, UNKNOWN_U64, MAX_BODY,
    };

    let fixture = Fixture::new();
    let data = DataRuntime::start(fixture.config());

    let (tx, rx) = channel(8);

    let dispatcher = ControlDispatcher::new(tx);

    let mut control = ControlRuntime::start(
        ControlServer::bind("127.0.0.1:0", 2).unwrap(),
        fixture.config(),
        dispatcher,
    ).unwrap();

    let mut c = connect(control.local_addr().unwrap());
    let mut d = data.connect();

    let status = SyncRequest {
        archive: [7; 16],
        session: 1,
        sequence: 1,
        ack_id: 0,
        ack_state: ACK_NONE,
        active_mode: 1,
        usb_state: 1,
        learning_mode: 1,
        used_blocks: 0,
        min_mib: 256,
        target_mib: 256,
        max_mib: 32768,
        free_bytes: UNKNOWN_U64,
        build_done: 0,
        build_total: 0,
        root: b"fixture",
    };

    let mut bytes = [0; MAX_BODY];
    let length = status.encode(&mut bytes).unwrap();

    let (code, reply) = request(
        &mut c, OP_CONTROL_SYNC, 1, 0, 0, &bytes[..length]
    );

    assert_eq!(code, STATUS_OK);
    assert_eq!(decode_reply(&reply).unwrap().command, CMD_NONE);

    let (code, reply) = request(
        &mut d, OP_CONTROL_SYNC, 2, 0, 0, &bytes[..length]
    );

    assert_eq!(code, STATUS_INVALID);
    assert!(reply.is_empty());

    assert!(rx.try_receive().is_err());

    verify_read(&mut d, &fixture.data, 3);

    control.stop().unwrap();

    verify_read(&mut d, &fixture.data, 4);
}
