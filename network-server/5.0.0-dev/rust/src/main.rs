// SPDX-License-Identifier: GPL-3.0-or-later

use monkey_network_server::cache::RamCache;
use monkey_network_server::config::Config;
use monkey_network_server::control_dispatch::ControlDispatcher;
use monkey_network_server::control_runtime::ControlRuntime;
use monkey_network_server::control_server::{CONTROL_PORT, ControlServer};
use monkey_network_server::memory_guard::{GuardSettings, MemoryGuard};
use monkey_network_server::reader::ReadEngine;
use monkey_network_server::server_dispatch::ServerDispatcher;
use monkey_network_server::tcp_server::TcpServer;
use monkey_network_server::telemetry_queue::channel;
use monkey_network_server::telemetry_worker::TelemetryWorker;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

struct ControlService {
    runtime: ControlRuntime,
    worker: TelemetryWorker,
}

impl ControlService {
    fn start(config: &Config) -> io::Result<Option<Self>> {
        Self::start_on(config, CONTROL_PORT)
    }

    fn start_on(config: &Config, port: u16) -> io::Result<Option<Self>> {
        if !config.control_enabled {
            return Ok(None);
        }

        config.validate()?;

        let listener =
            ControlServer::bind((config.bind.as_str(), port), config.control_connections)?;

        let (sender, receiver) = channel(config.telemetry_queue_capacity);

        // Transport-only mode.
        // Learning analysis is not implemented yet.
        // Consume payloads without retaining them.
        let worker = TelemetryWorker::start(receiver, |_| Ok(()))?;

        let runtime =
            ControlRuntime::start(listener, config.clone(), ControlDispatcher::new(sender))?;

        Ok(Some(Self { runtime, worker }))
    }

    fn stop(&mut self) {
        if let Err(error) = self.runtime.stop() {
            eprintln!("CONTROL shutdown: {error}");
        }

        if let Err(error) = self.worker.stop() {
            eprintln!("Telemetry shutdown: {error}");
        }
    }
}

impl Drop for ControlService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn help() {
    println!("Monkey Network Server {}", env!("CARGO_PKG_VERSION"));

    println!("Rust Network Server");
    println!();
    println!("Options:");
    println!("  --config PATH");
    println!("  --no-ui");
    println!("  --version");
    println!("  --help");
}

fn run() -> io::Result<()> {
    let mut args = std::env::args().skip(1);

    let mut config_path = PathBuf::from("monkey-server.json");

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                config_path = PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--config requires a path")
                })?);
            }

            "--no-ui" => {}

            "--version" => {
                println!("Monkey Network Server {} (Rust)", env!("CARGO_PKG_VERSION"));

                return Ok(());
            }

            "--help" | "-h" => {
                help();
                return Ok(());
            }

            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Unknown argument: {arg}"),
                ));
            }
        }
    }

    let config = Config::load(&config_path)?;

    let cache = Arc::new(RamCache::new(config.cache_bytes()));

    let _memory_guard = MemoryGuard::start(
        Arc::clone(&cache),
        GuardSettings {
            enabled: config.memory_guard,
            configured: config.cache_bytes(),
            reserve: u64::from(config.reserve_mib) * 1048576,
        },
    )?;

    let engine = Arc::new(ReadEngine::new(cache));

    let dispatcher = Arc::new(ServerDispatcher::new(config.clone(), engine)?);

    let server = TcpServer::bind(Arc::clone(&dispatcher))?;

    let stopping = server.stop_flag();

    ctrlc::set_handler(move || {
        stopping.store(true, Ordering::Release);
    })
    .map_err(|error| io::Error::other(format!("Shutdown signal handler: {error}")))?;

    let mut control = match ControlService::start(&config) {
        Ok(service) => service,
        Err(error) => {
            eprintln!("CONTROL unavailable: {error}; DATA continues");
            None
        }
    };

    let catalogue = dispatcher.data().snapshot();

    println!("========================================");
    println!("Monkey Network Server {}", env!("CARGO_PKG_VERSION"));
    println!("Engine: Rust");
    println!("Protocol: BNP2");
    println!("Listen: {}", server.local_addr()?);
    println!("Configuration: {}", config_path.display());
    println!("Connections: {}", config.connections);
    println!("Libraries: {}", config.roots.len());
    println!("Games: {}", catalogue.game_count());
    println!("Files: {}", catalogue.file_count());
    println!("Packages: {}", catalogue.packages().items.len());
    println!("RAM Cache: {} MiB", config.cache_mib);
    println!("Prefetch: {} MiB", config.prefetch_mib);
    println!("Adaptive: {}", config.adaptive);
    println!("Memory Guard: {}", config.memory_guard);
    println!("Learning: OFF");
    match control.as_ref() {
        Some(service) => {
            println!(
                "CONTROL: {}",
                service
                    .runtime
                    .local_addr()
                    .map(|a| a.to_string())
                    .unwrap_or_else(|_| "UNKNOWN".into())
            );
            println!("CONTROL connections: {}", config.control_connections);
            println!("Telemetry queue: {}", config.telemetry_queue_capacity);
            println!("Telemetry: TRANSPORT ONLY");
        }
        None if config.control_enabled => {
            println!("CONTROL: UNAVAILABLE");
            println!("Telemetry: NOT CONNECTED");
        }
        None => {
            println!("CONTROL: OFF");
            println!("Telemetry: OFF");
        }
    }
    println!("SSD Assist: NOT CONNECTED");
    println!("GUI: NOT CONNECTED");
    println!("========================================");
    println!("Server ready.");

    drop(catalogue);

    let result = server.run();

    server.stop();

    if let Some(mut service) = control.take() {
        service.stop();
        drop(service);
    }

    drop(server);
    drop(dispatcher);
    drop(_memory_guard);

    if result.is_ok() {
        println!("Server stopped.");
    }

    result
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,

        Err(error) => {
            eprintln!("Monkey Network Server: {error}");

            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod control_service_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::{Duration, Instant};

    use monkey_network_server::protocol::*;

    fn enabled_config() -> Config {
        let mut config = Config::default();
        config.control_enabled = true;
        config
    }

    #[test]
    fn disabled_control_does_not_bind() {
        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();

        let port = occupied.local_addr().unwrap().port();

        assert!(
            ControlService::start_on(&Config::default(), port,)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn enabled_control_starts_and_releases_port() {
        let mut service = ControlService::start_on(&enabled_config(), 0)
            .unwrap()
            .unwrap();

        let address = service.runtime.local_addr().unwrap();

        assert!(service.worker.stats().running);

        assert_eq!(service.runtime.connection_stats().limit, 2);

        service.stop();

        assert!(!service.worker.stats().running);
        assert_eq!(service.runtime.active_clients(), 0);

        drop(service);

        let _rebound = TcpListener::bind(address).unwrap();
    }

    #[test]
    fn occupied_control_port_returns_error() {
        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();

        let port = occupied.local_addr().unwrap().port();

        let result = ControlService::start_on(&enabled_config(), port);

        assert!(result.is_err());
    }

    #[test]
    fn telemetry_reaches_background_worker() {
        let mut service = ControlService::start_on(&enabled_config(), 0)
            .unwrap()
            .unwrap();

        let mut client = TcpStream::connect(service.runtime.local_addr().unwrap()).unwrap();

        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        client
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let mut frame = Vec::new();

        frame.extend_from_slice(MAGIC);
        frame.extend_from_slice(&OP_TELEMETRY.to_be_bytes());
        frame.extend_from_slice(&42u32.to_be_bytes());
        frame.extend_from_slice(&0u64.to_be_bytes());
        frame.extend_from_slice(&3u32.to_be_bytes());
        frame.extend_from_slice(&0u32.to_be_bytes());
        frame.extend_from_slice(&[1, 2, 3]);

        client.write_all(&frame).unwrap();

        let mut response = [0u8; RESPONSE_SIZE];

        client.read_exact(&mut response).unwrap();

        assert_eq!(&response[..4], MAGIC);

        assert_eq!(
            u32::from_be_bytes(response[4..8].try_into().unwrap()),
            STATUS_OK
        );

        assert_eq!(u32::from_be_bytes(response[8..12].try_into().unwrap()), 42);

        let deadline = Instant::now() + Duration::from_secs(5);

        while service.worker.stats().processed != 1 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(service.worker.stats().processed_bytes, 3);

        service.stop();

        assert!(!service.worker.stats().running);
        assert_eq!(service.runtime.active_clients(), 0);
    }
}
