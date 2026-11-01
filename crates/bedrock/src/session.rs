//! Session legs and the two login handshakes.
//!
//! The proxy terminates encryption on both legs, so each leg completes the part of the login that
//! is cryptographically bound to the proxy (DESIGN.md "Lockstep handshake"):
//!
//! ```text
//! client leg (we are the server)           upstream leg (we are the client)
//! <- RequestNetworkSettings                 -> RequestNetworkSettings (client's protocol)
//! -> NetworkSettings (no compression)       <- NetworkSettings (server's choice)
//! <- Login  (parse, verify identity)        -> Login (client's client data, proxy's identity)
//! -> ServerToClientHandshake, encrypt       <- ServerToClientHandshake, encrypt
//! <- ClientToServerHandshake                -> ClientToServerHandshake
//! -> PlayStatus(LoginSuccess)  [*]          <- PlayStatus(LoginSuccess)
//! ```
//!
//! `[*]` is sent by [`finish_client_login`] only once the upstream leg has logged in, so a failed
//! upstream login can still be reported to the client with a Disconnect. Everything after that
//! (ResourcePacksInfo onward, ClientCacheStatus included) is relayed raw by `relay`.
//!
//! Packet order is enforced like gophertunnel's `expectedIDs` (`conn.go`): each step names the
//! packet ids it accepts. A Disconnect or a failing PlayStatus from the peer ends the handshake
//! with its message. Other packets that arrive early (gophertunnel "defers" them; servers may
//! send ResourcePacksInfo before PlayStatus(LoginSuccess), `dial.go`) are kept in order in
//! [`Leg::pending`] and forwarded when the relay starts. Every step has a timeout.
//!
//! On NetherNet (DTLS-encrypted, `Transport::minecraft_encryption` false) the two handshake
//! packets are skipped, as gophertunnel does when its transport disables encryption: the client
//! leg goes from Login straight to PlayStatus(LoginSuccess), and the upstream server does too.

use crate::batch::{Batch, BatchDecoder, BatchEncoder, Compression, peek_id};
use crate::crypto;
use crate::jwt::KeyPair;
use crate::login::{self, ParsedRequest, UpstreamAuth, UpstreamOptions};
use crate::packets::{self, Packet, ids, play_status};
use crate::transport::Transport;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::time::Duration;

/// Default timeout of one handshake step.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(15);

/// Packets deferred during a handshake before we give up (gophertunnel has no limit; this only
/// guards memory against a misbehaving peer).
const MAX_DEFERRED: usize = 1024;

/// `DeviceOS` value of Android (gophertunnel `protocol.DeviceAndroid`).
pub const DEVICE_OS_ANDROID: i64 = 1;

#[derive(Debug)]
pub enum SessionError {
    Io(io::Error),
    /// A handshake step did not complete in time.
    Timeout(String),
    /// The peer violated the protocol.
    Protocol(String),
    /// The peer ended the login (Disconnect packet or failing PlayStatus).
    Disconnected(String),
    /// We refused the connecting client (identity not allowed or not verifiable).
    Refused(String),
    /// Upstream authentication (token minting, Realm resolution) failed.
    Auth(String),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Io(e) => write!(f, "io: {e}"),
            SessionError::Timeout(s) => write!(f, "timed out waiting for {s}"),
            SessionError::Protocol(s) => write!(f, "protocol: {s}"),
            SessionError::Disconnected(s) => write!(f, "disconnected: {s}"),
            SessionError::Refused(s) => write!(f, "refused: {s}"),
            SessionError::Auth(s) => write!(f, "auth: {s}"),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<io::Error> for SessionError {
    fn from(e: io::Error) -> Self {
        SessionError::Io(e)
    }
}

impl From<crate::codec::Error> for SessionError {
    fn from(e: crate::codec::Error) -> Self {
        SessionError::Protocol(e.to_string())
    }
}

impl From<SessionError> for mccore::Error {
    fn from(e: SessionError) -> Self {
        match e {
            SessionError::Io(e) => mccore::Error::Io(e.to_string()),
            SessionError::Timeout(_) => mccore::Error::Timeout,
            other => mccore::Error::Protocol(other.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, SessionError>;

/// One side of a session: transport plus framing state.
pub struct Leg<T: Transport> {
    pub transport: Arc<T>,
    pub enc: BatchEncoder,
    pub dec: BatchDecoder,
    /// Packets received during the handshake that belong to the relay phase, in arrival order.
    pub pending: VecDeque<Vec<u8>>,
    /// Packets of the last received batch not yet looked at by the handshake.
    inbox: VecDeque<Vec<u8>>,
    /// `"client"` or `"upstream"`, for errors and logs.
    pub name: &'static str,
    pub step_timeout: Duration,
    /// Run the Minecraft encryption handshake (false on NetherNet, which is DTLS-encrypted).
    pub encryption: bool,
}

impl<T: Transport> Leg<T> {
    pub fn new(transport: Arc<T>, name: &'static str) -> Leg<T> {
        let mut enc = BatchEncoder::new();
        let mut dec = BatchDecoder::new();
        enc.set_header(transport.batch_header());
        dec.set_header(transport.batch_header());
        let encryption = transport.minecraft_encryption();
        Leg {
            transport,
            enc,
            dec,
            encryption,
            pending: VecDeque::new(),
            inbox: VecDeque::new(),
            name,
            step_timeout: STEP_TIMEOUT,
        }
    }

    /// Send packets (each with its header) as one batch now.
    pub async fn send_raw<P: AsRef<[u8]>>(&mut self, packets: &[P]) -> Result<()> {
        let frame = self.enc.encode(packets)?;
        self.transport.send(&frame).await?;
        Ok(())
    }

    /// Encode and send one packet as its own batch.
    pub async fn send<P: Packet>(&mut self, p: &P) -> Result<()> {
        self.send_raw(&[packets::encode_packet(p)]).await
    }

    /// Receive and decode one frame.
    pub async fn recv_batch(&mut self) -> Result<Batch> {
        let frame = self.transport.recv().await?;
        Ok(self.dec.decode(frame)?)
    }

    /// Wait for the next packet whose id is in `expected` (gophertunnel `expect`). Disconnect
    /// and failing PlayStatus end the handshake; other packets are deferred to `pending`.
    pub async fn expect(&mut self, expected: &[u32], what: &str) -> Result<(u32, Vec<u8>)> {
        let deadline = tokio::time::Instant::now() + self.step_timeout;
        loop {
            while let Some(pk) = self.inbox.pop_front() {
                let (id, _) = peek_id(&pk)?;
                if id == ids::DISCONNECT {
                    let d: packets::Disconnect = packets::decode_packet(&pk)
                        .map_err(|e| SessionError::Protocol(format!("disconnect: {e}")))?;
                    let msg = if d.message.is_empty() {
                        format!("{} sent Disconnect (reason {})", self.name, d.reason)
                    } else {
                        d.message
                    };
                    return Err(SessionError::Disconnected(msg));
                }
                if id == ids::PLAY_STATUS {
                    let s: packets::PlayStatus = packets::decode_packet(&pk)?;
                    if let Some(msg) = play_status_failure(s.status) {
                        return Err(SessionError::Disconnected(msg.into()));
                    }
                }
                if expected.contains(&id) {
                    return Ok((id, pk));
                }
                log::debug!(
                    "{} leg: deferring {} ({id}) while waiting for {what}",
                    self.name,
                    ids::name(id).unwrap_or("unknown")
                );
                if self.pending.len() >= MAX_DEFERRED {
                    return Err(SessionError::Protocol(format!(
                        "{} sent too many packets before {what}",
                        self.name
                    )));
                }
                self.pending.push_back(pk);
            }
            let batch = match tokio::time::timeout_at(deadline, self.recv_batch()).await {
                Ok(b) => b?,
                Err(_) => return Err(SessionError::Timeout(format!("{what} from {}", self.name))),
            };
            self.inbox.extend(batch.iter().map(<[u8]>::to_vec));
        }
    }

    /// Move packets left in the inbox (received with the last handshake packet) to `pending`.
    fn drain_inbox(&mut self) {
        self.pending.extend(self.inbox.drain(..));
    }

    /// Send a Disconnect with `message`, give the transport a moment to deliver it, then close.
    pub async fn disconnect(&mut self, message: &str) {
        let pk = packets::Disconnect {
            reason: 0,
            hide_disconnection_screen: false,
            message: message.to_string(),
            filtered_message: String::new(),
        };
        if let Err(e) = self.send(&pk).await {
            log::debug!("{} leg: sending Disconnect failed: {e}", self.name);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.transport.close().await;
    }
}

/// Human readable message for a failing PlayStatus (gophertunnel `handlePlayStatus`).
pub fn play_status_failure(status: i32) -> Option<&'static str> {
    Some(match status {
        play_status::LOGIN_SUCCESS | play_status::PLAYER_SPAWN => return None,
        play_status::LOGIN_FAILED_CLIENT => "client outdated",
        play_status::LOGIN_FAILED_SERVER => "server outdated",
        play_status::LOGIN_FAILED_INVALID_TENANT => "invalid edu edition game owner",
        play_status::LOGIN_FAILED_VANILLA_EDU => "cannot join an edu edition game on vanilla",
        play_status::LOGIN_FAILED_EDU_VANILLA => "cannot join a vanilla game on edu edition",
        play_status::LOGIN_FAILED_SERVER_FULL => "server full",
        play_status::LOGIN_FAILED_EDITOR_VANILLA => "cannot join a vanilla game on editor",
        play_status::LOGIN_FAILED_VANILLA_EDITOR => "cannot join an editor game on vanilla",
        _ => "unknown play status",
    })
}

// ---------------------------------------------------------------------------------------------
// Client leg (listener side)
// ---------------------------------------------------------------------------------------------

/// Who may use the proxy.
pub struct ClientPolicy<'a> {
    /// Allowed XUIDs; empty trusts the parsed identity (loopback only, enforced by the binary).
    pub allow_identities: &'a [String],
    /// Required when `allow_identities` is not empty.
    pub verifier: Option<&'a login::TokenVerifier>,
}

/// Result of the client leg's login.
#[derive(Debug, Clone)]
pub struct ClientLogin {
    pub parsed: ParsedRequest,
    /// Protocol the client declared (presented unchanged to upstream).
    pub protocol: i32,
    /// Identity: verified when an allow list is configured, as claimed otherwise.
    pub identity: login::IdentityData,
    pub verified: bool,
}

/// Run the listener side of the login up to (not including) PlayStatus(LoginSuccess).
/// On refusal the client gets a Disconnect with the reason and the leg is closed.
pub async fn accept_client<T: Transport>(
    leg: &mut Leg<T>,
    policy: &ClientPolicy<'_>,
) -> Result<ClientLogin> {
    let (_, pk) = leg
        .expect(&[ids::REQUEST_NETWORK_SETTINGS], "RequestNetworkSettings")
        .await?;
    let rns: packets::RequestNetworkSettings = packets::decode_packet(&pk)?;
    let protocol = rns.client_protocol;
    if protocol != crate::protocol::PROTOCOL_VERSION {
        log::warn!(
            "client protocol {protocol} differs from {}; relaying anyway, observation may fail",
            crate::protocol::PROTOCOL_VERSION
        );
    }
    // Lowest latency on the client leg: no compression (DESIGN.md "Hot path").
    leg.send(&packets::NetworkSettings {
        compression_threshold: 0,
        compression_algorithm: Compression::None.settings_id(),
        client_throttle: false,
        client_throttle_threshold: 0,
        client_throttle_scalar: 0.0,
    })
    .await?;
    leg.enc.enable_compression(Compression::None, 0);
    leg.dec.enable_compression(0);

    let (_, pk) = leg.expect(&[ids::LOGIN], "Login").await?;
    let login_pk: packets::Login = packets::decode_packet(&pk)?;
    if login_pk.client_protocol != protocol {
        log::warn!(
            "client Login protocol {} differs from RequestNetworkSettings {protocol}",
            login_pk.client_protocol
        );
    }
    let parsed = match login::parse_request(&login_pk.connection_request) {
        Ok(p) => p,
        Err(e) => {
            leg.disconnect("Invalid login request.").await;
            return Err(SessionError::Refused(format!("parse login: {e}")));
        }
    };

    // gophertunnel `handleLogin` (publicKeyConn): the key the client proved on the transport
    // (NetherNet `a=identity`) must be the key of its Login, or the Login could be replayed.
    if let Some(der) = leg.transport.peer_public_key()
        && der != crate::jwt::public_key_der(&parsed.client_key)
    {
        leg.disconnect("Identity public key mismatch.").await;
        return Err(SessionError::Refused(
            "Login key differs from the transport identity key".into(),
        ));
    }

    let mut identity = parsed.identity.clone();
    let mut verified = false;
    if !policy.allow_identities.is_empty() {
        let Some(verifier) = policy.verifier else {
            leg.disconnect("The proxy cannot verify your identity.")
                .await;
            return Err(SessionError::Refused("no identity verifier".into()));
        };
        match verifier.verify(&parsed).await {
            Ok(id) => {
                if !policy.allow_identities.contains(&id.xuid) {
                    leg.disconnect("You are not allowed to use this proxy.")
                        .await;
                    return Err(SessionError::Refused(format!(
                        "XUID {} ({}) is not in allow_identities",
                        id.xuid, id.display_name
                    )));
                }
                identity = id;
                verified = true;
            }
            Err(e) => {
                leg.disconnect("You must be logged in with Xbox Live to join.")
                    .await;
                return Err(SessionError::Refused(format!("identity verification: {e}")));
            }
        }
    }

    if !leg.encryption {
        // gophertunnel `handleLogin` with encryption disabled (NetherNet): no
        // ServerToClientHandshake; the next packet from us is PlayStatus(LoginSuccess).
        leg.drain_inbox();
        return Ok(ClientLogin {
            parsed,
            protocol,
            identity,
            verified,
        });
    }

    // Encryption (gophertunnel `enableEncryption`): the handshake JWT goes out in plaintext,
    // everything after it is encrypted in both directions.
    let key = KeyPair::generate();
    let salt = crypto::random_salt();
    let jwt = crypto::server_handshake_jwt(&key, &salt);
    leg.send(&packets::ServerToClientHandshake {
        jwt: jwt.into_bytes(),
    })
    .await?;
    let secret = crypto::derive_key(&key, &parsed.client_key, &salt);
    let (enc, dec) = crypto::session_ciphers(secret);
    leg.enc.enable_encryption(enc);
    leg.dec.enable_encryption(dec);

    leg.expect(
        &[ids::CLIENT_TO_SERVER_HANDSHAKE],
        "ClientToServerHandshake",
    )
    .await?;
    leg.drain_inbox();
    Ok(ClientLogin {
        parsed,
        protocol,
        identity,
        verified,
    })
}

/// Last step of the client leg: PlayStatus(LoginSuccess). From here the client sends
/// ClientCacheStatus and expects ResourcePacksInfo, both relayed.
pub async fn finish_client_login<T: Transport>(leg: &mut Leg<T>) -> Result<()> {
    leg.send(&packets::PlayStatus {
        status: play_status::LOGIN_SUCCESS,
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// Upstream leg (dialer side)
// ---------------------------------------------------------------------------------------------

/// Result of the upstream login.
#[derive(Debug, Clone)]
pub struct UpstreamInfo {
    /// Compression the server chose.
    pub compression: Compression,
    pub compression_threshold: u16,
    /// Identity the server knows the player by.
    pub identity: login::IdentityData,
    pub encrypted: bool,
}

/// Run the dialer side of the login (gophertunnel `Dialer.DialContext` up to LoginSuccess).
/// The upstream PlayStatus(LoginSuccess) is consumed here; packets that arrive before it are
/// deferred to `leg.pending`.
pub async fn dial_upstream<T: Transport>(
    leg: &mut Leg<T>,
    client: &ClientLogin,
    key: &KeyPair,
    auth: &UpstreamAuth,
    server_address: &str,
) -> Result<UpstreamInfo> {
    leg.send(&packets::RequestNetworkSettings {
        client_protocol: client.protocol,
    })
    .await?;
    let (_, pk) = leg
        .expect(&[ids::NETWORK_SETTINGS], "NetworkSettings")
        .await?;
    let ns: packets::NetworkSettings = packets::decode_packet(&pk)?;
    log::debug!("upstream NetworkSettings: {ns:?}");
    let compression = Compression::from_settings_id(ns.compression_algorithm).ok_or_else(|| {
        SessionError::Protocol(format!(
            "unknown compression algorithm {}",
            ns.compression_algorithm
        ))
    })?;
    leg.enc
        .enable_compression(compression, ns.compression_threshold as usize);
    leg.dec.enable_compression(0);

    let request = login::build_upstream_request(
        &client.parsed,
        key,
        auth,
        &UpstreamOptions {
            server_address: server_address.to_string(),
            // The auth crate's SISU flow is the Minecraft for Android title; gophertunnel's
            // setAndroidData forces Android and the protocol's game version for the same
            // reason. Offline logins keep the client's values (gophertunnel only forces them
            // for authenticated logins).
            device_os: match auth {
                UpstreamAuth::Token { .. } => Some(DEVICE_OS_ANDROID),
                UpstreamAuth::Offline { .. } => None,
            },
            game_version: match auth {
                UpstreamAuth::Token { .. } => Some(crate::protocol::GAME_VERSION.to_string()),
                UpstreamAuth::Offline { .. } => None,
            },
        },
    );
    log::debug!(
        "upstream Login: connection request of {} bytes",
        request.len()
    );
    leg.send(&packets::Login {
        client_protocol: client.protocol,
        connection_request: request,
    })
    .await?;

    // Servers without encryption skip the handshake and go straight to PlayStatus.
    let (id, pk) = leg
        .expect(
            &[ids::SERVER_TO_CLIENT_HANDSHAKE, ids::PLAY_STATUS],
            "ServerToClientHandshake",
        )
        .await?;
    let mut encrypted = false;
    let status_pk = if id == ids::SERVER_TO_CLIENT_HANDSHAKE {
        let hs: packets::ServerToClientHandshake = packets::decode_packet(&pk)?;
        let token = String::from_utf8(hs.jwt)
            .map_err(|_| SessionError::Protocol("handshake JWT is not UTF-8".into()))?;
        let (server_key, salt) = crypto::parse_server_handshake(&token)
            .map_err(|e| SessionError::Protocol(format!("server handshake: {e}")))?;
        // On a transport without Minecraft encryption gophertunnel still answers the
        // handshake but its encoder ignores EnableEncryption; do the same.
        if leg.encryption {
            let secret = crypto::derive_key(key, &server_key, &salt);
            let (enc, dec) = crypto::session_ciphers(secret);
            leg.enc.enable_encryption(enc);
            leg.dec.enable_encryption(dec);
            encrypted = true;
        }
        leg.send(&packets::ClientToServerHandshake).await?;
        leg.expect(&[ids::PLAY_STATUS], "PlayStatus(LoginSuccess)")
            .await?
            .1
    } else {
        pk
    };
    // `expect` already turned failing statuses into errors; PlayerSpawn this early is a
    // protocol violation.
    let status: packets::PlayStatus = packets::decode_packet(&status_pk)?;
    if status.status != play_status::LOGIN_SUCCESS {
        return Err(SessionError::Protocol(format!(
            "unexpected PlayStatus {} during login",
            status.status
        )));
    }
    leg.drain_inbox();
    Ok(UpstreamInfo {
        compression,
        compression_threshold: ns.compression_threshold,
        identity: auth.identity().clone(),
        encrypted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use crate::transport::MemTransport;

    fn open_policy() -> ClientPolicy<'static> {
        ClientPolicy {
            allow_identities: &[],
            verifier: None,
        }
    }

    #[tokio::test]
    async fn dialer_and_listener_complete_login_and_encrypt() {
        let (a, b) = MemTransport::pair();
        let server = tokio::spawn(async move {
            let mut leg = Leg::new(Arc::new(b), "client");
            let login = accept_client(&mut leg, &open_policy()).await.unwrap();
            finish_client_login(&mut leg).await.unwrap();
            leg.send(&packets::ResourcePacksInfo { raw: vec![0, 1, 2] })
                .await
                .unwrap();
            (leg, login)
        });
        let (key, client) = game_client("Steve");
        let mut leg = Leg::new(Arc::new(a), "upstream");
        let info = dial_upstream(&mut leg, &client, &key, &offline_auth("Steve"), "srv:19132")
            .await
            .unwrap();
        assert!(info.encrypted);
        assert_eq!(info.compression, Compression::None);
        assert_eq!(info.identity.display_name, "Steve");
        let (mut server_leg, login) = server.await.unwrap();
        assert_eq!(login.identity.display_name, "Steve");
        assert_eq!(login.protocol, crate::protocol::PROTOCOL_VERSION);
        assert_eq!(login.parsed.client_data_raw["ServerAddress"], "srv:19132");
        assert_eq!(login.parsed.client_data_raw["DeviceModel"], "Test Device");
        assert!(leg.enc.is_encrypted() && leg.dec.is_encrypted());
        // Post-login traffic flows encrypted in both directions.
        let b = leg.recv_batch().await.unwrap();
        assert_eq!(
            peek_id(b.get(0).unwrap()).unwrap().0,
            ids::RESOURCE_PACKS_INFO
        );
        leg.send(&packets::ClientCacheStatus { enabled: true })
            .await
            .unwrap();
        let b = server_leg.recv_batch().await.unwrap();
        assert_eq!(
            peek_id(b.get(0).unwrap()).unwrap().0,
            ids::CLIENT_CACHE_STATUS
        );
    }

    #[tokio::test]
    async fn nethernet_framing_skips_encryption_handshake() {
        let (mut a, mut b) = MemTransport::pair();
        a.nethernet_framing = true;
        b.nethernet_framing = true;
        let (a, b) = (Arc::new(a), Arc::new(b));
        let server = tokio::spawn(async move {
            let mut leg = Leg::new(b, "client");
            let login = accept_client(&mut leg, &open_policy()).await.unwrap();
            finish_client_login(&mut leg).await.unwrap();
            leg.send(&packets::ResourcePacksInfo { raw: vec![] })
                .await
                .unwrap();
            login
        });
        // Watch the raw frames: none has the 0xFE header.
        let (key, client) = game_client("Steve");
        let mut leg = Leg::new(a.clone(), "upstream");
        let info = dial_upstream(&mut leg, &client, &key, &offline_auth("Steve"), "s:1")
            .await
            .unwrap();
        assert!(!info.encrypted);
        assert!(!leg.enc.is_encrypted());
        server.await.unwrap();
        let raw = a.recv().await.unwrap();
        assert_eq!(raw[0], 0xff, "compression byte first, no 0xFE header");
        let mut d = BatchDecoder::new();
        d.set_header(false);
        d.enable_compression(0);
        let b = d.decode(raw).unwrap();
        assert_eq!(
            peek_id(b.get(0).unwrap()).unwrap().0,
            ids::RESOURCE_PACKS_INFO
        );
    }

    /// A server that compresses with flate and sends ResourcePacksInfo before LoginSuccess.
    #[tokio::test]
    async fn dialer_follows_server_compression_and_defers_early_packets() {
        let (a, b) = MemTransport::pair();
        let server = tokio::spawn(async move {
            let mut leg = Leg::new(Arc::new(b), "client");
            leg.expect(&[ids::REQUEST_NETWORK_SETTINGS], "rns")
                .await
                .unwrap();
            leg.send(&packets::NetworkSettings {
                compression_threshold: 1,
                compression_algorithm: Compression::Flate.settings_id(),
                ..Default::default()
            })
            .await
            .unwrap();
            leg.enc.enable_compression(Compression::Flate, 1);
            leg.dec.enable_compression(0);
            let (_, login_pk) = leg.expect(&[ids::LOGIN], "login").await.unwrap();
            let l: packets::Login = packets::decode_packet(&login_pk).unwrap();
            let parsed = login::parse_request(&l.connection_request).unwrap();
            let key = KeyPair::generate();
            let salt = crypto::random_salt();
            leg.send(&packets::ServerToClientHandshake {
                jwt: crypto::server_handshake_jwt(&key, &salt).into_bytes(),
            })
            .await
            .unwrap();
            let (e, d) =
                crypto::session_ciphers(crypto::derive_key(&key, &parsed.client_key, &salt));
            leg.enc.enable_encryption(e);
            leg.dec.enable_encryption(d);
            leg.expect(&[ids::CLIENT_TO_SERVER_HANDSHAKE], "c2s")
                .await
                .unwrap();
            leg.send_raw(&[
                pk_rpi(),
                pk(&packets::PlayStatus {
                    status: play_status::LOGIN_SUCCESS,
                }),
            ])
            .await
            .unwrap();
            leg
        });
        let (key, client) = game_client("Alex");
        let mut leg = Leg::new(Arc::new(a), "upstream");
        let info = dial_upstream(&mut leg, &client, &key, &offline_auth("Alex"), "srv:1")
            .await
            .unwrap();
        assert_eq!(info.compression, Compression::Flate);
        assert_eq!(info.compression_threshold, 1);
        assert_eq!(leg.pending.len(), 1, "RPI deferred, LoginSuccess consumed");
        assert_eq!(
            peek_id(&leg.pending[0]).unwrap().0,
            ids::RESOURCE_PACKS_INFO
        );
        assert_eq!(leg.enc.compression(), Some(Compression::Flate));
        server.await.unwrap();
    }

    fn pk_rpi() -> Vec<u8> {
        pk(&packets::ResourcePacksInfo { raw: vec![9, 9] })
    }

    async fn dial_against(
        script: impl FnOnce(Leg<MemTransport>) -> futures_box::BoxFut + Send + 'static,
    ) -> Result<UpstreamInfo> {
        let (a, b) = MemTransport::pair();
        let server = tokio::spawn(script(Leg::new(Arc::new(b), "client")));
        let (key, client) = game_client("Steve");
        let mut leg = Leg::new(Arc::new(a), "upstream");
        leg.step_timeout = Duration::from_millis(300);
        let r = dial_upstream(&mut leg, &client, &key, &offline_auth("Steve"), "s:1").await;
        server.abort();
        r
    }

    mod futures_box {
        pub type BoxFut = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
    }

    #[tokio::test]
    async fn dialer_reports_disconnect_play_status_and_timeout() {
        let r = dial_against(|mut leg| {
            Box::pin(async move {
                leg.expect(&[ids::REQUEST_NETWORK_SETTINGS], "rns")
                    .await
                    .unwrap();
                leg.send(&packets::Disconnect {
                    message: "Server is whitelisted".into(),
                    ..Default::default()
                })
                .await
                .unwrap();
            })
        })
        .await;
        match r {
            Err(SessionError::Disconnected(m)) => assert_eq!(m, "Server is whitelisted"),
            other => panic!("{other:?}"),
        }
        let r = dial_against(|mut leg| {
            Box::pin(async move {
                leg.expect(&[ids::REQUEST_NETWORK_SETTINGS], "rns")
                    .await
                    .unwrap();
                leg.send(&packets::PlayStatus {
                    status: play_status::LOGIN_FAILED_SERVER_FULL,
                })
                .await
                .unwrap();
            })
        })
        .await;
        match r {
            Err(SessionError::Disconnected(m)) => assert_eq!(m, "server full"),
            other => panic!("{other:?}"),
        }
        let r = dial_against(|mut leg| {
            Box::pin(async move {
                let _ = leg.expect(&[ids::REQUEST_NETWORK_SETTINGS], "rns").await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            })
        })
        .await;
        assert!(matches!(r, Err(SessionError::Timeout(_))), "{r:?}");
    }

    #[tokio::test]
    async fn listener_enforces_order_and_defers_strays() {
        let (a, b) = MemTransport::pair();
        let a = Arc::new(a);
        let server = tokio::spawn(async move {
            let mut leg = Leg::new(Arc::new(b), "client");
            leg.step_timeout = Duration::from_millis(500);
            accept_client(&mut leg, &open_policy()).await
        });
        // A stray packet before RequestNetworkSettings, then nothing: deferred, then timeout.
        let mut c = Leg::new(a.clone(), "upstream");
        c.send(&packets::ClientCacheStatus { enabled: false })
            .await
            .unwrap();
        let r = server.await.unwrap();
        assert!(
            matches!(r, Err(SessionError::Timeout(ref w)) if w.contains("RequestNetworkSettings")),
            "{r:?}"
        );
    }

    async fn refused_with(
        allow: Vec<String>,
        verifier: Option<login::TokenVerifier>,
        peer_key: Option<Vec<u8>>,
    ) -> (Result<ClientLogin>, Result<UpstreamInfo>) {
        let (a, mut b) = MemTransport::pair();
        b.peer_key = peer_key;
        let server = tokio::spawn(async move {
            let mut leg = Leg::new(Arc::new(b), "client");
            let policy = ClientPolicy {
                allow_identities: &allow,
                verifier: verifier.as_ref(),
            };
            accept_client(&mut leg, &policy).await
        });
        let (key, client) = game_client("Mallory");
        let mut leg = Leg::new(Arc::new(a), "upstream");
        let r = dial_upstream(&mut leg, &client, &key, &offline_auth("Mallory"), "s:1").await;
        (server.await.unwrap(), r)
    }

    #[tokio::test]
    async fn listener_refuses_unverifiable_and_mismatched_clients() {
        // Allow list without a verifier.
        let (s, c) = refused_with(vec!["123".into()], None, None).await;
        assert!(matches!(s, Err(SessionError::Refused(_))), "{s:?}");
        match c {
            Err(SessionError::Disconnected(m)) => assert!(m.contains("cannot verify"), "{m}"),
            other => panic!("{other:?}"),
        }
        // Allow list with a verifier: a self-signed (offline) login is not Xbox authenticated.
        let fetch: login::JwksFetcher = Arc::new(|| Box::pin(async { Ok(login::Jwks::default()) }));
        let v = login::TokenVerifier::new("https://issuer", fetch);
        let (s, c) = refused_with(vec!["123".into()], Some(v), None).await;
        assert!(
            matches!(s, Err(SessionError::Refused(ref m)) if m.contains("verification")),
            "{s:?}"
        );
        match c {
            Err(SessionError::Disconnected(m)) => assert!(m.contains("Xbox Live"), "{m}"),
            other => panic!("{other:?}"),
        }
        // Transport identity key differs from the Login key (replay protection).
        let other = KeyPair::generate().public_der();
        let (s, c) = refused_with(vec![], None, Some(other)).await;
        assert!(
            matches!(s, Err(SessionError::Refused(ref m)) if m.contains("transport identity")),
            "{s:?}"
        );
        assert!(matches!(c, Err(SessionError::Disconnected(_))), "{c:?}");
    }

    #[tokio::test]
    async fn listener_accepts_matching_transport_key() {
        let (a, mut b) = MemTransport::pair();
        let (key, client) = game_client("Steve");
        // The dialer re-signs with its own session key; that key is what the transport proved.
        let session_key = KeyPair::generate();
        b.peer_key = Some(session_key.public_der());
        let server = tokio::spawn(async move {
            let mut leg = Leg::new(Arc::new(b), "client");
            let r = accept_client(&mut leg, &open_policy()).await;
            if r.is_ok() {
                finish_client_login(&mut leg).await.unwrap();
            }
            r
        });
        drop(key);
        let mut leg = Leg::new(Arc::new(a), "upstream");
        dial_upstream(
            &mut leg,
            &client,
            &session_key,
            &offline_auth("Steve"),
            "s:1",
        )
        .await
        .unwrap();
        server.await.unwrap().unwrap();
    }
}
