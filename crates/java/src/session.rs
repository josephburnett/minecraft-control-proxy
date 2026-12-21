//! Per-leg connection state and the two login legs.
//!
//! The proxy terminates encryption and compression on both legs, so it completes the part of
//! the login handshake that is bound to itself with each side, in lockstep. Protocol 777
//! (26.3), the RSA handshake:
//!
//! ```text
//!  client                      proxy                         server
//!  Intention, Hello  ------->  [online_mode: EncryptionRequest/Key with the proxy's
//!                               RSA key, session server hasJoined, allow_identities]
//!                              Intention (client's protocol, upstream host:port, login)
//!                              Hello (proxy account, or the client's own when offline) ->
//!                              <- EncryptionRequest   Key ->   [session server join]
//!                              <- LoginCompression    (upstream leg only)
//!                  <-------    <- CustomQuery / CookieRequest (relayed raw both ways)
//!                  <-------    <- LoginFinished (relayed raw)
//!  LoginAcknowledged ----->    -> LoginAcknowledged (relayed raw)
//!  configuration and play: relayed raw by [`crate::relay`]
//! ```
//!
//! Protocol 779 (26.4), the X25519 exchange of [`crate::kex`] (`docs/JAVA-LOGIN-779.md`):
//!
//! ```text
//!  client                      proxy                         server
//!  Intention, Hello  ------->  [online_mode: key / key with a fresh X25519 key, session
//!                               server hasJoined, apply_options(encryption) /
//!                               options_applied, then the client leg is encrypted;
//!                               offline: nothing, like a vanilla offline server]
//!                              Intention, Hello ->
//!                              <- key   [session server join]   key ->
//!                              <- apply_options   options_applied ->   (upstream encrypted)
//!                              <- setup_compression (threshold remembered)
//!                  <-------    <- custom_query / cookie_request (relayed raw both ways)
//!                  <-------    <- login_finished (options byte rewritten to 0)
//!  login_acknowledged ---->    -> login_acknowledged (relayed raw; upstream compressed after it)
//!  configuration and play: relayed raw by [`crate::relay`]
//! ```
//!
//! The client leg is never compressed: an uncompressed stream is valid and is the
//! lowest-latency option. In 777 that means not sending `LoginCompression`; in 779 the last
//! byte of `login_finished` tells the client whether to compress, so that one byte is cleared
//! on the way to the client (the only login packet the proxy alters; everything after login is
//! relayed unaltered). Every step waits at most [`STEP_TIMEOUT`].
//!
//! At debug level every login packet of both legs is logged by name and size (never contents).
//! A failure on either leg reaches the game client as a login disconnect with the reason, as
//! long as the client is still in the login state.
//!
//! A client on a protocol newer than every bundled version ([`version::Support::Newer`]) logs
//! in with the newest version's flow and ids, its own protocol number in the handshake and the
//! key exchange transcript; [`Leg::unsupported`] marks both legs, so the relay passes
//! configuration and play through without looking at packet ids. If that login fails, the
//! client is told its version is unsupported, with the supported versions and the reason.

use crate::codec::{self, Reader, Writer};
use crate::crypto::{self, ServerKey};
use crate::frame::{Inbound, Outbound};
use crate::kex::{self, KexPacket, Role, SessionKeys};
use crate::packets::handshake::{Intent, Intention};
use crate::packets::ids;
use crate::packets::login::{
    EncryptionRequest, Hello, Key, LoginCompression, LoginDisconnect, LoginFinished,
};
use crate::packets::{Direction, GameProfile, Packet, Space, split_id};
use crate::version::{self, Version};
use mccore::{BoxFuture, Error};
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use uuid::Uuid;

/// Longest wait for any single login step.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(15);

/// Connection state of one direction of a leg.
pub use crate::packets::State as Phase;

/// One TCP connection (client leg or upstream leg): split halves plus framing state.
pub struct Leg<R, W> {
    pub reader: R,
    pub writer: W,
    pub inbound: Inbound,
    pub outbound: Outbound,
    pub phase: Phase,
    /// Who is on the other end, for error messages (`client 127.0.0.1:5555`).
    pub peer: String,
    /// The protocol this connection speaks: [`version::oldest`] until the handshake selects one.
    pub version: &'static Version,
    /// The client's protocol when it is newer than every bundled version: login used
    /// `version`'s flow, and configuration and play ids are unknown.
    pub unsupported: Option<i32>,
}

/// A leg over a real TCP stream.
pub type TcpLeg = Leg<OwnedReadHalf, OwnedWriteHalf>;

impl TcpLeg {
    /// Wrap a TCP stream. Sets `TCP_NODELAY`: every packet goes out immediately.
    pub fn tcp(stream: TcpStream, peer: impl Into<String>) -> TcpLeg {
        let _ = stream.set_nodelay(true);
        let (r, w) = stream.into_split();
        Leg::new(r, w, peer)
    }
}

impl<R, W> Leg<R, W>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    pub fn new(reader: R, writer: W, peer: impl Into<String>) -> Leg<R, W> {
        Leg {
            reader,
            writer,
            inbound: Inbound::new(),
            outbound: Outbound::new(),
            phase: Phase::Handshake,
            peer: peer.into(),
            version: version::oldest(),
            unsupported: None,
        }
    }

    /// Encode a typed packet with this leg's wire ids and send it.
    pub async fn send_packet<P: Packet>(&mut self, packet: &P) -> Result<(), Error> {
        let bytes = packet
            .encode_for(self.version)
            .map_err(|e| Error::Protocol(format!("to {}: {e}", self.peer)))?;
        self.trace_sent(P::SPACE.direction, &bytes);
        self.send(&bytes).await
    }

    /// Encode a 779 key exchange packet ([`crate::kex`]) under this leg's wire id for the
    /// login packet `internal` travelling `dir`, and send it.
    pub async fn send_kex<P: KexPacket>(
        &mut self,
        dir: Direction,
        internal: i32,
        packet: &P,
    ) -> Result<(), Error> {
        let space = Space::new(Phase::Login, dir);
        let Some(wire) = self.version.wire_id(space, internal) else {
            let e = codec::Error::NotInVersion {
                packet: crate::packets::internal_name(space, internal).unwrap_or("?"),
                version: self.version.name(),
            };
            return Err(Error::Protocol(format!("to {}: {e}", self.peer)));
        };
        let mut w = Writer::with_capacity(96);
        w.varint(wire);
        packet.encode_body(&mut w);
        let bytes = w.into_inner();
        self.trace_sent(dir, &bytes);
        self.send(&bytes).await
    }

    /// Internal id ([`ids`]) of a packet received in the current phase, travelling `dir`
    /// (`-1` when this version has no such packet).
    pub fn internal_id(&self, dir: Direction, packet: &[u8]) -> Result<i32, Error> {
        let (wire, _) =
            split_id(packet).map_err(|e| Error::Protocol(format!("from {}: {e}", self.peer)))?;
        Ok(self.version.internal_id(Space::new(self.phase, dir), wire))
    }

    /// Resource name of a packet of the current phase travelling `dir`, for logs.
    pub fn packet_name(&self, dir: Direction, packet: &[u8]) -> &'static str {
        let space = Space::new(self.phase, dir);
        split_id(packet)
            .ok()
            .and_then(|(wire, _)| {
                crate::packets::internal_name(space, self.version.internal_id(space, wire))
            })
            .unwrap_or("unknown packet")
    }

    /// Debug log of a login-time packet we are about to send: name and size only.
    fn trace_sent(&self, dir: Direction, packet: &[u8]) {
        if log::log_enabled!(log::Level::Debug)
            && matches!(self.phase, Phase::Handshake | Phase::Login)
        {
            log::debug!(
                "login: proxy -> {}: {} ({} bytes)",
                self.peer,
                self.packet_name(dir, packet),
                packet.len()
            );
        }
    }

    /// [`recv`](Self::recv) for login steps: the packet travels `dir` and is logged at debug
    /// level by name and size.
    pub async fn recv_step(&mut self, dir: Direction, what: &str) -> Result<Vec<u8>, Error> {
        let p = self.recv(what).await.inspect_err(|e| {
            log::debug!("login: {e}");
        })?;
        log::debug!(
            "login: {} -> proxy: {} ({} bytes)",
            self.peer,
            self.packet_name(dir, &p),
            p.len()
        );
        Ok(p)
    }

    /// [`send`](Self::send) for login steps: a raw packet travelling `dir`, logged at debug
    /// level by name and size.
    pub async fn send_step(&mut self, dir: Direction, packet: &[u8]) -> Result<(), Error> {
        self.trace_sent(dir, packet);
        self.send(packet).await
    }

    /// Next packet, waiting at most [`STEP_TIMEOUT`]. EOF is an error naming `what`.
    pub async fn recv(&mut self, what: &str) -> Result<Vec<u8>, Error> {
        match tokio::time::timeout(STEP_TIMEOUT, self.inbound.read_packet(&mut self.reader)).await {
            Err(_) => Err(Error::Io(format!(
                "timed out after {}s waiting for {what} from {}",
                STEP_TIMEOUT.as_secs(),
                self.peer
            ))),
            Ok(Err(e)) => Err(Error::Io(format!("reading {what} from {}: {e}", self.peer))),
            Ok(Ok(None)) => Err(Error::Io(format!(
                "{} closed the connection while we waited for {what}",
                self.peer
            ))),
            Ok(Ok(Some(p))) => Ok(p),
        }
    }

    /// Frame and send one packet now.
    pub async fn send(&mut self, packet: &[u8]) -> Result<(), Error> {
        let fut = self.outbound.write_packet(&mut self.writer, packet);
        match tokio::time::timeout(STEP_TIMEOUT, fut).await {
            Err(_) => Err(Error::Io(format!("timed out writing to {}", self.peer))),
            Ok(Err(e)) => Err(Error::Io(format!("writing to {}: {e}", self.peer))),
            Ok(Ok(())) => Ok(()),
        }
    }

    /// Switch on the 779 encryption for both directions of this leg, as `role`'s end.
    pub fn encrypt_with(&mut self, keys: &SessionKeys, role: Role) {
        let (inbound, outbound) = match role {
            Role::Server => (keys.client_to_server(), keys.server_to_client()),
            Role::Client => (keys.server_to_client(), keys.client_to_server()),
        };
        self.inbound
            .enable_encryption_with_iv(&inbound.key, &inbound.iv);
        self.outbound
            .enable_encryption_with_iv(&outbound.key, &outbound.iv);
        log::debug!("login: {} leg encrypted from here on", self.peer);
    }

    /// Switch compression on or off for both directions of this leg.
    pub fn compress_with(&mut self, threshold: Option<usize>) {
        self.inbound.set_compression(threshold);
        self.outbound.set_compression(threshold);
        log::debug!(
            "login: {} leg compression threshold {threshold:?} from here on",
            self.peer
        );
    }

    /// Best-effort close: half-close our side so queued bytes are delivered before FIN.
    pub async fn close(&mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(1), self.writer.shutdown()).await;
    }
}

/// The fields of a 779 key exchange packet whose id was already matched through the leg's
/// version.
pub fn kex_decode<P: KexPacket>(packet: &[u8]) -> codec::Result<P> {
    let (_, body) = split_id(packet)?;
    let mut r = Reader::new(body);
    let p = P::decode_body(&mut r)?;
    r.finish()?;
    Ok(p)
}

/// A 779 `login_finished`: the packet as before plus exactly one trailing options byte.
pub fn decode_login_finished_779(
    v: &'static Version,
    packet: &[u8],
) -> codec::Result<(LoginFinished, u8)> {
    let (_, body) = split_id(packet)?;
    let mut r = Reader::with_version(body, v);
    let finished = LoginFinished::decode_body(&mut r)?;
    let options = r.u8()?;
    r.finish()?;
    Ok((finished, options))
}

/// Read the client's `Intention` (first packet on every connection).
pub async fn read_intention<R, W>(leg: &mut Leg<R, W>) -> Result<Intention, Error>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let p = leg.recv("handshake").await?;
    let intention = Intention::decode(&p)
        .map_err(|e| Error::Protocol(format!("bad handshake from {}: {e}", leg.peer)))?;
    leg.phase = match intention.intent {
        Intent::Status => Phase::Status,
        Intent::Login | Intent::Transfer => Phase::Login,
    };
    if leg.phase == Phase::Login {
        log::debug!(
            "login: {} -> proxy: minecraft:intention ({} bytes, protocol {}, {:?})",
            leg.peer,
            p.len(),
            intention.protocol_version,
            intention.intent
        );
    }
    Ok(intention)
}

/// Select the leg's version from the client's handshake. A protocol newer than every bundled
/// version gets the newest one with [`Leg::unsupported`] set; any other protocol the proxy does
/// not bundle gets a login disconnect naming the supported versions (after the client's
/// `Hello`, which it sends right behind the handshake).
pub async fn select_version<R, W>(
    leg: &mut Leg<R, W>,
    intention: &Intention,
) -> Result<&'static Version, Error>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    match version::support(intention.protocol_version) {
        version::Support::Bundled(v) => {
            leg.version = v;
            return Ok(v);
        }
        version::Support::Newer(v) => {
            log::warn!(
                "{} uses protocol {}, newer than every bundled version: trying the {} login, \
                 then relaying without observation or tools",
                leg.peer,
                intention.protocol_version,
                v.name()
            );
            leg.version = v;
            leg.unsupported = Some(intention.protocol_version);
            return Ok(v);
        }
        version::Support::Refused => {}
    }
    let msg = version::unsupported_message(intention.protocol_version);
    log::warn!("refusing {}: {msg}", leg.peer);
    let _ = leg.recv("login hello").await;
    Err(refuse(leg, &msg).await)
}

/// Session server check for connecting clients: `(username, server_hash)` -> profile.
pub type HasJoinedFn = Arc<
    dyn Fn(String, String) -> BoxFuture<'static, Result<auth::java::Profile, String>> + Send + Sync,
>;

/// The real session server check ([`auth::java::has_joined`]).
pub fn session_server_has_joined() -> HasJoinedFn {
    Arc::new(|name, hash| {
        Box::pin(async move {
            auth::java::has_joined(&name, &hash)
                .await
                .map_err(|e| e.to_string())
        })
    })
}

/// How the client leg authenticates connecting players.
#[derive(Clone)]
pub struct ClientAuth {
    /// Encrypt the client leg and verify the player through the session server.
    pub online_mode: bool,
    /// Dashless profile UUIDs allowed to connect; empty allows anyone.
    pub allow_identities: Vec<String>,
    /// The proxy's RSA key (required when `online_mode` and the client speaks a protocol
    /// before 779; later protocols use a fresh X25519 key per login).
    pub key: Option<Arc<ServerKey>>,
    pub has_joined: HasJoinedFn,
}

impl ClientAuth {
    /// No encryption, no verification, anyone allowed.
    pub fn offline() -> ClientAuth {
        ClientAuth {
            online_mode: false,
            allow_identities: Vec::new(),
            key: None,
            has_joined: session_server_has_joined(),
        }
    }
}

/// A client that completed its half of login up to the point where the proxy dials upstream.
pub struct ClientHello<R, W> {
    pub leg: Leg<R, W>,
    pub intention: Intention,
    /// The client's `Hello` (name and the UUID it claims).
    pub hello: Hello,
    /// Profile confirmed by the session server (online mode only).
    pub verified: Option<auth::java::Profile>,
}

/// Dashless lower-case form of a UUID string (with or without dashes).
pub fn dashless(id: &str) -> String {
    id.chars()
        .filter(|c| *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Send a login-state disconnect to the client (best effort) and return `err`.
pub async fn refuse<R, W>(leg: &mut Leg<R, W>, message: &str) -> Error
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    log::debug!("login: refusing {}: {message}", leg.peer);
    // `login_disconnect` is id 0 with the same layout in every version.
    let _ = leg.send_packet(&LoginDisconnect::plain(message)).await;
    leg.close().await;
    Error::Protocol(format!("client refused: {message}"))
}

/// A login failure the game client is told about with a login disconnect.
struct Refusal(String);

impl From<Error> for Refusal {
    fn from(e: Error) -> Refusal {
        Refusal(match e {
            Error::Io(m) | Error::Protocol(m) => m,
            other => other.to_string(),
        })
    }
}

/// How a failed login is worded for the game client. On a protocol newer than every bundled
/// version the failure is most likely the version itself, so the client gets the refusal any
/// unsupported protocol gets, with what went wrong.
fn login_failure<R, W>(leg: &Leg<R, W>, msg: &str) -> String {
    match leg.unsupported {
        Some(protocol) => format!(
            "{} (mcbridge tried the {} login: {msg})",
            version::unsupported_message(protocol),
            leg.version.name()
        ),
        None => msg.to_owned(),
    }
}

/// Client leg after `Intention`: read `Hello`, authenticate (online mode) and check the allow
/// list. On refusal the client gets a `LoginDisconnect` with the reason.
pub async fn accept_client<R, W>(
    mut leg: Leg<R, W>,
    intention: Intention,
    auth: &ClientAuth,
) -> Result<ClientHello<R, W>, Error>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    match client_login(&mut leg, &intention, auth).await {
        Ok((hello, verified)) => Ok(ClientHello {
            leg,
            intention,
            hello,
            verified,
        }),
        Err(Refusal(msg)) => {
            let msg = if msg.ends_with(NOT_ALLOWED) {
                msg
            } else {
                login_failure(&leg, &msg)
            };
            Err(refuse(&mut leg, &msg).await)
        }
    }
}

/// End of the allow-list refusal (a policy, not a version problem: never reworded).
const NOT_ALLOWED: &str = " is not allowed to use this proxy";

async fn client_login<R, W>(
    leg: &mut Leg<R, W>,
    intention: &Intention,
    auth: &ClientAuth,
) -> Result<(Hello, Option<auth::java::Profile>), Refusal>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    use Direction::{Clientbound, Serverbound};
    let p = leg.recv_step(Serverbound, "login hello").await?;
    let hello =
        Hello::decode_for(leg.version, &p).map_err(|e| Refusal(format!("bad login hello: {e}")))?;
    let mut verified = None;
    if auth.online_mode {
        verified = Some(if leg.version.since(kex::FIRST_PROTOCOL) {
            // 779: X25519 exchange. `key` and `apply_options` / `options_applied` are
            // plaintext; the session server is asked between them.
            let exchange = kex::ServerExchange::new(
                &kex::KeyPair::generate(),
                intention.protocol_version,
                &hello.name,
                true,
            )
            .map_err(|e| Refusal(e.to_string()))?;
            leg.send_kex(
                Clientbound,
                ids::login::clientbound::KEY,
                &exchange.request(),
            )
            .await?;
            let p = leg.recv_step(Serverbound, "key").await?;
            if leg.internal_id(Serverbound, &p)? != ids::login::serverbound::KEY {
                let name = leg.packet_name(Serverbound, &p);
                return Err(Refusal(format!("expected the login key, got {name}")));
            }
            let reply: kex::ServerboundKey =
                kex_decode(&p).map_err(|e| Refusal(format!("bad login key: {e}")))?;
            let keys = exchange
                .finish(&reply)
                .map_err(|e| Refusal(format!("encryption failed: {e}")))?;
            let profile = check_joined(auth, &hello.name, keys.session_digest()).await?;
            leg.send_kex(
                Clientbound,
                ids::login::clientbound::APPLY_OPTIONS,
                &kex::ApplyOptions {
                    options: kex::FLAG_ENCRYPTION,
                },
            )
            .await?;
            let p = leg.recv_step(Serverbound, "options_applied").await?;
            if leg.internal_id(Serverbound, &p)? != ids::login::serverbound::OPTIONS_APPLIED {
                let name = leg.packet_name(Serverbound, &p);
                return Err(Refusal(format!("expected options_applied, got {name}")));
            }
            leg.encrypt_with(&keys, Role::Server);
            profile
        } else {
            let Some(key) = auth.key.clone() else {
                return Err(Refusal("proxy has no RSA key for online mode".into()));
            };
            let token = crypto::new_verify_token();
            let req = EncryptionRequest {
                server_id: String::new(),
                public_key: key.public_der().to_vec(),
                verify_token: token.to_vec(),
                should_authenticate: true,
            };
            leg.send_packet(&req).await?;
            let p = leg.recv_step(Serverbound, "encryption response").await?;
            let resp = Key::decode_for(leg.version, &p)
                .map_err(|e| Refusal(format!("bad encryption response: {e}")))?;
            let secret = key
                .open_response(&resp.shared_secret, &resp.verify_token, &token)
                .map_err(|e| Refusal(format!("encryption failed: {e}")))?;
            leg.inbound.enable_encryption(&secret);
            leg.outbound.enable_encryption(&secret);
            log::debug!("login: {} leg encrypted from here on", leg.peer);
            let hash = crypto::server_hash("", &secret, key.public_der());
            check_joined(auth, &hello.name, &hash).await?
        });
    }
    let id = verified
        .as_ref()
        .map(|p| dashless(&p.id))
        .unwrap_or_else(|| hello.uuid.simple().to_string());
    if !auth.allow_identities.is_empty() && !auth.allow_identities.iter().any(|a| dashless(a) == id)
    {
        log::warn!("refusing {} ({id}): not in allow_identities", hello.name);
        return Err(Refusal(format!("{}{NOT_ALLOWED}", hello.name)));
    }
    Ok((hello, verified))
}

async fn check_joined(
    auth: &ClientAuth,
    name: &str,
    server_id: &str,
) -> Result<auth::java::Profile, Refusal> {
    log::debug!("login: asking the session server whether {name} joined");
    match (auth.has_joined)(name.to_owned(), server_id.to_owned()).await {
        Ok(profile) => {
            log::debug!("login: session server confirmed {name}");
            Ok(profile)
        }
        Err(e) => {
            log::warn!("session server rejected {name}: {e}");
            Err(Refusal(format!(
                "Failed to verify username with the session server: {e}"
            )))
        }
    }
}

/// Who the proxy logs in upstream as.
#[derive(Clone)]
pub enum Identity {
    /// The proxy's Microsoft account: its profile in `Hello`, session server `join`.
    Account(Arc<auth::java::Account>),
    /// Offline-mode servers: the connecting client's own name and UUID, no session join.
    Offline,
}

/// Where the upstream `Intention` says we are connecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamTarget {
    pub host: String,
    pub port: u16,
}

/// Upstream leg after login, both legs in the configuration state.
pub struct UpstreamReady<R, W> {
    pub leg: Leg<R, W>,
    /// Profile from the server's `LoginFinished` (what the client was told).
    pub profile: GameProfile,
    pub session_id: Uuid,
}

fn parse_profile_uuid(id: &str) -> Result<Uuid, Error> {
    Uuid::parse_str(id).map_err(|e| Error::Protocol(format!("account profile id {id:?}: {e}")))
}

/// How the upstream login failed.
enum DialError {
    /// The client is still in the login state: tell it with a login disconnect.
    Tell(String),
    /// The client already has its answer (the server's own disconnect).
    Quiet(Error),
    /// The client was sent `login_finished` and has left the login state, as far as the
    /// version's ids tell. On an unsupported protocol that is not certain, so the client is
    /// told anyway.
    Left(Error),
}

/// A failure of the upstream leg itself, worded for the player.
fn upstream_failed(e: impl std::fmt::Display) -> DialError {
    DialError::Tell(format!("mcbridge: login to the server failed: {e}"))
}

/// A failure of the client leg during the relayed steps (the client may be gone, but a
/// disconnect is attempted anyway).
fn client_failed(e: Error) -> DialError {
    DialError::Tell(format!("mcbridge: login failed: {e}"))
}

/// Upstream leg: log in as `identity` while relaying the login steps the client must see.
///
/// On success the server's `LoginFinished` has been forwarded to the client (raw; in 779 with
/// its options byte cleared), the client's `LoginAcknowledged` forwarded raw upstream, and both
/// legs are in the configuration state. When the server refuses, its `LoginDisconnect` is
/// forwarded raw to the client; any other failure reaches the client as a login disconnect
/// with the reason.
pub async fn dial_upstream<CR, CW, UR, UW>(
    client: &mut ClientHello<CR, CW>,
    up: Leg<UR, UW>,
    target: &UpstreamTarget,
    identity: &Identity,
) -> Result<UpstreamReady<UR, UW>, Error>
where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
    UR: AsyncRead + Unpin,
    UW: AsyncWrite + Unpin,
{
    match upstream_login(client, up, target, identity).await {
        Ok(ready) => Ok(ready),
        Err(DialError::Left(e)) if client.leg.unsupported.is_some() => {
            let msg = login_failure(&client.leg, &e.to_string());
            refuse(&mut client.leg, &msg).await;
            Err(Error::Protocol(msg))
        }
        Err(DialError::Quiet(e) | DialError::Left(e)) => {
            log::debug!("login: failed: {e}");
            Err(e)
        }
        Err(DialError::Tell(msg)) => {
            let msg = login_failure(&client.leg, &msg);
            refuse(&mut client.leg, &msg).await;
            Err(Error::Protocol(msg))
        }
    }
}

async fn upstream_login<CR, CW, UR, UW>(
    client: &mut ClientHello<CR, CW>,
    mut up: Leg<UR, UW>,
    target: &UpstreamTarget,
    identity: &Identity,
) -> Result<UpstreamReady<UR, UW>, DialError>
where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
    UR: AsyncRead + Unpin,
    UW: AsyncWrite + Unpin,
{
    use Direction::{Clientbound, Serverbound};
    let hello = match identity {
        Identity::Account(acct) => Hello {
            name: acct.profile().name.clone(),
            uuid: parse_profile_uuid(&acct.profile().id).map_err(upstream_failed)?,
        },
        Identity::Offline => client.hello.clone(),
    };
    let intention = Intention {
        protocol_version: client.intention.protocol_version,
        address: target.host.clone(),
        port: target.port,
        intent: Intent::Login,
    };
    // Both legs speak the client's version (and share its unsupported mark).
    up.version = client.leg.version;
    up.unsupported = client.leg.unsupported;
    let v = up.version;
    up.send_packet(&intention).await.map_err(upstream_failed)?;
    up.phase = Phase::Login;
    up.send_packet(&hello).await.map_err(upstream_failed)?;

    // 779: the keys of the exchange until `apply_options` switches encryption on, and the
    // threshold `setup_compression` announced until `login_finished` switches compression on.
    let mut keys: Option<SessionKeys> = None;
    let mut announced: Option<Option<usize>> = None;

    loop {
        let p = up
            .recv_step(Clientbound, "login reply")
            .await
            .map_err(upstream_failed)?;
        let id = up.internal_id(Clientbound, &p).map_err(upstream_failed)?;
        use ids::login::clientbound as cb;
        match id {
            cb::LOGIN_DISCONNECT => {
                let reason = LoginDisconnect::decode_for(v, &p)
                    .map(|d| d.reason())
                    .unwrap_or_else(|_| "(unreadable reason)".into());
                let _ = client.leg.send_step(Clientbound, &p).await;
                client.leg.close().await;
                return Err(DialError::Quiet(Error::Protocol(format!(
                    "upstream refused login: {reason}"
                ))));
            }
            // 777: RSA encryption request.
            cb::HELLO => {
                let req = EncryptionRequest::decode_for(v, &p)
                    .map_err(|e| upstream_failed(format!("encryption request: {e}")))?;
                let secret = crypto::new_shared_secret();
                let (enc_secret, enc_token) =
                    crypto::client_response(&req.public_key, &secret, &req.verify_token)
                        .map_err(|e| upstream_failed(format!("encryption: {e}")))?;
                if req.should_authenticate {
                    let hash = crypto::server_hash(&req.server_id, &secret, &req.public_key);
                    session_join(identity, &hash).await?;
                }
                up.send_packet(&Key {
                    shared_secret: enc_secret,
                    verify_token: enc_token,
                })
                .await
                .map_err(upstream_failed)?;
                up.inbound.enable_encryption(&secret);
                up.outbound.enable_encryption(&secret);
                log::debug!("login: {} leg encrypted from here on", up.peer);
            }
            // 777: compression starts with the next frame.
            cb::LOGIN_COMPRESSION => {
                let c = LoginCompression::decode_for(v, &p)
                    .map_err(|e| upstream_failed(format!("compression: {e}")))?;
                up.compress_with(crate::frame::threshold_from_wire(c.threshold));
            }
            // 779: the server's half of the X25519 exchange.
            cb::KEY => {
                let req: kex::ClientboundKey =
                    kex_decode(&p).map_err(|e| upstream_failed(format!("login key: {e}")))?;
                let exchange = kex::respond(
                    &req,
                    intention.protocol_version,
                    &hello.name,
                    &kex::KeyPair::generate(),
                )
                .map_err(upstream_failed)?;
                if exchange.should_authenticate {
                    session_join(identity, exchange.keys.session_digest()).await?;
                }
                up.send_kex(Serverbound, ids::login::serverbound::KEY, &exchange.reply)
                    .await
                    .map_err(upstream_failed)?;
                keys = Some(exchange.keys);
            }
            // 779: transport options, acknowledged in the old framing and applied after.
            cb::APPLY_OPTIONS => {
                let apply: kex::ApplyOptions =
                    kex_decode(&p).map_err(|e| upstream_failed(format!("apply_options: {e}")))?;
                let encryption = match (apply.encryption(), &keys) {
                    (false, _) => None,
                    (true, Some(keys)) => Some(keys),
                    (true, None) => {
                        return Err(upstream_failed(
                            "the server switched encryption on without a key exchange",
                        ));
                    }
                };
                let compression = match (apply.compression(), announced) {
                    (false, _) => None,
                    (true, Some(t)) => Some(t),
                    (true, None) => {
                        return Err(upstream_failed(
                            "the server switched compression on without a threshold",
                        ));
                    }
                };
                up.send_kex(
                    Serverbound,
                    ids::login::serverbound::OPTIONS_APPLIED,
                    &kex::OptionsApplied,
                )
                .await
                .map_err(upstream_failed)?;
                if let Some(keys) = encryption {
                    up.encrypt_with(keys, Role::Client);
                }
                if let Some(t) = compression {
                    up.compress_with(t);
                }
            }
            // 779: only announces the threshold; `login_finished` switches compression on.
            cb::SETUP_COMPRESSION => {
                let c: kex::SetupCompression = kex_decode(&p)
                    .map_err(|e| upstream_failed(format!("setup_compression: {e}")))?;
                announced = Some(crate::frame::threshold_from_wire(c.threshold));
            }
            cb::CUSTOM_QUERY | cb::COOKIE_REQUEST => {
                // Only the client can answer these (login plugins, transfer cookies).
                client
                    .leg
                    .send_step(Clientbound, &p)
                    .await
                    .map_err(client_failed)?;
                let answer = client
                    .leg
                    .recv_step(Serverbound, "login query answer")
                    .await
                    .map_err(client_failed)?;
                up.send_step(Serverbound, &answer)
                    .await
                    .map_err(upstream_failed)?;
            }
            cb::LOGIN_FINISHED => {
                let (finished, to_client, compression) = if v.since(kex::FIRST_PROTOCOL) {
                    let (finished, options) = decode_login_finished_779(v, &p)
                        .map_err(|e| upstream_failed(format!("login finished: {e}")))?;
                    if options & kex::FLAG_ENCRYPTION != 0 && !up.inbound.is_encrypted() {
                        return Err(upstream_failed(
                            "the server switches encryption on in login_finished, which \
                             mcbridge does not support",
                        ));
                    }
                    let compression = match (options & kex::FLAG_COMPRESSION != 0, announced) {
                        (false, _) => None,
                        (true, Some(t)) => Some(t),
                        (true, None) => {
                            return Err(upstream_failed(
                                "the server switched compression on without a threshold",
                            ));
                        }
                    };
                    // The client leg is not compressed, and its encryption (if any) was
                    // switched on by our own `apply_options`: nothing left for the client to
                    // apply.
                    let to_client = Cow::Owned(kex::with_login_finished_options(&p, 0));
                    (finished, to_client, compression)
                } else {
                    let finished = LoginFinished::decode_for(v, &p)
                        .map_err(|e| upstream_failed(format!("login finished: {e}")))?;
                    (finished, Cow::Borrowed(&p[..]), None)
                };
                client
                    .leg
                    .send_step(Clientbound, &to_client)
                    .await
                    .map_err(client_failed)?;
                // From here the client is leaving the login state: a login disconnect would
                // not be understood any more.
                let quiet = DialError::Left;
                let ack = client
                    .leg
                    .recv_step(Serverbound, "login acknowledged")
                    .await
                    .map_err(quiet)?;
                let ack_id = client.leg.internal_id(Serverbound, &ack).map_err(quiet)?;
                if ack_id != ids::login::serverbound::LOGIN_ACKNOWLEDGED {
                    let (wire, _) = split_id(&ack).unwrap_or((-1, &[]));
                    return Err(DialError::Left(Error::Protocol(format!(
                        "client sent login packet {wire:#x} instead of login_acknowledged"
                    ))));
                }
                // 779: the acknowledgement is the last uncompressed frame in its direction,
                // as `login_finished` was in the other.
                up.send_step(Serverbound, &ack).await.map_err(quiet)?;
                if let Some(t) = compression {
                    up.compress_with(t);
                }
                up.phase = Phase::Configuration;
                client.leg.phase = Phase::Configuration;
                log::debug!("login: complete, both legs in configuration");
                return Ok(UpstreamReady {
                    leg: up,
                    profile: finished.profile,
                    session_id: finished.session_id,
                });
            }
            _ => {
                let (wire, _) = split_id(&p).unwrap_or((-1, &[]));
                let name = up.packet_name(Clientbound, &p);
                return Err(DialError::Tell(format!(
                    "mcbridge cannot complete the {} login: unexpected login packet \
                     {wire:#x} ({name}) from the server",
                    v.name()
                )));
            }
        }
    }
}

/// Session server `join` for the upstream login, when the server asks for authentication.
async fn session_join(identity: &Identity, server_id: &str) -> Result<(), DialError> {
    match identity {
        Identity::Account(acct) => {
            log::debug!(
                "login: joining the session server as {}",
                acct.profile().name
            );
            acct.session_join(server_id).await.map_err(|e| {
                DialError::Tell(format!("Proxy could not join the session server: {e}"))
            })
        }
        Identity::Offline => {
            log::warn!("upstream asks for authentication but the proxy is configured offline");
            Ok(())
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::packets::login::{CustomQuery, CustomQueryAnswer, LoginCompression};
    use crate::packets::{GameProfile, Property};
    use crate::testbot::Bot;
    use std::sync::Mutex;
    use tokio::io::{DuplexStream, ReadHalf, WriteHalf};

    pub type DuplexLeg = Leg<ReadHalf<DuplexStream>, WriteHalf<DuplexStream>>;

    /// Two connected in-memory legs.
    pub fn pair(a: &str, b: &str) -> (DuplexLeg, DuplexLeg) {
        let (x, y) = tokio::io::duplex(1 << 20);
        let (xr, xw) = tokio::io::split(x);
        let (yr, yw) = tokio::io::split(y);
        (Leg::new(xr, xw, a), Leg::new(yr, yw, b))
    }

    #[derive(Default, Clone)]
    pub struct FakeOpts {
        pub encrypt: bool,
        pub compression: Option<i32>,
        pub custom_query: bool,
        pub refuse: Option<&'static str>,
    }

    pub struct FakeLogin<R, W> {
        pub leg: Leg<R, W>,
        pub intention: Intention,
        pub hello: Hello,
        pub finished_raw: Vec<u8>,
    }

    pub fn profile(name: &str) -> GameProfile {
        GameProfile {
            uuid: Uuid::from_u128(0xabcdef),
            name: name.into(),
            properties: vec![Property {
                name: "textures".into(),
                value: "e30=".into(),
                signature: Some("sig".into()),
            }],
        }
    }

    /// A server's side of login, as vanilla does it for the protocol in the client's handshake:
    /// the RSA handshake before 779, the X25519 exchange and the deferred compression switch
    /// from 779 on (`opts.encrypt` is the online-mode half, without a session server).
    pub async fn fake_upstream<R, W>(mut leg: Leg<R, W>, opts: FakeOpts) -> Option<FakeLogin<R, W>>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        use Direction::Clientbound;
        let intention = Intention::decode_exact(&leg.recv("intention").await.unwrap()).unwrap();
        leg.phase = Phase::Login;
        // A protocol newer than every bundled one: a future server whose login is the newest's.
        leg.version = version::by_protocol(intention.protocol_version).unwrap_or(version::latest());
        let v = leg.version;
        let modern = intention.protocol_version >= kex::FIRST_PROTOCOL;
        let hello = Hello::decode_exact(&leg.recv("hello").await.unwrap()).unwrap();
        if let Some(reason) = opts.refuse {
            leg.send(&LoginDisconnect::plain(reason).encode())
                .await
                .unwrap();
            return None;
        }
        if opts.encrypt && modern {
            let exchange = kex::ServerExchange::new(
                &kex::KeyPair::generate(),
                intention.protocol_version,
                &hello.name,
                true,
            )
            .unwrap();
            leg.send_kex(
                Clientbound,
                ids::login::clientbound::KEY,
                &exchange.request(),
            )
            .await
            .unwrap();
            let reply: kex::ServerboundKey = kex_decode(&leg.recv("key").await.unwrap()).unwrap();
            let keys = exchange.finish(&reply).expect("client signature");
            leg.send_kex(
                Clientbound,
                ids::login::clientbound::APPLY_OPTIONS,
                &kex::ApplyOptions {
                    options: kex::FLAG_ENCRYPTION,
                },
            )
            .await
            .unwrap();
            // Still plaintext.
            let applied = leg.recv("options_applied").await.unwrap();
            assert_eq!(
                applied,
                vec![ids::login::serverbound::OPTIONS_APPLIED as u8]
            );
            leg.encrypt_with(&keys, Role::Server);
        } else if opts.encrypt {
            let key = ServerKey::generate().unwrap();
            let token = crypto::new_verify_token();
            leg.send(
                &EncryptionRequest {
                    server_id: String::new(),
                    public_key: key.public_der().to_vec(),
                    verify_token: token.to_vec(),
                    should_authenticate: true,
                }
                .encode(),
            )
            .await
            .unwrap();
            let k = Key::decode_exact(&leg.recv("key").await.unwrap()).unwrap();
            let secret = key
                .open_response(&k.shared_secret, &k.verify_token, &token)
                .unwrap();
            leg.inbound.enable_encryption(&secret);
            leg.outbound.enable_encryption(&secret);
        }
        let threshold = opts.compression.map(crate::frame::threshold_from_wire);
        if let Some(t) = opts.compression {
            if modern {
                // Only announced; the switch comes after `login_acknowledged`.
                leg.send_kex(
                    Clientbound,
                    ids::login::clientbound::SETUP_COMPRESSION,
                    &kex::SetupCompression { threshold: t },
                )
                .await
                .unwrap();
            } else {
                leg.send(&LoginCompression { threshold: t }.encode())
                    .await
                    .unwrap();
                leg.compress_with(threshold.unwrap());
            }
        }
        if opts.custom_query {
            leg.send_packet(&CustomQuery {
                message_id: 7,
                channel: "velocity:player_info".into(),
                data: vec![1],
            })
            .await
            .unwrap();
            let a = CustomQueryAnswer::decode_for(v, &leg.recv("answer").await.unwrap()).unwrap();
            assert_eq!(
                a,
                CustomQueryAnswer {
                    message_id: 7,
                    data: None
                }
            );
        }
        let mut finished = LoginFinished {
            profile: profile(&hello.name),
            session_id: Uuid::from_u128(0x5e55),
        }
        .encode_for(v)
        .unwrap();
        if modern {
            finished.push(if threshold.is_some() {
                kex::FLAG_COMPRESSION
            } else {
                0
            });
        }
        leg.send(&finished).await.unwrap();
        // 779: the acknowledgement arrives in the old (uncompressed) framing.
        let ack = leg.recv("ack").await.unwrap();
        assert_eq!(
            leg.internal_id(Direction::Serverbound, &ack).unwrap(),
            ids::login::serverbound::LOGIN_ACKNOWLEDGED
        );
        if let (true, Some(t)) = (modern, threshold) {
            leg.compress_with(t);
        }
        leg.phase = Phase::Configuration;
        Some(FakeLogin {
            leg,
            intention,
            hello,
            finished_raw: finished,
        })
    }

    pub fn target() -> UpstreamTarget {
        UpstreamTarget {
            host: "mc.example.net".into(),
            port: 25570,
        }
    }

    #[tokio::test]
    async fn lockstep_login_offline_with_encryption_compression_and_query() {
        let (bot_leg, client_leg) = pair("proxy", "client");
        let (up_leg, server_leg) = pair("server", "proxy");
        let server = tokio::spawn(fake_upstream(
            server_leg,
            FakeOpts {
                encrypt: true,
                compression: Some(256),
                custom_query: true,
                refuse: None,
            },
        ));
        let bot = tokio::spawn(async move {
            let mut bot = Bot::new(bot_leg);
            bot.login("Steve", "localhost", 25565, 777).await.unwrap();
            bot
        });
        let mut cleg = client_leg;
        let intention = read_intention(&mut cleg).await.unwrap();
        assert_eq!(cleg.phase, Phase::Login);
        let mut client = accept_client(cleg, intention, &ClientAuth::offline())
            .await
            .unwrap();
        assert!(client.verified.is_none());
        let ready = dial_upstream(&mut client, up_leg, &target(), &Identity::Offline)
            .await
            .unwrap();
        let fake = server.await.unwrap().unwrap();
        let bot = bot.await.unwrap();

        // Upstream handshake: client's protocol, upstream host/port, login; client's identity.
        assert_eq!(
            fake.intention,
            Intention {
                protocol_version: 777,
                address: "mc.example.net".into(),
                port: 25570,
                intent: Intent::Login,
            }
        );
        assert_eq!(fake.hello.name, "Steve");
        assert_eq!(fake.hello.uuid, Uuid::from_u128(0x1234));
        // LoginFinished reached the client byte for byte.
        assert_eq!(bot.login_finished_raw.as_ref(), Some(&fake.finished_raw));
        assert_eq!(ready.profile, profile("Steve"));
        assert_eq!(ready.session_id, Uuid::from_u128(0x5e55));
        // Client leg: no encryption, no compression. Upstream leg: both.
        assert!(!client.leg.inbound.is_encrypted());
        assert_eq!(client.leg.outbound.threshold(), None);
        assert!(!bot.leg.inbound.is_encrypted());
        assert!(ready.leg.inbound.is_encrypted());
        assert_eq!(ready.leg.outbound.threshold(), Some(256));
        assert_eq!(client.leg.phase, Phase::Configuration);
        assert_eq!(ready.leg.phase, Phase::Configuration);

        // The upstream leg's framing state matches the server's.
        let mut server_leg = fake.leg;
        let big = vec![0x07u8; 1000];
        server_leg.send(&big).await.unwrap();
        let mut up = ready.leg;
        assert_eq!(up.recv("big").await.unwrap(), big);
    }

    type Calls = Arc<Mutex<Vec<(String, String)>>>;

    fn stub_has_joined(result: Result<auth::java::Profile, String>) -> (HasJoinedFn, Calls) {
        let calls: Calls = Arc::default();
        let c = calls.clone();
        let f: HasJoinedFn = Arc::new(move |name, hash| {
            c.lock().unwrap().push((name, hash));
            let r = result.clone();
            Box::pin(async move { r })
        });
        (f, calls)
    }

    fn online(allow: &[&str], result: Result<auth::java::Profile, String>) -> (ClientAuth, Calls) {
        let (has_joined, calls) = stub_has_joined(result);
        (
            ClientAuth {
                online_mode: true,
                allow_identities: allow.iter().map(|s| s.to_string()).collect(),
                key: Some(Arc::new(ServerKey::generate().unwrap())),
                has_joined,
            },
            calls,
        )
    }

    fn steve() -> auth::java::Profile {
        auth::java::Profile {
            id: "000000000000000000000000000abcde".into(),
            name: "Steve".into(),
        }
    }

    #[tokio::test]
    async fn online_mode_encrypts_client_leg_and_verifies() {
        let (auth, calls) = online(&["00000000-0000-0000-0000-0000000ABCDE"], Ok(steve()));
        let (bot_leg, client_leg) = pair("proxy", "client");
        let (up_leg, server_leg) = pair("server", "proxy");
        let server = tokio::spawn(fake_upstream(
            server_leg,
            FakeOpts {
                compression: Some(64),
                ..FakeOpts::default()
            },
        ));
        let bot = tokio::spawn(async move {
            let mut bot = Bot::new(bot_leg);
            bot.login("Steve", "localhost", 25565, 777).await.unwrap();
            bot
        });
        let mut cleg = client_leg;
        let intention = read_intention(&mut cleg).await.unwrap();
        let mut client = accept_client(cleg, intention, &auth).await.unwrap();
        assert_eq!(client.verified, Some(steve()));
        assert!(client.leg.inbound.is_encrypted());
        let ready = dial_upstream(&mut client, up_leg, &target(), &Identity::Offline)
            .await
            .unwrap();
        let fake = server.await.unwrap().unwrap();
        let mut bot = bot.await.unwrap();
        // The relayed LoginFinished went through the encrypted client leg intact.
        assert_eq!(bot.login_finished_raw.as_ref(), Some(&fake.finished_raw));
        assert!(bot.leg.inbound.is_encrypted());
        assert_eq!(
            bot.leg.inbound.threshold(),
            None,
            "never compress the client leg"
        );
        let calls = calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "Steve");
        assert!(!calls[0].1.is_empty());
        // Encrypted traffic flows both ways after login.
        let mut cleg = client.leg;
        cleg.send(&[0x03]).await.unwrap();
        let (_, p) = bot.next().await.unwrap();
        assert_eq!(p, vec![0x03]);
        drop(ready);
    }

    async fn refused(auth: ClientAuth) -> (String, Error) {
        let (bot_leg, client_leg) = pair("proxy", "client");
        let bot = tokio::spawn(async move {
            let mut bot = Bot::new(bot_leg);
            bot.login("Steve", "localhost", 25565, 777).await
        });
        let mut cleg = client_leg;
        let intention = read_intention(&mut cleg).await.unwrap();
        let err = accept_client(cleg, intention, &auth).await.err().unwrap();
        let bot_err = bot.await.unwrap().err().unwrap();
        (bot_err.to_string(), err)
    }

    #[tokio::test]
    async fn allow_list_and_session_failures_disconnect_the_client() {
        // Offline client not on the allow list.
        let mut auth = ClientAuth::offline();
        auth.allow_identities = vec!["ffffffffffffffffffffffffffffffff".into()];
        let (msg, err) = refused(auth).await;
        assert!(msg.contains("Steve is not allowed"), "{msg}");
        assert!(err.to_string().contains("not allowed"));

        // Verified profile not on the allow list.
        let (auth, _) = online(&["ffffffffffffffffffffffffffffffff"], Ok(steve()));
        let (msg, _) = refused(auth).await;
        assert!(msg.contains("not allowed"), "{msg}");

        // Session server says no.
        let (auth, _) = online(&[], Err("Steve has not joined".into()));
        let (msg, _) = refused(auth).await;
        assert!(msg.contains("Failed to verify username"), "{msg}");
    }

    #[tokio::test]
    async fn upstream_refusal_is_forwarded() {
        let (bot_leg, client_leg) = pair("proxy", "client");
        let (up_leg, server_leg) = pair("server", "proxy");
        let server = tokio::spawn(fake_upstream(
            server_leg,
            FakeOpts {
                refuse: Some("Server is full"),
                ..FakeOpts::default()
            },
        ));
        let bot = tokio::spawn(async move {
            let mut bot = Bot::new(bot_leg);
            bot.login("Steve", "localhost", 25565, 777).await
        });
        let mut cleg = client_leg;
        let intention = read_intention(&mut cleg).await.unwrap();
        let mut client = accept_client(cleg, intention, &ClientAuth::offline())
            .await
            .unwrap();
        let err = dial_upstream(&mut client, up_leg, &target(), &Identity::Offline)
            .await
            .err()
            .unwrap();
        assert!(err.to_string().contains("Server is full"), "{err}");
        assert!(server.await.unwrap().is_none());
        let msg = bot.await.unwrap().err().unwrap().to_string();
        assert!(msg.contains("Server is full"), "{msg}");
    }

    /// 779, offline client leg (no exchange, like a vanilla offline server) against an
    /// online-style upstream: X25519 exchange, encryption after `options_applied`, compression
    /// after `login_acknowledged`, a login plugin query relayed in between.
    #[tokio::test]
    async fn lockstep_login_779_offline_client_encrypted_compressed_upstream() {
        let (bot_leg, client_leg) = pair("proxy", "client");
        let (up_leg, server_leg) = pair("server", "proxy");
        let server = tokio::spawn(fake_upstream(
            server_leg,
            FakeOpts {
                encrypt: true,
                compression: Some(256),
                custom_query: true,
                refuse: None,
            },
        ));
        let bot = tokio::spawn(async move {
            let mut bot = Bot::new(bot_leg);
            bot.login("Steve", "localhost", 25565, 779).await.unwrap();
            bot
        });
        let mut cleg = client_leg;
        let intention = read_intention(&mut cleg).await.unwrap();
        let v = select_version(&mut cleg, &intention).await.unwrap();
        assert_eq!(v.protocol(), 779);
        let mut client = accept_client(cleg, intention, &ClientAuth::offline())
            .await
            .unwrap();
        assert!(client.verified.is_none());
        let ready = dial_upstream(&mut client, up_leg, &target(), &Identity::Offline)
            .await
            .unwrap();
        let fake = server.await.unwrap().unwrap();
        let mut bot = bot.await.unwrap();

        assert_eq!(fake.intention.protocol_version, 779);
        assert_eq!(fake.hello.name, "Steve");
        // The server asked for compression; the client is told not to compress, and that
        // byte is the only difference.
        assert_eq!(fake.finished_raw.last(), Some(&kex::FLAG_COMPRESSION));
        assert_eq!(bot.login_finished_options, Some(0));
        let relayed = bot.login_finished_raw.clone().unwrap();
        assert_eq!(relayed.len(), fake.finished_raw.len());
        assert_eq!(
            relayed[..relayed.len() - 1],
            fake.finished_raw[..relayed.len() - 1]
        );
        assert_eq!(ready.profile, profile("Steve"));
        assert_eq!(ready.session_id, Uuid::from_u128(0x5e55));
        // Client leg: no encryption, no compression. Upstream leg: both.
        assert!(!client.leg.inbound.is_encrypted());
        assert_eq!(client.leg.outbound.threshold(), None);
        assert!(!bot.leg.inbound.is_encrypted());
        assert_eq!(bot.leg.inbound.threshold(), None);
        assert!(ready.leg.inbound.is_encrypted());
        assert_eq!(ready.leg.inbound.threshold(), Some(256));
        assert_eq!(ready.leg.outbound.threshold(), Some(256));
        assert_eq!(client.leg.phase, Phase::Configuration);
        assert_eq!(ready.leg.phase, Phase::Configuration);

        // The upstream leg's framing state matches the server's in both directions, below
        // and above the threshold; the bot's first configuration packet came through.
        let mut server_leg = fake.leg;
        let mut up = ready.leg;
        let big = vec![0x07u8; 1000];
        server_leg.send(&big).await.unwrap();
        assert_eq!(up.recv("big").await.unwrap(), big);
        server_leg.send(&[0x04, 0x01]).await.unwrap();
        assert_eq!(up.recv("small").await.unwrap(), vec![0x04, 0x01]);
        up.send(&big).await.unwrap();
        assert_eq!(server_leg.recv("big").await.unwrap(), big);
        up.send(&[0x02]).await.unwrap();
        assert_eq!(server_leg.recv("small").await.unwrap(), vec![0x02]);
        let mut cleg = client.leg;
        cleg.send(&[0x03]).await.unwrap();
        assert_eq!(bot.next().await.unwrap().1, vec![0x03]);
    }

    /// 779, online client leg: the proxy plays the server's side of the exchange, asks the
    /// session server with the session digest, and encrypts the client leg after
    /// `options_applied`. Upstream is an offline server that compresses.
    #[tokio::test]
    async fn lockstep_login_779_online_client_leg_verifies_and_encrypts() {
        let (auth, calls) = online(&["00000000-0000-0000-0000-0000000ABCDE"], Ok(steve()));
        let (bot_leg, client_leg) = pair("proxy", "client");
        let (up_leg, server_leg) = pair("server", "proxy");
        let server = tokio::spawn(fake_upstream(
            server_leg,
            FakeOpts {
                compression: Some(64),
                ..FakeOpts::default()
            },
        ));
        let bot = tokio::spawn(async move {
            let mut bot = Bot::new(bot_leg);
            bot.login("Steve", "localhost", 25565, 779).await.unwrap();
            bot
        });
        let mut cleg = client_leg;
        let intention = read_intention(&mut cleg).await.unwrap();
        select_version(&mut cleg, &intention).await.unwrap();
        let mut client = accept_client(cleg, intention, &auth).await.unwrap();
        assert_eq!(client.verified, Some(steve()));
        assert!(client.leg.inbound.is_encrypted());
        let ready = dial_upstream(&mut client, up_leg, &target(), &Identity::Offline)
            .await
            .unwrap();
        let fake = server.await.unwrap().unwrap();
        let mut bot = bot.await.unwrap();
        assert!(bot.leg.inbound.is_encrypted());
        assert_eq!(bot.leg.inbound.threshold(), None, "client leg uncompressed");
        assert_eq!(bot.login_finished_options, Some(0));
        assert!(!ready.leg.inbound.is_encrypted(), "offline upstream");
        assert_eq!(ready.leg.inbound.threshold(), Some(64));
        // hasJoined was asked once, with the name from hello and the 40-character digest.
        let calls = calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "Steve");
        assert_eq!(calls[0].1.len(), 40, "{}", calls[0].1);
        assert!(
            calls[0]
                .1
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'V').contains(&b))
        );
        // Encrypted traffic flows both ways on the client leg after login; the bot's
        // `client_information` is its first configuration packet.
        let mut cleg = client.leg;
        cleg.send(&[0x03]).await.unwrap();
        let (_, p) = bot.next().await.unwrap();
        assert_eq!(p, vec![0x03]);
        let info = cleg.recv("client information").await.unwrap();
        assert_eq!(
            cleg.internal_id(Direction::Serverbound, &info).unwrap(),
            ids::configuration::serverbound::CLIENT_INFORMATION
        );
        let mut server_leg = fake.leg;
        let mut up = ready.leg;
        let big = vec![0x07u8; 1000];
        up.send(&big).await.unwrap();
        assert_eq!(server_leg.recv("big").await.unwrap(), big);
    }

    async fn refused_779(auth: ClientAuth) -> String {
        refused_as(auth, 779).await
    }

    async fn refused_as(auth: ClientAuth, protocol: i32) -> String {
        let (bot_leg, client_leg) = pair("proxy", "client");
        let bot = tokio::spawn(async move {
            let mut bot = Bot::new(bot_leg);
            bot.login("Steve", "localhost", 25565, protocol).await
        });
        let mut cleg = client_leg;
        let intention = read_intention(&mut cleg).await.unwrap();
        select_version(&mut cleg, &intention).await.unwrap();
        assert!(accept_client(cleg, intention, &auth).await.is_err());
        bot.await.unwrap().err().unwrap().to_string()
    }

    #[tokio::test]
    async fn refusals_779_reach_the_client_before_and_after_encryption() {
        // Session server says no: refused in plaintext, before `apply_options`.
        let (auth, _) = online(&[], Err("Steve has not joined".into()));
        let msg = refused_779(auth).await;
        assert!(msg.contains("Failed to verify username"), "{msg}");
        // Verified but not on the allow list: refused through the encrypted leg.
        let (auth, _) = online(&["ffffffffffffffffffffffffffffffff"], Ok(steve()));
        let msg = refused_779(auth).await;
        assert!(msg.contains("Steve is not allowed"), "{msg}");
    }

    /// A protocol newer than every bundled one: both legs carry the mark through the newest
    /// version's login (in-memory legs, stub upstream of protocol 9999), and the upstream sees
    /// the client's own protocol.
    #[tokio::test]
    async fn newer_protocol_logs_in_with_the_newest_flow_and_marks_both_legs() {
        let (bot_leg, client_leg) = pair("proxy", "client");
        let (up_leg, server_leg) = pair("server", "proxy");
        let server = tokio::spawn(fake_upstream(
            server_leg,
            FakeOpts {
                encrypt: true,
                compression: Some(64),
                ..FakeOpts::default()
            },
        ));
        let bot = tokio::spawn(async move {
            let mut bot = Bot::new(bot_leg);
            bot.login("Steve", "localhost", 25565, 9999).await.unwrap();
            bot
        });
        let mut cleg = client_leg;
        let intention = read_intention(&mut cleg).await.unwrap();
        let v = select_version(&mut cleg, &intention).await.unwrap();
        assert_eq!(v, version::latest());
        assert_eq!(cleg.unsupported, Some(9999));
        let mut client = accept_client(cleg, intention, &ClientAuth::offline())
            .await
            .unwrap();
        let ready = dial_upstream(&mut client, up_leg, &target(), &Identity::Offline)
            .await
            .unwrap();
        let fake = server.await.unwrap().unwrap();
        bot.await.unwrap();
        assert_eq!(fake.intention.protocol_version, 9999);
        assert_eq!(ready.leg.unsupported, Some(9999));
        assert_eq!(ready.leg.version, version::latest());
        assert!(ready.leg.inbound.is_encrypted());
        assert_eq!(ready.leg.inbound.threshold(), Some(64));
        assert_eq!(client.leg.phase, Phase::Configuration);
    }

    /// On a protocol newer than every bundled one, client-leg login failures are worded as
    /// the unsupported-version refusal; the allow list's refusal is not.
    #[tokio::test]
    async fn newer_protocol_client_refusals() {
        let (auth, _) = online(&[], Err("Steve has not joined".into()));
        let msg = refused_as(auth, 9999).await;
        let want = format!(
            "protocol error: login disconnect: {} (mcbridge tried the {} login: Failed to verify",
            version::unsupported_message(9999),
            version::latest().name()
        );
        assert!(msg.starts_with(&want), "{msg}");
        let (auth, _) = online(&["ffffffffffffffffffffffffffffffff"], Ok(steve()));
        let msg = refused_as(auth, 9999).await;
        assert_eq!(
            msg,
            "protocol error: login disconnect: Steve is not allowed to use this proxy"
        );
    }

    /// A client whose signature does not match the exchange (here: it derived the keys for
    /// another name) is refused with a readable reason.
    #[tokio::test]
    async fn bad_779_signature_is_refused() {
        let (auth, calls) = online(&[], Ok(steve()));
        let (mut peer, mut cleg) = pair("proxy", "client");
        let v = version::by_protocol(779).unwrap();
        peer.version = v;
        let client = tokio::spawn(async move {
            peer.send_packet(&Intention {
                protocol_version: 779,
                address: "localhost".into(),
                port: 25565,
                intent: Intent::Login,
            })
            .await
            .unwrap();
            peer.phase = Phase::Login;
            peer.send_packet(&Hello {
                name: "Steve".into(),
                uuid: Uuid::from_u128(1),
            })
            .await
            .unwrap();
            let req: kex::ClientboundKey = kex_decode(&peer.recv("key").await.unwrap()).unwrap();
            assert!(req.should_authenticate);
            assert_eq!(req.server_id, kex::SERVER_NAME);
            let exchange = kex::respond(&req, 779, "Alex", &kex::KeyPair::generate()).unwrap();
            peer.send_kex(
                Direction::Serverbound,
                ids::login::serverbound::KEY,
                &exchange.reply,
            )
            .await
            .unwrap();
            let p = peer.recv("disconnect").await.unwrap();
            LoginDisconnect::decode_for(v, &p).unwrap().reason()
        });
        let intention = read_intention(&mut cleg).await.unwrap();
        select_version(&mut cleg, &intention).await.unwrap();
        let err = accept_client(cleg, intention, &auth).await.err().unwrap();
        assert!(err.to_string().contains("signature mismatch"), "{err}");
        let reason = client.await.unwrap();
        assert!(reason.contains("signature mismatch"), "{reason}");
        assert!(calls.lock().unwrap().is_empty(), "no session check");
    }

    /// The upstream leg failing mid-login (here: the server drops the connection after the
    /// client's key, as vanilla does on a signature mismatch or a failed session check without
    /// a message) reaches the game client as a login disconnect naming the step.
    #[tokio::test]
    async fn upstream_login_failures_reach_the_client() {
        for protocol in [777, 779] {
            let (bot_leg, client_leg) = pair("proxy", "client");
            let (up_leg, mut server_leg) = pair("server mc.example.net:25570", "proxy");
            let server = tokio::spawn(async move {
                server_leg.recv("intention").await.unwrap();
                server_leg.recv("hello").await.unwrap();
                // Dropped here: the connection closes without a word.
            });
            let bot = tokio::spawn(async move {
                let mut bot = Bot::new(bot_leg);
                bot.login("Steve", "localhost", 25565, protocol).await
            });
            let mut cleg = client_leg;
            let intention = read_intention(&mut cleg).await.unwrap();
            select_version(&mut cleg, &intention).await.unwrap();
            let mut client = accept_client(cleg, intention, &ClientAuth::offline())
                .await
                .unwrap();
            let err = dial_upstream(&mut client, up_leg, &target(), &Identity::Offline)
                .await
                .err()
                .unwrap();
            server.await.unwrap();
            let msg = bot.await.unwrap().err().unwrap().to_string();
            for m in [&msg, &err.to_string()] {
                assert!(m.contains("login to the server failed"), "{m}");
                assert!(m.contains("closed the connection"), "{m}");
                assert!(m.contains("mc.example.net"), "{m}");
            }
        }
    }

    #[test]
    fn dashless_ids() {
        assert_eq!(
            dashless("4566E69F-c907-48ee-8d71-d7ba5aa00d20"),
            "4566e69fc90748ee8d71d7ba5aa00d20"
        );
    }
}
