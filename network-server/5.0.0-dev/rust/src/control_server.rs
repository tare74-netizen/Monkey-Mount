// SPDX-License-Identifier: GPL-3.0-or-later

use crate::connections::DEFAULT_CONTROL_LIMIT;
use crate::legacy_connections::{LegacyConnections, LegacyPermit, LegacyStats};

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;

pub const CONTROL_PORT: u16 = 18775;
pub const MAX_CONTROL_CONNECTIONS: u32 = 8;

pub struct ControlServer {
    listener: TcpListener,
    connections: Arc<LegacyConnections>,
}

// A management handle owns only the existing admission controller.
// It does not own the listener or keep the CONTROL port open.
#[derive(Clone)]
pub struct ControlLimit {
    connections: Arc<LegacyConnections>,
}

impl ControlLimit {
    pub fn configure(&self, limit: u32) {
        self.connections
            .configure(limit.clamp(1, MAX_CONTROL_CONNECTIONS));
    }

    pub fn stats(&self) -> LegacyStats {
        self.connections.stats()
    }
}

pub struct ControlConnection {
    pub stream: TcpStream,
    pub address: SocketAddr,
    _permit: LegacyPermit,
}

impl ControlServer {
    pub fn bind<A: ToSocketAddrs>(address: A, limit: u32) -> io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;

        Ok(Self {
            listener,
            connections: LegacyConnections::new(limit.clamp(1, MAX_CONTROL_CONNECTIONS)),
        })
    }

    pub fn bind_default(host: &str) -> io::Result<Self> {
        Self::bind((host, CONTROL_PORT), DEFAULT_CONTROL_LIMIT)
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn stats(&self) -> LegacyStats {
        self.connections.stats()
    }

    pub fn connection_control(&self) -> ControlLimit {
        ControlLimit {
            connections: Arc::clone(&self.connections),
        }
    }

    pub fn configure(&self, limit: u32) {
        self.connections
            .configure(limit.clamp(1, MAX_CONTROL_CONNECTIONS));
    }

    pub fn try_accept(
        &self,
        allowed: impl FnOnce(SocketAddr) -> bool,
    ) -> io::Result<Option<ControlConnection>> {
        let (stream, address) = match self.listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };

        if !allowed(address) {
            return Ok(None);
        }

        let Some(permit) = self.connections.accept() else {
            return Ok(None);
        };

        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;

        Ok(Some(ControlConnection {
            stream,
            address,
            _permit: permit,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::{Duration, Instant};

    fn server(limit: u32) -> ControlServer {
        ControlServer::bind("127.0.0.1:0", limit).unwrap()
    }

    fn accept(server: &ControlServer) -> ControlConnection {
        let deadline = Instant::now() + Duration::from_secs(2);

        loop {
            if let Some(connection) = server.try_accept(|_| true).unwrap() {
                return connection;
            }

            assert!(Instant::now() < deadline, "CONTROL accept timed out");

            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn dedicated_port_is_distinct() {
        assert_eq!(CONTROL_PORT, 18775);
        assert_ne!(CONTROL_PORT, crate::protocol::DEFAULT_PORT);
        assert_ne!(CONTROL_PORT, crate::protocol::DASHBOARD_PORT);
    }

    #[test]
    fn default_control_limit() {
        let s = server(DEFAULT_CONTROL_LIMIT);
        assert_eq!(s.stats().limit, 2);
    }

    #[test]
    fn empty_listener_is_nonblocking() {
        let s = server(2);
        assert!(s.try_accept(|_| true).unwrap().is_none());
    }

    #[test]
    fn control_connection_releases_permit() {
        let s = server(2);

        let _client = TcpStream::connect(s.local_addr().unwrap()).unwrap();

        let connection = accept(&s);

        assert_eq!(s.stats().active, 1);

        drop(connection);

        assert_eq!(s.stats().active, 0);
    }

    #[test]
    fn control_limit_is_enforced() {
        let s = server(1);
        let address = s.local_addr().unwrap();

        let _first = TcpStream::connect(address).unwrap();
        let connection = accept(&s);

        let _second = TcpStream::connect(address).unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);

        while s.stats().rejected == 0 {
            assert!(s.try_accept(|_| true).unwrap().is_none());

            assert!(Instant::now() < deadline);

            thread::sleep(Duration::from_millis(1));
        }

        assert_eq!(s.stats().active, 1);
        assert_eq!(s.stats().rejected, 1);

        drop(connection);

        assert_eq!(s.stats().active, 0);
    }

    #[test]
    fn control_does_not_consume_data_permits() {
        let data = LegacyConnections::new(4);
        let s = server(2);

        let data_permits: Vec<_> = (0..4).map(|_| data.accept().unwrap()).collect();

        let address = s.local_addr().unwrap();

        let _client_a = TcpStream::connect(address).unwrap();
        let control_a = accept(&s);

        let _client_b = TcpStream::connect(address).unwrap();
        let control_b = accept(&s);

        assert_eq!(data.stats().active, 4);
        assert_eq!(s.stats().active, 2);

        drop(control_a);
        drop(control_b);

        assert_eq!(s.stats().active, 0);
        assert_eq!(data.stats().active, 4);

        drop(data_permits);

        assert_eq!(data.stats().active, 0);
    }

    #[test]
    fn control_limits_are_bounded() {
        let s = server(100);

        assert_eq!(s.stats().limit, 8);

        s.configure(0);
        assert_eq!(s.stats().limit, 1);

        s.configure(2);
        assert_eq!(s.stats().limit, 2);
    }

    #[test]
    fn denied_address_consumes_no_permit() {
        let s = server(2);

        let _client = TcpStream::connect(s.local_addr().unwrap()).unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);

        let mut checked = false;

        while !checked {
            assert!(
                s.try_accept(|_| {
                    checked = true;
                    false
                })
                .unwrap()
                .is_none()
            );

            assert!(Instant::now() < deadline);

            if !checked {
                thread::sleep(Duration::from_millis(1));
            }
        }

        assert_eq!(s.stats().active, 0);
        assert_eq!(s.stats().accepted, 0);
    }
}

#[cfg(test)]
mod management_limit_tests {
    use super::*;

    #[test]
    fn management_handle_updates_existing_limit() {
        let server = ControlServer::bind("127.0.0.1:0", 2).unwrap();

        let management = server.connection_control();

        management.configure(6);

        assert_eq!(server.stats().limit, 6);
        assert_eq!(management.stats().limit, 6);
    }

    #[test]
    fn management_handle_preserves_control_limits() {
        let server = ControlServer::bind("127.0.0.1:0", 2).unwrap();

        let management = server.connection_control();

        management.configure(32);
        assert_eq!(server.stats().limit, 8);

        management.configure(0);
        assert_eq!(server.stats().limit, 1);
    }

    #[test]
    fn control_and_data_limits_are_independent() {
        let data = LegacyConnections::new(4);

        let server = ControlServer::bind("127.0.0.1:0", 2).unwrap();

        let management = server.connection_control();

        management.configure(8);
        assert_eq!(data.stats().limit, 4);

        data.configure(16);
        assert_eq!(management.stats().limit, 8);
    }

    #[test]
    fn management_handle_does_not_keep_listener_alive() {
        let server = ControlServer::bind("127.0.0.1:0", 2).unwrap();

        let address = server.local_addr().unwrap();
        let management = server.connection_control();

        drop(server);

        let rebound = TcpListener::bind(address).unwrap();

        assert_eq!(rebound.local_addr().unwrap(), address);
        assert_eq!(management.stats().limit, 2);
    }

    #[test]
    fn lowering_control_limit_preserves_active_permits() {
        let server = ControlServer::bind("127.0.0.1:0", 2).unwrap();

        let management = server.connection_control();

        let a = server.connections.accept().unwrap();
        let b = server.connections.accept().unwrap();

        management.configure(1);

        assert_eq!(management.stats().active, 2);
        assert!(server.connections.accept().is_none());

        drop(a);

        assert_eq!(management.stats().active, 1);
        assert!(server.connections.accept().is_none());

        drop(b);

        let c = server.connections.accept().unwrap();

        assert_eq!(management.stats().active, 1);

        drop(c);

        assert_eq!(management.stats().active, 0);
    }
}
