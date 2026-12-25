// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::io;
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct State {
    stopping: bool,
    next_id: u64,
    clients: BTreeMap<u64, TcpStream>,
}

#[derive(Default)]
pub struct ClientRegistry {
    state: Mutex<State>,
}

pub struct ClientGuard {
    owner: Arc<ClientRegistry>,
    id: u64,
}

impl ClientRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn register(self: &Arc<Self>, stream: &TcpStream) -> io::Result<ClientGuard> {
        let mut state = self.state.lock().unwrap();

        if state.stopping {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Server is stopping",
            ));
        }

        let socket = stream.try_clone()?;

        let id = state.next_id;

        state.next_id = id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Client identifier overflow"))?;

        state.clients.insert(id, socket);

        Ok(ClientGuard {
            owner: Arc::clone(self),
            id,
        })
    }

    pub fn active(&self) -> usize {
        self.state.lock().unwrap().clients.len()
    }

    pub fn snapshot(&self) -> (usize, BTreeMap<String, usize>) {
        let state = self.state.lock().unwrap();
        let mut peers = BTreeMap::new();

        for stream in state.clients.values() {
            if let Ok(address) = stream.peer_addr() {
                *peers.entry(address.ip().to_string()).or_insert(0) += 1;
            }
        }

        (state.clients.len(), peers)
    }

    pub fn shutdown_all(&self) {
        let mut state = self.state.lock().unwrap();

        state.stopping = true;

        for stream in state.clients.values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub fn is_stopping(&self) -> bool {
        self.state.lock().unwrap().stopping
    }
}

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.owner.state.lock().unwrap().clients.remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::time::Duration;

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();

        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();

        let (server, _) = listener.accept().unwrap();

        (client, server)
    }

    #[test]
    fn register_and_release() {
        let registry = ClientRegistry::new();

        let (_client, server) = pair();

        let guard = registry.register(&server).unwrap();

        assert_eq!(registry.active(), 1);

        drop(guard);

        assert_eq!(registry.active(), 0);
    }

    #[test]
    fn shutdown_closes_connection() {
        let registry = ClientRegistry::new();

        let (mut client, server) = pair();

        let guard = registry.register(&server).unwrap();

        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        registry.shutdown_all();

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

        assert!(registry.is_stopping());

        drop(guard);

        assert_eq!(registry.active(), 0);
    }

    #[test]
    fn stopping_rejects_new_clients() {
        let registry = ClientRegistry::new();

        registry.shutdown_all();

        let (_client, server) = pair();

        assert!(registry.register(&server).is_err());

        assert_eq!(registry.active(), 0);
    }

    #[test]
    fn multiple_clients_tracked() {
        let registry = ClientRegistry::new();

        let (_a, server_a) = pair();
        let (_b, server_b) = pair();

        let a = registry.register(&server_a).unwrap();

        let b = registry.register(&server_b).unwrap();

        assert_eq!(registry.active(), 2);

        let (active, peers) = registry.snapshot();

        assert_eq!(active, 2);
        assert_eq!(peers.get("127.0.0.1"), Some(&2));

        drop(a);

        let (active, peers) = registry.snapshot();

        assert_eq!(active, 1);
        assert_eq!(peers.get("127.0.0.1"), Some(&1));

        assert_eq!(registry.active(), 1);

        drop(b);

        assert_eq!(registry.active(), 0);
    }
}
