//! The webrtc-rs peer connection as NetherNet configures it, and the event plumbing.
//!
//! One `PeerConnection` per NetherNet connection, carrying exactly one SCTP association with
//! the two data channels the game creates:
//! - `ReliableDataChannel`: ordered, reliable (the game stream);
//! - `UnreliableDataChannel`: unordered, `maxRetransmits = 0`.
//!
//! ICE: full ICE (not lite), UDP host candidates on every IPv4 interface, plus srflx/relay when
//! the signaling service supplies STUN/TURN servers; local candidates use IP addresses, never
//! mDNS names. DTLS: webrtc-rs defaults (ECDSA P-256 self-signed certificate, SHA-256
//! fingerprint); the offerer says `setup:actpass` and the answerer picks `active`. SCTP: port
//! 5000, `max-message-size` 262144 like vanilla.

use std::io;
use std::sync::Arc;

use rtc::ice::mdns::MulticastDnsMode;
use rtc::ice::network_type::NetworkType;
use rtc::peer_connection::configuration::setting_engine::SctpMaxMessageSize;
use tokio::sync::mpsc;
use webrtc::data_channel::{DataChannel, RTCDataChannelInit};
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder,
    RTCIceConnectionState, RTCIceGatheringState, RTCIceServer, RTCPeerConnectionIceEvent,
    RTCPeerConnectionState, SettingEngineBuilder,
};

use crate::segment::MAX_MESSAGE_SIZE;
use crate::signal::Candidate;

pub(crate) const RELIABLE_LABEL: &str = "ReliableDataChannel";
pub(crate) const UNRELIABLE_LABEL: &str = "UnreliableDataChannel";

/// A STUN/TURN server as the signaling service hands it out (`TurnAuthServers` entries).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct IceServer {
    #[serde(rename = "Username", default)]
    pub username: String,
    #[serde(rename = "Password", default)]
    pub password: String,
    #[serde(rename = "Urls", default)]
    pub urls: Vec<String>,
}

/// ICE servers and their lifetime from the signaling service (`Signaling_TurnAuth_v1_0`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct Credentials {
    #[serde(rename = "ExpirationInSeconds", default)]
    pub expiration_in_seconds: i64,
    #[serde(rename = "TurnAuthServers", default)]
    pub ice_servers: Vec<IceServer>,
}

pub(crate) type Pc = Arc<dyn PeerConnection>;
pub(crate) type Dc = Arc<dyn DataChannel>;

/// Events from the peer connection's handler, in order.
pub(crate) enum PcEvent {
    Candidate(Candidate),
    GatheringComplete,
    Ice(RTCIceConnectionState),
    State(RTCPeerConnectionState),
    DataChannel(Dc),
}

struct Handler {
    tx: mpsc::UnboundedSender<PcEvent>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        let c = event.candidate;
        let candidate = Candidate {
            foundation: c.foundation.clone(),
            component: c.component.max(1),
            protocol: c.protocol.to_string().to_ascii_lowercase(),
            priority: c.priority,
            address: c.address.clone(),
            port: c.port,
            typ: c.typ.to_string(),
            related: (!c.related_address.is_empty())
                .then(|| (c.related_address.clone(), c.related_port)),
            tcp_type: None,
        };
        let _ = self.tx.send(PcEvent::Candidate(candidate));
    }

    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.tx.send(PcEvent::GatheringComplete);
        }
    }

    async fn on_ice_connection_state_change(&self, state: RTCIceConnectionState) {
        let _ = self.tx.send(PcEvent::Ice(state));
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.tx.send(PcEvent::State(state));
    }

    async fn on_data_channel(&self, dc: Dc) {
        let _ = self.tx.send(PcEvent::DataChannel(dc));
    }
}

/// How to build one peer connection.
#[derive(Debug, Clone, Default)]
pub(crate) struct PeerConfig {
    pub ice_servers: Vec<IceServer>,
    /// Also gather a loopback candidate (peer on this host addressed via 127.0.0.1).
    pub loopback: bool,
}

pub(crate) fn rtc_err(what: &str, e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {e}"))
}

pub(crate) async fn new_peer(
    cfg: &PeerConfig,
) -> io::Result<(Pc, mpsc::UnboundedReceiver<PcEvent>)> {
    let (tx, rx) = mpsc::unbounded_channel();
    let settings = SettingEngineBuilder::new()
        .with_sctp_max_message_size(SctpMaxMessageSize::Bounded(MAX_MESSAGE_SIZE))
        .with_network_types(vec![NetworkType::Udp4])
        .with_multicast_dns_mode(MulticastDnsMode::Disabled)
        .with_include_loopback_candidate(cfg.loopback)
        .build();
    let ice_servers = cfg
        .ice_servers
        .iter()
        .filter(|s| !s.urls.is_empty())
        .map(|s| RTCIceServer {
            urls: s.urls.clone(),
            username: s.username.clone(),
            credential: s.password.clone(),
        })
        .collect();
    let mut udp_addrs = vec!["0.0.0.0:0".to_string()];
    if cfg.loopback {
        udp_addrs.push("127.0.0.1:0".to_string());
    }
    let pc = PeerConnectionBuilder::new()
        .with_configuration(
            RTCConfigurationBuilder::new()
                .with_ice_servers(ice_servers)
                .build(),
        )
        .with_setting_engine(settings)
        .with_handler(Arc::new(Handler { tx }))
        .with_udp_addrs(udp_addrs)
        .build()
        .await
        .map_err(|e| rtc_err("create peer connection", e))?;
    Ok((Arc::new(pc), rx))
}

/// Create the two data channels exactly as the game does (dialer side).
pub(crate) async fn create_channels(pc: &Pc) -> io::Result<(Dc, Dc)> {
    let reliable = pc
        .create_data_channel(
            RELIABLE_LABEL,
            Some(RTCDataChannelInit {
                ordered: true,
                ..Default::default()
            }),
        )
        .await
        .map_err(|e| rtc_err("create ReliableDataChannel", e))?;
    let unreliable = pc
        .create_data_channel(
            UNRELIABLE_LABEL,
            Some(RTCDataChannelInit {
                ordered: false,
                max_retransmits: Some(0),
                ..Default::default()
            }),
        )
        .await
        .map_err(|e| rtc_err("create UnreliableDataChannel", e))?;
    Ok((reliable, unreliable))
}

/// Which of the two NetherNet channels `dc` is, if its parameters match exactly.
pub(crate) async fn classify(dc: &Dc) -> Option<bool> {
    let label = dc.label().await.ok()?;
    let ordered = dc.ordered().await.ok()?;
    let retransmits = dc.max_retransmits().await.ok()?;
    let lifetime = dc.max_packet_life_time().await.ok()?;
    let protocol = dc.protocol().await.ok()?;
    log::debug!(
        "nethernet: data channel {label:?}: ordered {ordered}, max retransmits {retransmits:?}, \
         max lifetime {lifetime:?}, protocol {protocol:?}"
    );
    if !protocol.is_empty() || lifetime.is_some() {
        return None;
    }
    match label.as_str() {
        RELIABLE_LABEL if ordered && matches!(retransmits, None | Some(0)) => Some(true),
        // webrtc-rs does not surface the DCEP reliability parameter of channels the peer
        // opened (always `None`), so only the ordering can be checked here.
        UNRELIABLE_LABEL if !ordered && matches!(retransmits, None | Some(0)) => Some(false),
        _ => None,
    }
}
