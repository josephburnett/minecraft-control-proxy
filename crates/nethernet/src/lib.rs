//! NetherNet: the transport current Bedrock clients and servers use. Implemented by the nethernet agent.
//!
//! NetherNet carries Bedrock game packets over WebRTC data channels (`ReliableDataChannel`,
//! ordered; `UnreliableDataChannel`, unused by the game). Connections are negotiated through a
//! signaling channel:
//! - LAN / dedicated servers: HTTP on the server's TCP port (`GET /v1/join`, `POST /v1/join/{networkId}`)
//!   carrying SDP offer/answer and ICE candidates; plus optional UDP LAN discovery broadcasts so the
//!   proxy appears in the client's LAN games list.
//! - Realms and friends: the Xbox Live signaling WebSocket, authenticated with the account's
//!   Minecraft services token.
//! Payloads are opaque to this crate; Bedrock adds its own `0xFE` batch header. Messages larger
//! than the segment size are split with the NetherNet segment-count prefix and reassembled here.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// What the listener advertises to clients (LAN discovery and the signaling status endpoint).
#[derive(Debug, Clone, Default)]
pub struct Advertisement {
    pub motd: String,
    pub level_name: String,
    pub game_mode: String,
    pub players: u32,
    pub max_players: u32,
    pub protocol_version: i32,
    pub game_version: String,
}

#[derive(Debug, Clone)]
pub struct ListenConfig {
    pub advertisement: Advertisement,
    /// Broadcast LAN discovery responses so the game lists this proxy under LAN games.
    pub lan_discovery: bool,
    pub max_connections: usize,
}

impl Default for ListenConfig {
    fn default() -> Self {
        ListenConfig {
            advertisement: Advertisement::default(),
            lan_discovery: true,
            max_connections: 16,
        }
    }
}

pub struct Listener {
    _private: (),
}

impl Listener {
    /// Bind the HTTP signaling listener (TCP) and the WebRTC/discovery sockets (UDP) on `addr`.
    pub async fn bind(_addr: SocketAddr, _config: ListenConfig) -> io::Result<Listener> {
        Err(io::Error::other("nethernet not implemented yet"))
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        Err(io::Error::other("nethernet not implemented yet"))
    }

    /// Replace what is advertised (e.g. mirror upstream's status).
    pub fn set_advertisement(&self, _adv: Advertisement) {}

    /// Next connection with the reliable data channel open.
    pub async fn accept(&self) -> io::Result<Connection> {
        Err(io::Error::other("nethernet not implemented yet"))
    }
}

/// How to reach a remote network.
pub enum Target {
    /// A dedicated server or LAN host reachable by address: HTTP signaling on that TCP port.
    Lan(SocketAddr),
    /// A NetherNet network id (Realms / friends), negotiated over the Xbox Live signaling service.
    Signaled {
        network_id: u64,
        account: Arc<auth::bedrock::Account>,
    },
}

/// An established NetherNet connection, usable from multiple tasks.
pub struct Connection {
    _private: (),
}

impl Connection {
    pub async fn connect(_target: Target, _timeout: Duration) -> io::Result<Connection> {
        Err(io::Error::other("nethernet not implemented yet"))
    }

    /// Send one payload on the reliable ordered channel. Returns once handed to the transport.
    pub async fn send(&self, _payload: &[u8]) -> io::Result<()> {
        Err(io::Error::other("nethernet not implemented yet"))
    }

    /// Receive the next complete payload in order.
    pub async fn recv(&self) -> io::Result<Vec<u8>> {
        Err(io::Error::other("nethernet not implemented yet"))
    }

    /// Remote address of the selected ICE candidate pair, if known.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        None
    }

    /// Round-trip estimate.
    pub fn latency(&self) -> Duration {
        Duration::ZERO
    }

    pub async fn close(&self) {}
}

/// Query a LAN/dedicated server's status through its signaling endpoint.
pub async fn status(_addr: SocketAddr, _timeout: Duration) -> io::Result<Advertisement> {
    Err(io::Error::other("nethernet not implemented yet"))
}
