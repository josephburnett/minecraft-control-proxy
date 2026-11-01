//! Bedrock Edition backend. Implemented by the bedrock agent.
//!
//! Modules (to be created): `codec` (VarInts, strings, NBT-lite for block palettes), `batch`
//! (0xFE framing, compression), `crypto` (AES-256-CTR + SHA-256 trailer, ECDH), `login`
//! (connection request encode/decode, client data, offline mode), `handshake` (listener-side and
//! dialer-side login state machines), `packets` (ids and decoders for the watched set, encoders
//! for injected packets), `relay` (hot path), `observe` (packets -> core state), `actions`
//! (CommandRequest, Text, block placement), `proxy` (Backend impl).

use std::net::SocketAddr;
use std::sync::Arc;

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

pub struct Proxy {
    _private: (),
}

impl Proxy {
    /// Start listening. Returns immediately; sessions are handled in background tasks.
    pub async fn start(
        _config: Config,
        _account: Option<Arc<auth::bedrock::Account>>,
    ) -> Result<Arc<Proxy>, core::Error> {
        Err(core::Error::Unsupported(
            "bedrock proxy not implemented yet".into(),
        ))
    }
}
