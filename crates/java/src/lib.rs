//! Java Edition backend. Implemented by the java agent.
//!
//! Modules (to be created): `codec` (VarInt/VarLong, strings, positions, NBT, text components),
//! `frame` (length prefix, compression, AES-128-CFB8), `login` (handshake/login/configuration
//! state machines for both legs), `packets` (ids per state for the supported protocol, decoders
//! for the watched set, encoders for injected packets), `registry` (block-state table from
//! `data/`), `relay`, `observe`, `actions`, `proxy` (Backend impl).

use std::net::SocketAddr;
use std::sync::Arc;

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

pub struct Proxy {
    _private: (),
}

impl Proxy {
    pub async fn start(
        _config: Config,
        _account: Option<Arc<auth::java::Account>>,
    ) -> Result<Arc<Proxy>, core::Error> {
        Err(core::Error::Unsupported(
            "java proxy not implemented yet".into(),
        ))
    }
}
