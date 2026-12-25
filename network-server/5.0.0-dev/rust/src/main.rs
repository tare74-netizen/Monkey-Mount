// SPDX-License-Identifier: GPL-3.0-or-later

use monkey_network_server::cache::RamCache;
use monkey_network_server::config::Config;
use monkey_network_server::memory_guard::{GuardSettings, MemoryGuard};
use monkey_network_server::reader::ReadEngine;
use monkey_network_server::server_dispatch::ServerDispatcher;
use monkey_network_server::tcp_server::TcpServer;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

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
    println!("Telemetry: NOT CONNECTED");
    println!("SSD Assist: NOT CONNECTED");
    println!("GUI: NOT CONNECTED");
    println!("========================================");
    println!("Server ready.");

    drop(catalogue);

    let result = server.run();

    server.stop();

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
