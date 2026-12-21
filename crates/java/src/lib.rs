//! Java Edition backend.
//!
//! Wire layer (this crate's protocol modules):
//! - [`codec`]: VarInt/VarLong, strings, positions, UUIDs, bit sets; bounds-checked
//!   [`codec::Reader`] / [`codec::Writer`].
//! - [`nbt`]: network and named NBT. [`text`]: text components to plain text.
//! - [`frame`]: length prefix, zlib compression, AES-128-CFB8 ([`frame::Inbound`] /
//!   [`frame::Outbound`] per leg and direction).
//! - [`crypto`]: login key exchange and the session-server hash.
//! - [`kex`]: the X25519 login key exchange of protocol 779 (26.4), both roles.
//! - [`packets`]: typed packets ([`packets::Packet`]) named by internal ids ([`packet_ids`]).
//! - [`version`]: the bundled versions ([`supported`]) and their per-version data: packet id
//!   tables, registries ([`registry`]) and translations ([`text::Lang`]), from `data/<version>/`.
//! - [`chunk`]: chunk sections and block updates into [`mccore::World`].
//!
//! Session layer:
//! - [`session`]: per-leg state and the lockstep login of both legs.
//! - [`relay`]: the raw two-way relay with the injection channel.
//! - [`observe`]: watched packets -> snapshot, world and events.
//! - [`actions`]: commands (`chat_command`) with feedback attribution, chat via `tellraw`.
//! - [`proxy`]: listener, status mirroring, one session at a time, [`mccore::Backend`].
//! - [`resolve`]: upstream address and SRV resolution.

pub mod actions;
pub mod chunk;
pub mod codec;
pub mod crypto;
pub mod frame;
pub mod kex;
pub mod nbt;
pub mod observe;
pub mod packet_ids;
pub mod packets;
pub mod proxy;
pub mod quiet;
pub mod registry;
pub mod relay;
pub mod resolve;
pub mod session;
pub mod supported;
pub mod text;
pub mod version;

pub use proxy::Proxy;

#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod online_tests;
#[cfg(test)]
mod testbot;

pub use packets::status::{ServerStatus, StatusPlayer, StatusPlayers, StatusVersion};

/// Server list ping over an open connection: handshake (intent status, the newest bundled
/// protocol), status request, ping/pong. Returns the status and the round-trip time of the ping.
pub async fn query_status<S>(
    stream: &mut S,
    host: &str,
    port: u16,
) -> std::io::Result<(ServerStatus, std::time::Duration)>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use packets::Packet;
    use packets::handshake::{Intent, Intention};
    use packets::status::{PingRequest, PongResponse, StatusRequest, StatusResponse};
    use std::io::{Error, ErrorKind};

    let invalid = |e: &dyn std::fmt::Display| Error::new(ErrorKind::InvalidData, e.to_string());
    let mut out = frame::Outbound::new();
    let mut inb = frame::Inbound::new();
    let hello = Intention {
        protocol_version: version::latest().protocol(),
        address: host.to_owned(),
        port,
        intent: Intent::Status,
    };
    out.write_packet(stream, &hello.encode()).await?;
    out.write_packet(stream, &StatusRequest.encode()).await?;
    let closed = || Error::new(ErrorKind::UnexpectedEof, "server closed the connection");
    let pkt = inb.read_packet(stream).await?.ok_or_else(closed)?;
    let status = StatusResponse::decode(&pkt)
        .map_err(|e| invalid(&e))?
        .status()
        .map_err(|e| invalid(&e))?;
    let started = std::time::Instant::now();
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    out.write_packet(stream, &PingRequest { timestamp }.encode())
        .await?;
    let pkt = inb.read_packet(stream).await?.ok_or_else(closed)?;
    let pong = PongResponse::decode(&pkt).map_err(|e| invalid(&e))?;
    if pong.timestamp != timestamp {
        return Err(invalid(&"pong timestamp mismatch"));
    }
    Ok((status, started.elapsed()))
}

use std::net::SocketAddr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamConfig {
    /// Java Realm by numeric id (listed with `mcbridge realms java`).
    Realm(i64),
    /// `host:port` or `host` (port 25565).
    Address(String),
}

#[derive(Debug, Clone)]
pub struct Config {
    pub name: String,
    pub listen: SocketAddr,
    pub upstream: UpstreamConfig,
    /// Verify connecting clients through the session server.
    pub online_mode: bool,
    /// Profile UUIDs (dashless) allowed to use this proxy. Empty means any client.
    pub allow_identities: Vec<String>,
    /// Log in upstream without an account (offline-mode test servers only).
    pub offline: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use packets::Packet;

    #[tokio::test(flavor = "current_thread")]
    async fn status_query_against_fake_server() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let srv = tokio::spawn(async move {
            use packets::handshake::Intention;
            use packets::status::{PingRequest, PongResponse, StatusResponse};
            let mut inb = frame::Inbound::new();
            let mut out = frame::Outbound::new();
            let hs = inb.read_packet(&mut server).await.unwrap().unwrap();
            let hs = Intention::decode_exact(&hs).unwrap();
            assert_eq!(hs.protocol_version, version::latest().protocol());
            assert_eq!(hs.address, "example.net");
            let req = inb.read_packet(&mut server).await.unwrap().unwrap();
            assert_eq!(req, vec![0x00]);
            let json = r#"{"version":{"name":"26.3","protocol":777},"description":"hi"}"#;
            out.write_packet(&mut server, &StatusResponse { json: json.into() }.encode())
                .await
                .unwrap();
            let ping = inb.read_packet(&mut server).await.unwrap().unwrap();
            let ping = PingRequest::decode_exact(&ping).unwrap();
            out.write_packet(
                &mut server,
                &PongResponse {
                    timestamp: ping.timestamp,
                }
                .encode(),
            )
            .await
            .unwrap();
        });
        let (status, _rtt) = query_status(&mut client, "example.net", 25565)
            .await
            .unwrap();
        assert_eq!(status.version.name, "26.3");
        assert_eq!(status.description_plain(), "hi");
        srv.await.unwrap();
    }
}
