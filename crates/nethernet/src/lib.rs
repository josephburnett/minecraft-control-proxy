//! NetherNet: the transport current Bedrock clients and servers use.
//!
//! NetherNet carries Bedrock game packets over WebRTC data channels (`ReliableDataChannel`,
//! ordered; `UnreliableDataChannel`, unordered with no retransmits). Connections are
//! negotiated through a signaling channel:
//! - Dedicated servers / "Add server": HTTP on the server's TCP port (`GET /v1/join`,
//!   `POST /v1/join/{networkId}`) carrying the SDP offer and answer with all candidates inline.
//! - LAN games: UDP discovery on port 7551 (requests/responses list the game; message packets
//!   carry the signals, with trickle ICE). The listener answers discovery so the proxy
//!   appears in the client's LAN games list.
//! - Realms and friends: the Xbox Live / minecraft-services signaling WebSocket (JSON-RPC),
//!   authenticated with the account's Minecraft services token.
//!
//! Payloads are opaque to this crate: a Bedrock batch (there is no `0xFE` header on NetherNet). Payloads larger
//! than the segment size are split with the NetherNet segment-count prefix and reassembled
//! here. See `README.md` for the protocol as implemented.

pub mod discovery;
pub mod http_signaling;
pub mod segment;
pub mod signal;
pub mod xbl_signaling;

mod conn;
mod dial;
mod listener;
mod negotiate;
mod peer;
mod ws;

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

pub use conn::Reliability;
pub use peer::{Credentials, IceServer};
pub use signal::{ErrorCode, Identity, PeerIdentity};

/// What the listener advertises to clients (LAN discovery and the signaling status endpoint).
#[derive(Debug, Clone, Default)]
pub struct Advertisement {
    pub motd: String,
    pub level_name: String,
    /// `Survival`, `Creative` or `Adventure` (case-insensitive; a digit 0-2 also works).
    pub game_mode: String,
    pub players: u32,
    pub max_players: u32,
    pub protocol_version: i32,
    pub game_version: String,
}

impl Advertisement {
    pub(crate) fn game_type(&self) -> i32 {
        match self.game_mode.trim().to_ascii_lowercase().as_str() {
            "creative" | "1" => 1,
            "adventure" | "2" => 2,
            _ => 0,
        }
    }

    pub(crate) fn status(&self) -> http_signaling::Status {
        http_signaling::Status {
            name: self.motd.clone(),
            protocol: self.protocol_version,
            version: self.game_version.clone(),
            level: self.level_name.clone(),
            players: self.players as i32,
            max_players: self.max_players as i32,
            game_type: self.game_type(),
        }
    }

    pub(crate) fn server_data(&self) -> discovery::ServerData {
        discovery::ServerData {
            server_name: self.motd.clone(),
            protocol: self.protocol_version,
            version: self.game_version.clone(),
            level_name: self.level_name.clone(),
            game_type: self.game_type(),
            player_count: self.players as i32,
            max_player_count: self.max_players as i32,
            editor_world: false,
            hardcore: false,
            accepts_online_auth: true,
            accepts_self_signed_auth: true,
            nonce: String::new(),
            connection_type: discovery::CONNECTION_TYPE_LAN,
        }
    }

    pub(crate) fn from_status(s: &http_signaling::Status) -> Advertisement {
        Advertisement {
            motd: s.name.clone(),
            level_name: s.level.clone(),
            game_mode: match s.game_type {
                1 => "Creative",
                2 => "Adventure",
                _ => "Survival",
            }
            .to_string(),
            players: s.players.max(0) as u32,
            max_players: s.max_players.max(0) as u32,
            protocol_version: s.protocol,
            game_version: s.version.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ListenConfig {
    pub advertisement: Advertisement,
    /// Answer LAN discovery on UDP 7551 (and accept LAN-signaled connections) so the game
    /// lists this proxy under LAN games. Failure to bind 7551 is logged, not fatal.
    pub lan_discovery: bool,
    /// Connections being negotiated or established at once; further offers are refused.
    pub max_connections: usize,
    /// The operator key that signs the server identity in every answer. Clients remember it
    /// (trust on first use over plaintext HTTP), so pass a persistent key; `None` generates a
    /// fresh one per process.
    pub identity_key: Option<p384::ecdsa::SigningKey>,
    /// Accept offers without an `a=identity` assertion. Vanilla clients always send one.
    pub allow_anonymous: bool,
    /// The listener's NetherNet network id (LAN discovery sender id). Random when `None`.
    pub network_id: Option<u64>,
    /// How long one negotiation (offer to open data channels) may take.
    pub negotiation_timeout: Duration,
    /// UDP port for LAN discovery. The game only uses 7551; other values are for tests.
    pub discovery_port: u16,
}

impl Default for ListenConfig {
    fn default() -> Self {
        ListenConfig {
            advertisement: Advertisement::default(),
            lan_discovery: true,
            max_connections: 16,
            identity_key: None,
            allow_anonymous: false,
            network_id: None,
            negotiation_timeout: Duration::from_secs(15),
            discovery_port: discovery::DISCOVERY_PORT,
        }
    }
}

/// Accepts NetherNet connections: HTTP signaling on a TCP port plus LAN discovery.
pub struct Listener {
    inner: Arc<listener::Inner>,
}

impl Listener {
    /// Bind the HTTP signaling listener (TCP) on `addr` and, if enabled, the LAN discovery
    /// socket (UDP 7551). WebRTC itself uses one ephemeral UDP socket per interface per
    /// connection (webrtc-rs has no shared UDP mux), like BDS without `server-udp-ports`.
    pub async fn bind(addr: SocketAddr, config: ListenConfig) -> io::Result<Listener> {
        Ok(Listener {
            inner: listener::Inner::bind(addr, config).await?,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.inner.local_addr())
    }

    /// The network id LAN clients address this listener by.
    pub fn network_id(&self) -> u64 {
        self.inner.network_id()
    }

    /// Replace what is advertised (e.g. mirror upstream's status).
    pub fn set_advertisement(&self, adv: Advertisement) {
        self.inner.set_advertisement(adv)
    }

    /// Next connection with the reliable data channel open.
    pub async fn accept(&self) -> io::Result<Connection> {
        Ok(Connection {
            inner: self.inner.accept().await?,
        })
    }

    /// Stop accepting. Established connections stay open.
    pub fn close(&self) {
        self.inner.close()
    }
}

/// How to reach a remote network.
pub enum Target {
    /// A dedicated server or LAN host reachable by address: HTTP signaling on that TCP port.
    Lan(SocketAddr),
    /// A LAN game signaled over UDP discovery messages. `addr` is the host's discovery
    /// endpoint (`ip:7551`, or the broadcast address); without `network_id` the first host
    /// that answers a discovery request is used.
    LanDiscovery {
        addr: SocketAddr,
        network_id: Option<u64>,
    },
    /// A NetherNet network id (Realms / friends), negotiated over the Xbox Live signaling
    /// service. The id is opaque (decimal or UUID-shaped, as the Realms API returns it).
    Signaled {
        network_id: String,
        account: Arc<auth::bedrock::Account>,
    },
}

/// Options for [`Connection::connect_with`].
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    /// Bound on the whole negotiation (signaling, ICE, DTLS, SCTP, data channel open).
    pub timeout: Duration,
    /// The identity to present in the offer. Online servers and Realms expect the multiplayer
    /// token for the same P-384 key the Bedrock login uses; `None` uses a fresh self-signed
    /// identity (fine for offline servers).
    pub identity: Option<Identity>,
    /// Fail when the answer has no `a=identity` (vanilla servers always send one).
    pub require_server_identity: bool,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        ConnectOptions {
            timeout: Duration::from_secs(15),
            identity: None,
            require_server_identity: false,
        }
    }
}

/// An established NetherNet connection, usable from multiple tasks.
///
/// `recv` must be called from one task at a time (calls are serialised); `send` may be called
/// concurrently and each payload's segments go out contiguously.
pub struct Connection {
    inner: Arc<conn::Inner>,
}

impl Connection {
    pub async fn connect(target: Target, timeout: Duration) -> io::Result<Connection> {
        Self::connect_with(
            target,
            ConnectOptions {
                timeout,
                ..ConnectOptions::default()
            },
        )
        .await
    }

    pub async fn connect_with(target: Target, options: ConnectOptions) -> io::Result<Connection> {
        Ok(Connection {
            inner: dial::connect(target, options).await?,
        })
    }

    /// Send one payload on the reliable ordered channel. Returns once handed to the transport
    /// (no batching or flush timer).
    pub async fn send(&self, payload: &[u8]) -> io::Result<()> {
        self.inner.send(payload, Reliability::Reliable).await
    }

    /// Send on the given channel. Unreliable payloads must fit one segment.
    pub async fn send_on(&self, reliability: Reliability, payload: &[u8]) -> io::Result<()> {
        self.inner.send(payload, reliability).await
    }

    /// Receive the next complete payload from the reliable channel, in order. After the
    /// connection closes (either side, or transport failure) this returns an error: kind
    /// `ConnectionReset` when the peer or the transport ended it, `ConnectionAborted` after a
    /// local [`close`](Connection::close). Payloads queued before the close are delivered first.
    pub async fn recv(&self) -> io::Result<Vec<u8>> {
        self.inner.recv().await
    }

    /// Receive the next payload from `UnreliableDataChannel` (dropped when not read promptly).
    pub async fn recv_unreliable(&self) -> io::Result<Vec<u8>> {
        self.inner.recv_unreliable().await
    }

    /// Remote address of the selected ICE candidate pair, if known.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.inner.peer_addr()
    }

    /// Round-trip time of the selected ICE candidate pair (STUN consent checks), sampled every
    /// two seconds; zero until the first sample.
    pub fn latency(&self) -> Duration {
        self.inner.latency()
    }

    /// Largest payload per segment (negotiated SCTP max message size minus one).
    pub fn segment_size(&self) -> usize {
        self.inner.segment_size()
    }

    /// Largest payload `send` accepts (255 segments).
    pub fn max_payload(&self) -> usize {
        self.inner.segment_size() * segment::MAX_SEGMENTS
    }

    /// The identity the peer proved in its SDP (`a=identity`). For clients this is their
    /// multiplayer token and key: the Bedrock layer should check the Login token's `cpk`
    /// matches [`PeerIdentity::public_key`].
    pub fn peer_identity(&self) -> Option<&PeerIdentity> {
        self.inner.peer_identity()
    }

    /// The NetherNet connection id of this connection.
    pub fn connection_id(&self) -> u64 {
        self.inner.connection_id()
    }

    /// The remote network id (the client's for accepted connections).
    pub fn network_id(&self) -> &str {
        self.inner.network_id()
    }

    pub fn is_closed(&self) -> bool {
        self.inner.is_closed()
    }

    /// Close the data channels and the peer connection. The peer sees its `recv` fail.
    pub async fn close(&self) {
        self.inner.close().await
    }
}

/// Query a LAN/dedicated server's status through its signaling endpoint.
pub async fn status(addr: SocketAddr, timeout: Duration) -> io::Result<Advertisement> {
    let (_, s) = http_signaling::probe(addr, timeout).await?;
    Ok(Advertisement::from_status(&s))
}
