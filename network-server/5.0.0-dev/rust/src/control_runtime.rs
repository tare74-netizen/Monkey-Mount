// SPDX-License-Identifier: GPL-3.0-or-later

use crate::client_registry::ClientRegistry;
use crate::config::Config;
use crate::control_dispatch::ControlDispatcher;
use crate::control_handler;
use crate::control_server::{ControlConnection, ControlLimit, ControlServer};
use crate::legacy_connections::LegacyStats;

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const ACCEPT_WAIT: Duration = Duration::from_millis(5);

#[derive(Default)]
struct State {
    stopping: AtomicBool,
    handler_errors: AtomicU64,
}

pub struct ControlRuntime {
    server: Arc<ControlServer>,
    clients: Arc<ClientRegistry>,
    state: Arc<State>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl ControlRuntime {
    pub fn start(
        server: ControlServer,
        config: Config,
        dispatcher: ControlDispatcher,
    ) -> io::Result<Self> {
        config.validate()?;

        let server = Arc::new(server);
        let clients = ClientRegistry::new();
        let state = Arc::new(State::default());

        let s = Arc::clone(&server);
        let c = Arc::clone(&clients);
        let st = Arc::clone(&state);

        let thread = thread::Builder::new()
            .name("monkey-control-listener".into())
            .spawn(move || run_listener(s, c, st, config, dispatcher))?;

        Ok(Self {
            server,
            clients,
            state,
            thread: Some(thread),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.server.local_addr()
    }

    pub fn connection_stats(&self) -> LegacyStats {
        self.server.stats()
    }

    pub fn active_clients(&self) -> usize {
        self.clients.active()
    }

    pub fn handler_errors(&self) -> u64 {
        self.state.handler_errors.load(Ordering::Relaxed)
    }

    pub fn configure_limit(&self, limit: u32) {
        self.server.configure(limit);
    }

    pub fn connection_control(&self) -> ControlLimit {
        self.server.connection_control()
    }

    pub fn request_stop(&self) {
        self.state.stopping.store(true, Ordering::Release);

        self.clients.shutdown_all();
    }

    pub fn stop(&mut self) -> io::Result<()> {
        self.request_stop();

        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| io::Error::other("CONTROL listener panicked"))??;
        }

        Ok(())
    }
}

impl Drop for ControlRuntime {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn allowed(config: &Config, address: SocketAddr) -> bool {
    match address.ip() {
        IpAddr::V4(ip) => config.allows(ip),
        IpAddr::V6(_) => false,
    }
}

fn spawn_client(
    connection: ControlConnection,
    clients: &Arc<ClientRegistry>,
    state: &Arc<State>,
    dispatcher: &ControlDispatcher,
) -> io::Result<JoinHandle<()>> {
    let guard = clients.register(&connection.stream)?;

    let stream = connection.stream.try_clone()?;
    let dispatcher = dispatcher.clone();
    let state = Arc::clone(state);

    thread::Builder::new()
        .name("monkey-control-client".into())
        .spawn(move || {
            // Keep the entire connection alive.
            // Its permit must not be released
            // while the handler is still running.
            let _guard = guard;
            let _connection = connection;

            if control_handler::handle_interruptible(stream, &dispatcher, &state.stopping).is_err()
                && !state.stopping.load(Ordering::Acquire)
            {
                state.handler_errors.fetch_add(1, Ordering::Relaxed);
            }
        })
}

fn reap_finished(workers: &mut Vec<JoinHandle<()>>, state: &State) {
    let mut i = 0;

    while i < workers.len() {
        if workers[i].is_finished() {
            let worker = workers.swap_remove(i);

            if worker.join().is_err() {
                state.handler_errors.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            i += 1;
        }
    }
}

fn run_listener(
    server: Arc<ControlServer>,
    clients: Arc<ClientRegistry>,
    state: Arc<State>,
    config: Config,
    dispatcher: ControlDispatcher,
) -> io::Result<()> {
    let mut workers = Vec::new();

    let result = loop {
        reap_finished(&mut workers, &state);

        if state.stopping.load(Ordering::Acquire) {
            break Ok(());
        }

        match server.try_accept(|address| allowed(&config, address)) {
            Ok(Some(connection)) => match spawn_client(connection, &clients, &state, &dispatcher) {
                Ok(worker) => workers.push(worker),

                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    continue;
                }

                Err(_) => {
                    state.handler_errors.fetch_add(1, Ordering::Relaxed);
                }
            },

            Ok(None) => {
                thread::sleep(ACCEPT_WAIT);
            }

            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                continue;
            }

            Err(error) => break Err(error),
        }
    };

    state.stopping.store(true, Ordering::Release);

    clients.shutdown_all();

    for worker in workers {
        if worker.join().is_err() {
            state.handler_errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::*;
    use crate::telemetry_queue::channel;

    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Instant;

    fn runtime(limit: u32, config: Config) -> ControlRuntime {
        let server = ControlServer::bind("127.0.0.1:0", limit).unwrap();

        let (tx, _rx) = channel(8);

        ControlRuntime::start(server, config, ControlDispatcher::new(tx)).unwrap()
    }

    fn wait_until(condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);

        while !condition() {
            assert!(Instant::now() < deadline, "CONTROL runtime test timed out");

            thread::sleep(Duration::from_millis(5));
        }
    }

    fn connect(runtime: &ControlRuntime) -> TcpStream {
        let stream = TcpStream::connect(runtime.local_addr().unwrap()).unwrap();

        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        stream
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

    #[test]
    fn idle_runtime_stops() {
        let mut runtime = runtime(2, Config::default());

        runtime.stop().unwrap();

        assert_eq!(runtime.active_clients(), 0);
        assert_eq!(runtime.connection_stats().active, 0);
    }

    #[test]
    fn shutdown_closes_idle_clients() {
        let mut runtime = runtime(2, Config::default());

        let mut client = connect(&runtime);

        wait_until(|| runtime.active_clients() == 1);

        let stop_started = Instant::now();
        runtime.stop().unwrap();
        assert!(stop_started.elapsed() < Duration::from_secs(5), "CONTROL stop must not wait for the full I/O deadline");

        assert_eq!(runtime.active_clients(), 0);
        assert_eq!(runtime.connection_stats().active, 0);

        let mut byte = [0u8; 1];

        match client.read(&mut byte) {
            Ok(0) => {}

            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                ) => {}

            result => panic!("Unexpected result: {result:?}"),
        }
    }

    #[test]
    fn permit_is_held_for_entire_connection() {
        let mut runtime = runtime(1, Config::default());

        let first = connect(&runtime);

        wait_until(|| runtime.active_clients() == 1);

        assert_eq!(runtime.connection_stats().active, 1);

        let second = connect(&runtime);

        wait_until(|| runtime.connection_stats().rejected == 1);

        assert_eq!(runtime.connection_stats().active, 1);

        drop(second);
        drop(first);

        wait_until(|| runtime.active_clients() == 0 && runtime.connection_stats().active == 0);

        let third = connect(&runtime);

        wait_until(|| runtime.connection_stats().accepted == 2);

        drop(third);

        runtime.stop().unwrap();
    }

    #[test]
    fn denied_address_is_not_admitted() {
        let mut config = Config::default();

        config.allowed = vec!["192.168.100.18".into()];

        let mut runtime = runtime(2, config);
        let mut client = connect(&runtime);

        let mut byte = [0u8; 1];

        match client.read(&mut byte) {
            Ok(0) => {}

            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                ) => {}

            result => panic!("Unexpected result: {result:?}"),
        }

        assert_eq!(runtime.connection_stats().accepted, 0);

        assert_eq!(runtime.active_clients(), 0);

        runtime.stop().unwrap();
    }

    #[test]
    fn live_limit_change() {
        let mut runtime = runtime(1, Config::default());

        let first = connect(&runtime);

        wait_until(|| runtime.active_clients() == 1);

        runtime.configure_limit(2);

        let second = connect(&runtime);

        wait_until(|| runtime.active_clients() == 2);

        assert_eq!(runtime.connection_stats().limit, 2);

        drop(first);
        drop(second);

        runtime.stop().unwrap();

        assert_eq!(runtime.connection_stats().active, 0);
    }

    #[test]
    fn telemetry_traverses_runtime() {
        let server = ControlServer::bind("127.0.0.1:0", 2).unwrap();

        let (tx, rx) = channel(8);

        let mut runtime =
            ControlRuntime::start(server, Config::default(), ControlDispatcher::new(tx)).unwrap();

        let mut client = connect(&runtime);

        client
            .write_all(&frame(OP_TELEMETRY, 42, &[1, 2, 3]))
            .unwrap();

        let mut header = [0u8; RESPONSE_SIZE];

        client.read_exact(&mut header).unwrap();

        assert_eq!(&header[..4], MAGIC);

        assert_eq!(
            u32::from_be_bytes(header[4..8].try_into().unwrap()),
            STATUS_OK
        );

        assert_eq!(u32::from_be_bytes(header[8..12].try_into().unwrap()), 42);

        assert_eq!(rx.try_receive().unwrap(), vec![1, 2, 3]);

        runtime.stop().unwrap();
    }

    #[test]
    fn stop_is_idempotent() {
        let mut runtime = runtime(2, Config::default());

        runtime.stop().unwrap();
        runtime.stop().unwrap();

        assert_eq!(runtime.active_clients(), 0);
    }

    #[test]
    fn malformed_client_does_not_stop_listener() {
        let mut runtime = runtime(2, Config::default());

        let mut client = connect(&runtime);

        let mut bytes = frame(OP_TELEMETRY, 1, &[1]);

        bytes[0] = 0;

        client.write_all(&bytes).unwrap();

        wait_until(|| runtime.handler_errors() == 1 && runtime.active_clients() == 0);

        let next = connect(&runtime);

        wait_until(|| runtime.active_clients() == 1);

        drop(next);

        runtime.stop().unwrap();
    }
}
