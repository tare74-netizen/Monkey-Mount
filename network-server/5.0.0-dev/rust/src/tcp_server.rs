// SPDX-License-Identifier: GPL-3.0-or-later

use crate::client_registry::ClientRegistry;
use crate::legacy_connections::{LegacyConnections, LegacyStats};
use crate::server_dispatch::ServerDispatcher;
use crate::tcp_handler;

use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

pub struct TcpServer {
    listener: TcpListener,
    dispatcher: Arc<ServerDispatcher>,
    connections: Arc<LegacyConnections>,
    clients: Arc<ClientRegistry>,
    stopping: Arc<AtomicBool>,
}

impl TcpServer {
    pub fn bind(dispatcher: Arc<ServerDispatcher>) -> io::Result<Self> {
        let config = dispatcher.config();

        config.validate()?;

        let listener = TcpListener::bind((config.bind.as_str(), config.port))?;

        Self::from_listener(listener, dispatcher)
    }

    fn from_listener(listener: TcpListener, dispatcher: Arc<ServerDispatcher>) -> io::Result<Self> {
        listener.set_nonblocking(true)?;

        let connections = LegacyConnections::new(dispatcher.config().connections);

        let clients = Arc::clone(dispatcher.clients());

        Ok(Self {
            listener,
            dispatcher,
            connections,
            clients,
            stopping: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn connection_stats(&self) -> LegacyStats {
        self.connections.stats()
    }

    // Management uses the existing admission controller.
    // No additional synchronization is added to DATA reads.
    pub fn connection_control(&self) -> Arc<LegacyConnections> {
        Arc::clone(&self.connections)
    }

    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stopping)
    }

    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        self.clients.shutdown_all();
    }

    fn allowed(&self, address: SocketAddr) -> bool {
        match address.ip() {
            IpAddr::V4(ip) => self.dispatcher.config().allows(ip),

            IpAddr::V6(_) => false,
        }
    }

    fn admit(&self, stream: TcpStream, address: SocketAddr) -> io::Result<bool> {
        if self.stopping.load(Ordering::Acquire) || !self.allowed(address) {
            return Ok(false);
        }

        // Preserve legacy admission:
        // reserve a slot before reading BNP2.
        let Some(permit) = self.connections.accept() else {
            return Ok(false);
        };

        stream.set_nonblocking(false)?;

        let client = match self.clients.register(&stream) {
            Ok(client) => client,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };

        let dispatcher = Arc::clone(&self.dispatcher);

        thread::Builder::new()
            .name("monkey-bnp2-client".into())
            .spawn(move || {
                let _client = client;
                let _permit = permit;

                dispatcher
                    .stats()
                    .record_event(&format!("Client connected: {address}"));

                if let Err(error) = tcp_handler::handle(stream, &dispatcher) {
                    if !dispatcher.clients().is_stopping() {
                        dispatcher
                            .stats()
                            .record_event(&format!("Client error: {address}: {error}"));
                    }
                }

                dispatcher
                    .stats()
                    .record_event(&format!("Client disconnected: {address}"));
            })?;

        Ok(true)
    }

    pub fn run(&self) -> io::Result<()> {
        self.dispatcher.stats().record_event(&format!(
            "Server listening: {}",
            self.listener.local_addr()?
        ));

        while !self.stopping.load(Ordering::Acquire) {
            match self.listener.accept() {
                Ok((stream, address)) => {
                    if let Err(error) = self.admit(stream, address) {
                        self.dispatcher
                            .stats()
                            .record_event(&format!("Client admission error: {error}"));
                        eprintln!("BNP2 client admission: {error}");
                    }
                }

                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }

                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    continue;
                }

                Err(error) => {
                    self.dispatcher
                        .stats()
                        .record_event(&format!("Listener error: {error}"));
                    return Err(error);
                }
            }
        }

        self.clients.shutdown_all();

        while self.clients.active() != 0 {
            thread::sleep(Duration::from_millis(5));
        }

        self.dispatcher.stats().record_event("Server stopped");

        Ok(())
    }
}

impl Drop for TcpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RamCache;
    use crate::config::Config;
    use crate::protocol::*;
    use crate::reader::ReadEngine;

    use std::io::{Read, Write};
    use std::time::Instant;

    fn server(limit: u32) -> TcpServer {
        let mut config = Config::default();

        config.connections = limit;

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(
            config.cache_bytes(),
        ))));

        let dispatcher = Arc::new(ServerDispatcher::new(config, engine).unwrap());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();

        TcpServer::from_listener(listener, dispatcher).unwrap()
    }

    fn wait_until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);

        while !condition() {
            assert!(Instant::now() < deadline, "Condition timed out");

            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn legacy_connection_limit() {
        let server = Arc::new(server(1));

        let address = server.local_addr().unwrap();

        let worker = {
            let server = Arc::clone(&server);

            thread::spawn(move || {
                server.run().unwrap();
            })
        };

        let first = TcpStream::connect(address).unwrap();

        wait_until(|| server.connection_stats().active == 1);

        let second = TcpStream::connect(address).unwrap();

        wait_until(|| server.connection_stats().rejected == 1);

        assert_eq!(server.connection_stats().active, 1);

        drop(second);
        drop(first);

        wait_until(|| server.connection_stats().active == 0);

        let third = TcpStream::connect(address).unwrap();

        wait_until(|| server.connection_stats().accepted == 2);

        drop(third);

        wait_until(|| server.connection_stats().active == 0);

        server.stop();
        worker.join().unwrap();
    }

    #[test]
    fn listener_serves_bnp2() {
        let server = Arc::new(server(4));

        let address = server.local_addr().unwrap();

        let worker = {
            let server = Arc::clone(&server);

            thread::spawn(move || {
                server.run().unwrap();
            })
        };

        let mut client = TcpStream::connect(address).unwrap();

        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let mut request = [0u8; REQUEST_SIZE];

        request[..4].copy_from_slice(MAGIC);

        request[4..8].copy_from_slice(&OP_CATALOG.to_be_bytes());

        request[8..12].copy_from_slice(&42u32.to_be_bytes());

        client.write_all(&request).unwrap();

        let mut response = [0u8; RESPONSE_SIZE];

        client.read_exact(&mut response).unwrap();

        assert_eq!(&response[..4], MAGIC);

        assert_eq!(
            u32::from_be_bytes(response[4..8].try_into().unwrap()),
            STATUS_OK
        );

        assert_eq!(u32::from_be_bytes(response[8..12].try_into().unwrap()), 42);

        let length = u32::from_be_bytes(response[20..24].try_into().unwrap()) as usize;

        assert_eq!(length, 2);

        let mut body = vec![0u8; length];

        client.read_exact(&mut body).unwrap();

        assert_eq!(body, b"[]");

        drop(client);

        wait_until(|| server.connection_stats().active == 0);

        server.stop();
        worker.join().unwrap();
    }

    #[test]
    fn shutdown_disconnects_active_clients() {
        let server = Arc::new(server(4));
        let address = server.local_addr().unwrap();

        let worker = {
            let server = Arc::clone(&server);
            thread::spawn(move || {
                server.run().unwrap();
            })
        };

        let mut first = TcpStream::connect(address).unwrap();
        let mut second = TcpStream::connect(address).unwrap();

        first
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        second
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        wait_until(|| server.clients.active() == 2);

        server.stop();

        for client in [&mut first, &mut second] {
            let mut byte = [0u8; 1];

            match client.read(&mut byte) {
                Ok(0) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                    ) => {}
                result => panic!("Unexpected shutdown result: {result:?}"),
            }
        }

        worker.join().unwrap();

        assert_eq!(server.clients.active(), 0);
        assert_eq!(server.connection_stats().active, 0);
    }

    #[test]
    fn shutdown_using_stop_flag() {
        let server = Arc::new(server(4));
        let address = server.local_addr().unwrap();

        let worker = {
            let server = Arc::clone(&server);
            thread::spawn(move || {
                server.run().unwrap();
            })
        };

        let _client = TcpStream::connect(address).unwrap();

        wait_until(|| server.clients.active() == 1);

        server.stop_flag().store(true, Ordering::Release);

        worker.join().unwrap();

        assert_eq!(server.clients.active(), 0);
        assert_eq!(server.connection_stats().active, 0);
    }

    #[test]
    fn allowed_addresses() {
        let server = server(4);

        assert!(server.allowed("127.0.0.1:12345".parse().unwrap()));

        assert!(!server.allowed("192.168.100.99:12345".parse().unwrap()));

        assert!(!server.allowed("[::1]:12345".parse().unwrap()));
    }
}

#[cfg(test)]
mod event_log_tests {
    use super::*;
    use crate::cache::RamCache;
    use crate::config::Config;
    use crate::reader::ReadEngine;

    #[test]
    fn server_lifecycle_events_are_recorded() {
        let config = Config::default();

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(
            config.cache_bytes(),
        ))));

        let dispatcher = Arc::new(ServerDispatcher::new(config, engine).unwrap());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();

        let server = TcpServer::from_listener(listener, Arc::clone(&dispatcher)).unwrap();

        server.stop();
        server.run().unwrap();

        let events = dispatcher.stats().event_log();

        assert_eq!(events.len(), 2);
        assert!(events[0].contains("Server listening:"));
        assert!(events[1].ends_with("Server stopped"));
    }
}
