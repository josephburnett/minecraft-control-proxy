//! RakNet over UDP. Implemented by the raknet agent.
//!
//! Scope: offline ping/pong, open connection request/reply 1 and 2 with MTU negotiation, frame
//! sets with reliability types, ordering channels, split (fragmented) packets, ACK/NACK with
//! retransmission, connected ping/pong, connection request/accepted/new incoming, disconnect.
//! Payloads are opaque to this crate; Bedrock adds its own `0xFE` header on top.
//!
//! Latency: `send` writes a frame set to the socket immediately (no tick). Payloads larger than
//! the MTU are split and all fragments go out at once.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

/// Listener-side configuration.
#[derive(Debug, Clone)]
pub struct ListenConfig {
    /// Bytes returned in unconnected pong (the Bedrock status string). Changeable at runtime.
    pub pong_data: Vec<u8>,
    /// Maximum concurrent connections.
    pub max_connections: usize,
}

impl Default for ListenConfig {
    fn default() -> Self {
        ListenConfig {
            pong_data: Vec::new(),
            max_connections: 16,
        }
    }
}

pub struct Listener {
    _private: (),
}

impl Listener {
    pub async fn bind(_addr: SocketAddr, _config: ListenConfig) -> io::Result<Listener> {
        Err(io::Error::other("raknet not implemented yet"))
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        Err(io::Error::other("raknet not implemented yet"))
    }

    /// Replace the unconnected pong payload (e.g. mirror upstream's status).
    pub fn set_pong_data(&self, _data: Vec<u8>) {}

    /// Next fully established connection.
    pub async fn accept(&self) -> io::Result<Connection> {
        Err(io::Error::other("raknet not implemented yet"))
    }
}

/// An established RakNet connection, usable from multiple tasks.
pub struct Connection {
    _private: (),
}

impl Connection {
    /// Connect to a server; completes the full RakNet handshake.
    pub async fn connect(_addr: SocketAddr, _timeout: Duration) -> io::Result<Connection> {
        Err(io::Error::other("raknet not implemented yet"))
    }

    /// Send one payload reliably and in order. Returns once it is handed to the socket.
    pub async fn send(&self, _payload: &[u8]) -> io::Result<()> {
        Err(io::Error::other("raknet not implemented yet"))
    }

    /// Receive the next complete payload in order.
    pub async fn recv(&self) -> io::Result<Vec<u8>> {
        Err(io::Error::other("raknet not implemented yet"))
    }

    pub fn peer_addr(&self) -> SocketAddr {
        unimplemented!("raknet not implemented yet")
    }

    pub fn mtu(&self) -> u16 {
        unimplemented!("raknet not implemented yet")
    }

    /// Round-trip estimate from connected pings.
    pub fn latency(&self) -> Duration {
        Duration::ZERO
    }

    /// Send a disconnect notification and release resources.
    pub async fn close(&self) {}
}

/// Unconnected ping: returns the pong payload (Bedrock status string) of a server.
pub async fn ping(_addr: SocketAddr, _timeout: Duration) -> io::Result<Vec<u8>> {
    Err(io::Error::other("raknet not implemented yet"))
}
