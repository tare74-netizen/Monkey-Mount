#![recursion_limit = "512"]

// SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(windows)]
mod desktop_windows;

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

use monkey_network_server::RELEASE_VERSION;
use monkey_network_server::management_http::ManagementHttp;
use monkey_network_server::management_settings::{ManagementSettings, RuntimeControls};
use monkey_network_server::management_state;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use monkey_network_server::live_telemetry::LiveTelemetry;
use monkey_network_server::persistent_learning::PersistentLearning;

struct ControlService {
    runtime: ControlRuntime,
    worker: TelemetryWorker,
    telemetry: std::sync::Arc<std::sync::Mutex<LiveTelemetry>>,
    persistent_status: Arc<std::sync::Mutex<serde_json::Value>>,
    inventory: Option<Arc<std::sync::Mutex<
        monkey_network_server::persistent_learning::InventoryStore
    >>>,
    sync: std::sync::Arc<std::sync::Mutex<
        monkey_network_server::control_sync::SyncRegistry
    >>,
}

impl ControlService {
    fn start(
        config: &Config,
        config_path: &Path,
        data: Arc<ServerDispatcher>,
        ssd_settings: Arc<monkey_network_server::ssd_settings::Store>,
    ) -> io::Result<Option<Self>> {
        let parent = config_path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));

        Self::start_impl(
            config,
            CONTROL_PORT,
            Some((parent.join("learning"), data)),
            Some(ssd_settings),
            true,
        )
    }

    #[cfg(test)]
    fn start_on(config: &Config, port: u16) -> io::Result<Option<Self>> {
        Self::start_impl(config, port, None, None, false)
    }

    fn start_impl(
        config: &Config,
        port: u16,
        persistence: Option<(PathBuf, Arc<ServerDispatcher>)>,
        ssd_settings: Option<Arc<monkey_network_server::ssd_settings::Store>>,
        readers_only: bool,
    ) -> io::Result<Option<Self>> {
        if !config.control_enabled {
            return Ok(None);
        }

        config.validate()?;

        let listener =
            ControlServer::bind((config.bind.as_str(), port), config.control_connections)?;

        let (sender, receiver) = channel(config.telemetry_queue_capacity);
        // Keep old persisted profiles on disk, but never start learning or cache planning
        // in the production multi-source engine. Legacy settings remain readable for migration.
        let mode=if readers_only{monkey_network_server::config::TelemetryMode::Off}else{config.telemetry_mode};
        let persistence=if readers_only{None}else{persistence};

        // Analyze telemetry on the isolated CONTROL worker.
        // DATA handlers do not access this analysis state.
        let telemetry = std::sync::Arc::new(std::sync::Mutex::new(LiveTelemetry::new(
            mode,
        )));

        let engine = std::sync::Arc::clone(&telemetry);

        let inventory = persistence.as_ref().map(|(path, _)| {
            Arc::new(std::sync::Mutex::new(
                monkey_network_server::persistent_learning::InventoryStore::new(
                    path.clone(),
                )
            ))
        });

        let inventory_data = persistence.as_ref()
            .map(|(_, data)| Arc::clone(data));

        let mut persistence = persistence.map(|(path, data)| {
            (PersistentLearning::new(path), data)
        });

        let persistent_status = Arc::new(std::sync::Mutex::new(
            serde_json::json!({
                "available": false,
                "enabled": mode.enabled() && persistence.is_some(),
                "reason": "waiting_for_verified_title"
            })
        ));

        let published = Arc::clone(&persistent_status);

        let worker = TelemetryWorker::start(receiver, move |payload| {
            {
                let mut state = engine
                    .lock()
                    .map_err(|_| std::io::Error::other("Live telemetry state poisoned"))?;

                state.process(payload)?;
            }

            // All filesystem work is outside the live telemetry mutex.
            // Failed persistent learning must not stop live telemetry.
            if mode.enabled() {
                if let Some((store, data)) = persistence.as_mut() {
                    if let Ok(batch) = monkey_network_server::telemetry_decode::decode(payload) {
                        let result = store.observe(
                            data.data().snapshot(),
                            mode,
                            &batch,
                        );

                        if let Some((key, history)) = store.take_history_update() {
                            if let Ok(mut state) = engine.lock() {
                                state.ssd_history(&key, history);
                            }
                        }

                        if let Ok(mut status) = published.lock() {
                            *status = store.summary(result.as_ref().err());
                        }
                    }
                }
            }

            Ok(())
        })?;

        let mut dispatcher = ControlDispatcher::new(sender)
            .with_ssd_planner(Arc::clone(&telemetry));

        if let (Some(store), Some(data)) =
            (inventory.as_ref(), inventory_data)
        {
            dispatcher = dispatcher.with_ssd_inventory(
                Arc::clone(store),
                move || data.data().snapshot(),
            );
        }

        if let Some(store) = ssd_settings { dispatcher = dispatcher.with_ssd_settings(store); }
        if readers_only{dispatcher=dispatcher.readers_only();}
        let sync = dispatcher.sync_registry();

        let runtime =
            ControlRuntime::start(listener, config.clone(), dispatcher)?;

        Ok(Some(Self {
            runtime,
            worker,
            telemetry,
            persistent_status,
            inventory,
            sync,
        }))
    }

    #[cfg(test)]
    fn live_stats(&self) -> std::io::Result<monkey_network_server::live_telemetry::LiveStats> {
        let state = self
            .telemetry
            .lock()
            .map_err(|_| std::io::Error::other("Live telemetry state poisoned"))?;

        Ok(state.stats().clone())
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
    println!("Monkey Network Server {}", RELEASE_VERSION);

    println!("Rust Network Server");
    println!();
    println!("Options:");
    println!("  --config PATH");
    println!("  --no-ui      Disable management listener and native window");
    println!("  --headless   Keep management enabled without a native window");
    println!("  --version");
    println!("  --help");
}

fn run() -> io::Result<()> {
    let mut args = std::env::args().skip(1);

    let mut config_path = PathBuf::from("monkey-server.json");
    let mut no_ui = false;
    let mut headless = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                config_path = PathBuf::from(args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--config requires a path")
                })?);
            }

            "--no-ui" => {
                no_ui = true;
            }
            "--headless" => {
                headless = true;
            }

            "--version" => {
                println!("Monkey Network Server {} (Rust)", RELEASE_VERSION);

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

    #[cfg(windows)]
    let _native_instance = desktop_windows::instance()?;
    #[cfg(not(windows))]
    let _ = headless;

    let config = Config::load(&config_path)?;
    let ssd_settings = Arc::new(monkey_network_server::ssd_settings::Store::new(
        config_path.parent().filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")).join("ssd-title-settings.json"),
    ));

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

    let mut control = match ControlService::start(
        &config,
        &config_path,
        Arc::clone(&dispatcher),
        Arc::clone(&ssd_settings),
    ) {
        Ok(service) => service,
        Err(error) => {
            eprintln!("CONTROL unavailable: {error}; DATA continues");
            None
        }
    };

    let mut management = if no_ui {
        None
    } else {
        let d = Arc::clone(&dispatcher);
        let runtime = Arc::new(RuntimeControls::new(
            Arc::clone(&dispatcher),
            server.connection_control(),
            control
                .as_ref()
                .map(|service| service.runtime.connection_control()),
            _memory_guard.management_control(),
        ));

        let settings = Arc::new(ManagementSettings::with_runtime(
            config_path.clone(),
            config.clone(),
            runtime,
        )?);
        let pending = Arc::clone(&settings);
        let telemetry = control
            .as_ref()
            .map(|service| Arc::clone(&service.telemetry));

        let control_admission = control.as_ref()
            .map(|service| service.runtime.connection_control());
        let sync = control
            .as_ref()
            .map(|service| Arc::clone(&service.sync));

        let persistent = control
            .as_ref()
            .map(|service| Arc::clone(&service.persistent_status));

        let inventory = control.as_ref()
            .and_then(|service| service.inventory.as_ref())
            .map(Arc::clone);

        let library = Arc::new(
            monkey_network_server::management_library::LibraryManagement::new(Arc::clone(
                &dispatcher,
            )),
        );

        // KABOOM 10H3: management-only snapshot cache.
        let timing_cache = std::sync::Mutex::new((
            None::<std::time::Instant>,
            serde_json::json!({"available": false}),
        ));

        let live_registry = sync.clone();
        match ManagementHttp::start_with_runtime_controls(
            management_state::MANAGEMENT_PORT,
            move || {
                let (live, learning, client_io) = match telemetry.as_ref() {
                    Some(engine) => {
                        let state = engine
                            .lock()
                            .map_err(|_| io::Error::other("Live telemetry state poisoned"))?;
                        (
                            Some(state.stats().clone()),
                            state.learning_summary(),
                            state.io_summary(),
                        )
                    }
                    None => (
                        None,
                        serde_json::json!({"available": false}),
                        serde_json::json!({"available": false}),
                    ),
                };

                let saved = pending.snapshot()?;
                let running = pending.running_snapshot(d.config())?;

                let mut state =
                    management_state::snapshot_with_running(&d, &running, &saved, live.as_ref())?;

                let timing = {
                    let mut cache = timing_cache
                        .lock()
                        .map_err(|_| io::Error::other("Timing cache poisoned"))?;

                    let due = cache.0.map_or(true, |last| {
                        last.elapsed() >= std::time::Duration::from_secs(1)
                    });

                    if due {
                        if let Some(engine) = telemetry.as_ref() {
                            if let Ok(engine) = engine.try_lock() {
                                cache.1 = engine.timing_summary();
                                cache.0 = Some(std::time::Instant::now());
                            }
                        }
                    }

                    let mut result = cache.1.clone();

                    result["snapshot_age_ms"] = serde_json::json!(
                        cache.0.map(|last| last.elapsed().as_millis() as u64)
                    );

                    result
                };

                state["timing"] = timing;
                state["learning"] = learning;
                state["client_io"] = client_io;

                if state["learning"].is_object() {
                    state["learning"]["persistent"] = persistent.as_ref()
                        .and_then(|status| {
                            status.try_lock().ok().map(|value| value.clone())
                        })
                        .unwrap_or_else(|| {
                            serde_json::json!({"available": false})
                        });
                }

                state["ssd_inventory"] = inventory.as_ref()
                    .and_then(|store| {
                        store.try_lock().ok().map(|store| store.summary())
                    })
                    .unwrap_or_else(|| {
                        serde_json::json!({"available": false})
                    });

                state["control_sync"] = sync.as_ref()
                    .and_then(|registry| {
                        registry.try_lock().ok().map(|state| {
                            state.snapshot(std::time::Instant::now())
                        })
                    })
                    .unwrap_or_else(|| {
                        serde_json::json!({"available": false})
                    });
                state["control_available"] = serde_json::json!(pending.control_available());
                state["control_admission"] = control_admission.as_ref().map(|limit| {
                    let stats = limit.stats();
                    serde_json::json!({"available":true,"active":stats.active,
                        "limit":stats.limit,"rejected":stats.rejected})
                }).unwrap_or_else(|| serde_json::json!({"available":false}));

                Ok(state)
            },
            settings,
            library,
            ssd_settings,
            live_registry,
        ) {
            Ok(service) => Some(service),
            Err(error) => {
                eprintln!("Management unavailable: {error}; DATA continues");
                None
            }
        }
    };

    let catalogue = dispatcher.data().snapshot();

    println!("========================================");
    println!("Monkey Network Server {}", RELEASE_VERSION);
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
    println!(
        "Learning: {:?}",
        if control.is_some() {
            config.telemetry_mode
        } else {
            monkey_network_server::config::TelemetryMode::Off
        }
    );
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
            println!("Telemetry: LIVE MONITOR");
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
    match management.as_ref() {
        Some(service) => {
            println!("Management: http://{}/api/state", service.local_addr());
        }
        None if no_ui => println!("Management: DISABLED"),
        None => println!("Management: UNAVAILABLE"),
    }
    if management.is_some() {
        println!("GUI: http://127.0.0.1:18774/");
    } else {
        println!("GUI: DISABLED OR UNAVAILABLE");
    }
    println!("========================================");
    println!("Server ready.");

    drop(catalogue);

    // Management stays available for local clients. On interactive Windows
    // the same process now also owns a real Win32 window. No child server.
    #[cfg(windows)]
    let desktop = if !headless && !no_ui {
        if management.is_some() {
            match desktop_windows::start(server.stop_flag(), config_path.clone()) {
                Ok(thread) => {
                    Some(thread)
                }
                Err(error) => {
                    eprintln!("Native desktop unavailable: {error}; DATA continues");
                    desktop_windows::error_dialog(&format!("Native window unavailable: {error}. Server continues in console mode."));
                    None
                }
            }
        } else {
            desktop_windows::error_dialog(&"Management could not start. Server continues in console mode.");
            None
        }
    } else { None };

    let result = server.run();

    server.stop();

    #[cfg(windows)]
    if let Some(thread) = desktop {
        match thread.join() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => eprintln!("Native desktop: {error}"),
            Err(_) => eprintln!("Native desktop thread panicked"),
        }
    }

    if let Some(mut service) = management.take() {
        if let Err(error) = service.stop() {
            eprintln!("Management shutdown: {error}");
        }
    }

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
        Ok(()) => {
            // All server services and the native instance mutex have been
            // released by run() before starting the replacement process.
            #[cfg(windows)]
            if desktop_windows::take_restart_request() {
                let restart = std::env::current_exe().and_then(|exe| {
                    std::process::Command::new(exe)
                        .args(std::env::args_os().skip(1))
                        .spawn()
                });
                if let Err(error) = restart {
                    desktop_windows::error_dialog(&format!("Could not restart server: {error}"));
                    return std::process::ExitCode::FAILURE;
                }
            }
            std::process::ExitCode::SUCCESS
        },

        Err(error) => {
            eprintln!("Monkey Network Server: {error}");
            #[cfg(windows)]
            if !std::env::args().skip(1).any(|a|matches!(a.as_str(),"--no-ui"|"--headless"|"--help"|"-h"|"--version")) {
                desktop_windows::error_dialog(&error);
            }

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

        let mut payload = Vec::new();

        payload.extend_from_slice(b"MTL1");
        payload.extend_from_slice(&[42u8; 16]);
        payload.extend_from_slice(&1u64.to_be_bytes());
        payload.extend_from_slice(&0u64.to_be_bytes());
        payload.extend_from_slice(&4u16.to_be_bytes());
        payload.extend_from_slice(&1u16.to_be_bytes());
        payload.extend_from_slice(b"root");

        payload.push(1);
        payload.extend_from_slice(&1u16.to_be_bytes());
        payload.push(8);
        payload.extend_from_slice(b"data.pak");

        payload.extend_from_slice(&1000u64.to_be_bytes());
        payload.extend_from_slice(&0u64.to_be_bytes());
        payload.extend_from_slice(&262144u32.to_be_bytes());
        payload.extend_from_slice(&200u32.to_be_bytes());
        payload.extend_from_slice(&1u16.to_be_bytes());
        payload.push(2);
        payload.push(1);

        let mut frame = Vec::new();

        frame.extend_from_slice(MAGIC);
        frame.extend_from_slice(&OP_TELEMETRY.to_be_bytes());
        frame.extend_from_slice(&42u32.to_be_bytes());
        frame.extend_from_slice(&0u64.to_be_bytes());
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(&0u32.to_be_bytes());
        frame.extend_from_slice(&payload);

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

        assert_eq!(service.worker.stats().processed_bytes, payload.len() as u64);

        assert_eq!(service.worker.stats().failed, 0);

        let live = service.live_stats().unwrap();

        assert_eq!(live.batches, 1);
        assert_eq!(live.mtl1_batches, 1);
        assert_eq!(live.invalid_batches, 0);
        assert_eq!(live.usb.reads, 1);
        assert_eq!(live.usb.bytes, 262144);
        assert_eq!(live.usb.average_latency_us(), Some(200));
        assert_eq!(live.lan.bytes, 0);
        assert_eq!(live.ssd.bytes, 0);

        service.stop();

        assert!(!service.worker.stats().running);
        assert_eq!(service.runtime.active_clients(), 0);
    }
}
