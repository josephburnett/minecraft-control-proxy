//! Bedrock Edition backend.
//!
//! Wire layer (this crate's lower half):
//! - [`codec`]: little-endian primitives, varints, [`codec::Reader`]/[`codec::Writer`].
//! - [`nbt`]: Bedrock NBT (network varint form and fixed little-endian form).
//! - [`batch`]: `0xFE` game packet batches, compression, packet headers.
//! - [`crypto`]: P-384 ECDH key agreement, AES-256-CTR stream with SHA-256 trailers, the
//!   `ServerToClientHandshake` JWT.
//! - [`jwt`]: ES384 compact JWS (private; to be deduplicated with `auth` once it exposes one).
//! - [`login`]: Login packet connection request (token and legacy chain), client data, identity.
//! - [`packets`]: packet ids and typed decoders/encoders for the watched and injected set.
//! - [`chunk`]: LevelChunk / SubChunk decoding into `mccore::world::Section`s, block registry.
//!
//! Session layer:
//! - [`transport`]: the message transport trait (NetherNet connection, in-memory pair).
//! - [`session`]: legs and the listener-side and dialer-side login handshakes.
//! - [`relay`]: the two relay tasks (hot path) and packet injection.
//! - [`observe`]: decoded copies of watched packets -> snapshot, world, events, learned client
//!   conventions.
//! - [`actions`]: chat, commands and block placement as the player.
//! - [`proxy`]: the listener, session lifecycle and the `mccore::Backend` impl.

pub mod actions;
pub mod batch;
pub mod chunk;
pub mod codec;
pub mod crypto;
pub mod jwt;
pub mod login;
pub mod nbt;
pub mod observe;
pub mod packets;
pub mod proxy;
pub mod relay;
pub mod session;
pub mod transport;

#[cfg(test)]
mod testutil;

pub use proxy::Proxy;

/// Protocol version constants for the supported release.
pub mod protocol {
    /// Network protocol number of the supported release (gophertunnel v1.63.0).
    pub const PROTOCOL_VERSION: i32 = 2225;
    /// Game version string of the supported release.
    pub const GAME_VERSION: &str = "1.26.60";
}

/// The Bedrock status string carried in a RakNet unconnected pong:
/// `MCPE;motd;protocol;version;players;max;guid;submotd;gamemode;gamemodeNum;port4;port6;`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// `MCPE` or `MCEE`.
    pub edition: String,
    pub motd: String,
    pub protocol: i32,
    pub version: String,
    pub players: i32,
    pub max_players: i32,
    pub server_guid: u64,
    pub sub_motd: String,
    pub game_mode: String,
    pub game_mode_num: i32,
    pub port_v4: u16,
    pub port_v6: u16,
}

impl Default for Status {
    fn default() -> Self {
        Status {
            edition: "MCPE".into(),
            motd: "mcbridge".into(),
            protocol: protocol::PROTOCOL_VERSION,
            version: protocol::GAME_VERSION.into(),
            players: 0,
            max_players: 1,
            server_guid: 0,
            sub_motd: "mcbridge".into(),
            game_mode: "Survival".into(),
            game_mode_num: 1,
            port_v4: 19132,
            port_v6: 19133,
        }
    }
}

/// Build the status string. Semicolons in text fields are replaced so they cannot break the format.
pub fn status_string(s: &Status) -> String {
    let clean = |t: &str| t.replace(';', ":");
    format!(
        "{};{};{};{};{};{};{};{};{};{};{};{};",
        clean(&s.edition),
        clean(&s.motd),
        s.protocol,
        clean(&s.version),
        s.players,
        s.max_players,
        s.server_guid,
        clean(&s.sub_motd),
        clean(&s.game_mode),
        s.game_mode_num,
        s.port_v4,
        s.port_v6
    )
}

/// Parse a status string. Missing trailing fields take defaults (many servers omit the ports);
/// the first six fields are required.
pub fn parse_status_string(data: &str) -> Option<Status> {
    let f: Vec<&str> = data.split(';').collect();
    if f.len() < 6 {
        return None;
    }
    let d = Status::default();
    let get = |i: usize| f.get(i).copied().filter(|s| !s.is_empty());
    Some(Status {
        edition: f[0].to_string(),
        motd: f[1].to_string(),
        protocol: f[2].parse().ok()?,
        version: f[3].to_string(),
        players: f[4].parse().ok()?,
        max_players: f[5].parse().ok()?,
        server_guid: get(6).and_then(|s| s.parse().ok()).unwrap_or(0),
        sub_motd: get(7).map(str::to_string).unwrap_or_default(),
        game_mode: get(8).map(str::to_string).unwrap_or(d.game_mode),
        game_mode_num: get(9)
            .and_then(|s| s.parse().ok())
            .unwrap_or(d.game_mode_num),
        port_v4: get(10).and_then(|s| s.parse().ok()).unwrap_or(0),
        port_v6: get(11).and_then(|s| s.parse().ok()).unwrap_or(0),
    })
}

use std::net::SocketAddr;

/// Upstream selection for a Bedrock proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamConfig {
    /// Resolve a Realm through the Realms API.
    RealmInvite(String),
    /// Connect directly.
    Address(String),
}

#[derive(Debug, Clone)]
pub struct Config {
    pub name: String,
    pub listen: SocketAddr,
    pub upstream: UpstreamConfig,
    /// XUIDs allowed to use this proxy. Empty means any client (only safe on loopback).
    pub allow_identities: Vec<String>,
    /// Use an offline (self-signed) login upstream. For offline-mode test servers only.
    pub offline: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_round_trip() {
        let s = Status {
            motd: "Hello; world".into(),
            players: 3,
            max_players: 10,
            server_guid: 1234567890123,
            ..Status::default()
        };
        let text = status_string(&s);
        assert!(text.starts_with("MCPE;Hello: world;2225;1.26.60;3;10;1234567890123;"));
        let back = parse_status_string(&text).unwrap();
        assert_eq!(back.motd, "Hello: world");
        assert_eq!(back.players, 3);
        assert_eq!(back.server_guid, 1234567890123);
        assert_eq!(back.port_v4, 19132);
        let short = parse_status_string("MCPE;Dedicated Server;800;1.21.0;0;10").unwrap();
        assert_eq!(short.protocol, 800);
        assert!(parse_status_string("MCPE;x").is_none());
    }
}
