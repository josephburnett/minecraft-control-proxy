//! Per-leg connection state and the two login legs.
//!
//! The proxy terminates encryption and compression on both legs, so it completes the part of
//! the login handshake that is bound to itself with each side, in lockstep:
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
//! The client leg never gets `LoginCompression`: an uncompressed stream is valid and is the
//! lowest-latency option. Every step waits at most [`STEP_TIMEOUT`].

use crate::crypto::{self, ServerKey};
use crate::frame::{Inbound, Outbound};
use crate::packets::handshake::{Intent, Intention};
use crate::packets::ids;
use crate::packets::login::{
    EncryptionRequest, Hello, Key, LoginCompression, LoginDisconnect, LoginFinished,
};
use crate::packets::{Direction, GameProfile, Packet, Space, split_id};
use crate::version::{self, Version};
use mccore::{BoxFuture, Error};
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
        }
    }

    /// Encode a typed packet with this leg's wire ids and send it.
    pub async fn send_packet<P: Packet>(&mut self, packet: &P) -> Result<(), Error> {
        let bytes = packet
            .encode_for(self.version)
            .map_err(|e| Error::Protocol(format!("to {}: {e}", self.peer)))?;
        self.send(&bytes).await
    }

    /// Internal id ([`ids`]) of a packet received in the current phase, travelling `dir`
    /// (`-1` when this version has no such packet).
    pub fn internal_id(&self, dir: Direction, packet: &[u8]) -> Result<i32, Error> {
        let (wire, _) =
            split_id(packet).map_err(|e| Error::Protocol(format!("from {}: {e}", self.peer)))?;
        Ok(self.version.internal_id(Space::new(self.phase, dir), wire))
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

    /// Best-effort close: half-close our side so queued bytes are delivered before FIN.
    pub async fn close(&mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(1), self.writer.shutdown()).await;
    }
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
    Ok(intention)
}

/// Select the leg's version from the client's handshake. A protocol the proxy does not bundle
/// gets a login disconnect naming the supported versions (after the client's `Hello`, which it
/// sends right behind the handshake).
pub async fn select_version<R, W>(
    leg: &mut Leg<R, W>,
    intention: &Intention,
) -> Result<&'static Version, Error>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    if let Some(v) = version::by_protocol(intention.protocol_version) {
        leg.version = v;
        return Ok(v);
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
    /// The proxy's RSA key (required when `online_mode`).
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
    // `login_disconnect` is id 0 with the same layout in every version.
    let _ = leg.send_packet(&LoginDisconnect::plain(message)).await;
    leg.close().await;
    Error::Protocol(format!("client refused: {message}"))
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
    let p = leg.recv("login hello").await?;
    let hello = match Hello::decode_for(leg.version, &p) {
        Ok(h) => h,
        Err(e) => {
            let msg = format!("bad login hello: {e}");
            return Err(refuse(&mut leg, &msg).await);
        }
    };
    let mut verified = None;
    if auth.online_mode {
        let Some(key) = auth.key.clone() else {
            return Err(refuse(&mut leg, "proxy has no RSA key for online mode").await);
        };
        let token = crypto::new_verify_token();
        let req = EncryptionRequest {
            server_id: String::new(),
            public_key: key.public_der().to_vec(),
            verify_token: token.to_vec(),
            should_authenticate: true,
        };
        leg.send_packet(&req).await?;
        let p = leg.recv("encryption response").await?;
        let resp = match Key::decode_for(leg.version, &p) {
            Ok(k) => k,
            Err(e) => {
                let msg = format!("bad encryption response: {e}");
                return Err(refuse(&mut leg, &msg).await);
            }
        };
        let secret = match key.open_response(&resp.shared_secret, &resp.verify_token, &token) {
            Ok(s) => s,
            Err(e) => {
                let msg = format!("encryption failed: {e}");
                return Err(refuse(&mut leg, &msg).await);
            }
        };
        leg.inbound.enable_encryption(&secret);
        leg.outbound.enable_encryption(&secret);
        let hash = crypto::server_hash("", &secret, key.public_der());
        match (auth.has_joined)(hello.name.clone(), hash).await {
            Ok(profile) => verified = Some(profile),
            Err(e) => {
                log::warn!("session server rejected {}: {e}", hello.name);
                let msg = format!("Failed to verify username with the session server: {e}");
                return Err(refuse(&mut leg, &msg).await);
            }
        }
    }
    let id = verified
        .as_ref()
        .map(|p| dashless(&p.id))
        .unwrap_or_else(|| hello.uuid.simple().to_string());
    if !auth.allow_identities.is_empty() && !auth.allow_identities.iter().any(|a| dashless(a) == id)
    {
        log::warn!("refusing {} ({id}): not in allow_identities", hello.name);
        let msg = format!("{} is not allowed to use this proxy", hello.name);
        return Err(refuse(&mut leg, &msg).await);
    }
    Ok(ClientHello {
        leg,
        intention,
        hello,
        verified,
    })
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

/// Upstream leg: log in as `identity` while relaying the login steps the client must see.
///
/// On success the server's `LoginFinished` has been forwarded raw to the client, the client's
/// `LoginAcknowledged` forwarded raw upstream, and both legs are in the configuration state.
/// When the server refuses, its `LoginDisconnect` is forwarded raw to the client.
pub async fn dial_upstream<CR, CW, UR, UW>(
    client: &mut ClientHello<CR, CW>,
    mut up: Leg<UR, UW>,
    target: &UpstreamTarget,
    identity: &Identity,
) -> Result<UpstreamReady<UR, UW>, Error>
where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
    UR: AsyncRead + Unpin,
    UW: AsyncWrite + Unpin,
{
    let hello = match identity {
        Identity::Account(acct) => Hello {
            name: acct.profile().name.clone(),
            uuid: parse_profile_uuid(&acct.profile().id)?,
        },
        Identity::Offline => client.hello.clone(),
    };
    let intention = Intention {
        protocol_version: client.intention.protocol_version,
        address: target.host.clone(),
        port: target.port,
        intent: Intent::Login,
    };
    // Both legs speak the client's version.
    up.version = client.leg.version;
    let v = up.version;
    up.send_packet(&intention).await?;
    up.phase = Phase::Login;
    up.send_packet(&hello).await?;

    loop {
        let p = up.recv("login reply").await?;
        let id = up.internal_id(Direction::Clientbound, &p)?;
        use ids::login::clientbound as cb;
        match id {
            cb::LOGIN_DISCONNECT => {
                let reason = LoginDisconnect::decode_for(v, &p)
                    .map(|d| d.reason())
                    .unwrap_or_else(|_| "(unreadable reason)".into());
                let _ = client.leg.send(&p).await;
                client.leg.close().await;
                return Err(Error::Protocol(format!("upstream refused login: {reason}")));
            }
            cb::HELLO => {
                let req = EncryptionRequest::decode_for(v, &p)
                    .map_err(|e| Error::Protocol(format!("upstream encryption request: {e}")))?;
                let secret = crypto::new_shared_secret();
                let (enc_secret, enc_token) =
                    crypto::client_response(&req.public_key, &secret, &req.verify_token)
                        .map_err(|e| Error::Protocol(format!("upstream encryption: {e}")))?;
                if req.should_authenticate {
                    match identity {
                        Identity::Account(acct) => {
                            let hash =
                                crypto::server_hash(&req.server_id, &secret, &req.public_key);
                            if let Err(e) = acct.session_join(&hash).await {
                                let msg = format!("Proxy could not join the session server: {e}");
                                refuse(&mut client.leg, &msg).await;
                                return Err(Error::Protocol(msg));
                            }
                        }
                        Identity::Offline => log::warn!(
                            "upstream asks for authentication but the proxy is configured offline"
                        ),
                    }
                }
                up.send_packet(&Key {
                    shared_secret: enc_secret,
                    verify_token: enc_token,
                })
                .await?;
                up.inbound.enable_encryption(&secret);
                up.outbound.enable_encryption(&secret);
            }
            cb::LOGIN_COMPRESSION => {
                let c = LoginCompression::decode_for(v, &p)
                    .map_err(|e| Error::Protocol(format!("upstream compression: {e}")))?;
                let t = crate::frame::threshold_from_wire(c.threshold);
                up.inbound.set_compression(t);
                up.outbound.set_compression(t);
            }
            cb::CUSTOM_QUERY | cb::COOKIE_REQUEST => {
                // Only the client can answer these (login plugins, transfer cookies).
                client.leg.send(&p).await?;
                let answer = client.leg.recv("login query answer").await?;
                up.send(&answer).await?;
            }
            cb::LOGIN_FINISHED => {
                let finished = LoginFinished::decode_for(v, &p)
                    .map_err(|e| Error::Protocol(format!("upstream login finished: {e}")))?;
                client.leg.send(&p).await?;
                let ack = client.leg.recv("login acknowledged").await?;
                let ack_id = client.leg.internal_id(Direction::Serverbound, &ack)?;
                if ack_id != ids::login::serverbound::LOGIN_ACKNOWLEDGED {
                    let (wire, _) = split_id(&ack).unwrap_or((-1, &[]));
                    return Err(Error::Protocol(format!(
                        "client sent login packet {wire:#x} instead of login_acknowledged"
                    )));
                }
                up.send(&ack).await?;
                up.phase = Phase::Configuration;
                client.leg.phase = Phase::Configuration;
                return Ok(UpstreamReady {
                    leg: up,
                    profile: finished.profile,
                    session_id: finished.session_id,
                });
            }
            other => {
                let (wire, _) = split_id(&p).unwrap_or((-1, &[]));
                let name = crate::packets::internal_name(
                    Space::new(up.phase, Direction::Clientbound),
                    other,
                )
                .unwrap_or("unknown");
                let msg = format!(
                    "mcbridge cannot complete the {} login yet: unexpected login packet \
                     {wire:#x} ({name}) from the server",
                    v.name()
                );
                refuse(&mut client.leg, &msg).await;
                return Err(Error::Protocol(msg));
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::packets::login::{
        CustomQuery, CustomQueryAnswer, LoginAcknowledged, LoginCompression,
    };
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

    /// A server's side of login, as vanilla does it.
    pub async fn fake_upstream<R, W>(mut leg: Leg<R, W>, opts: FakeOpts) -> Option<FakeLogin<R, W>>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let intention = Intention::decode_exact(&leg.recv("intention").await.unwrap()).unwrap();
        let hello = Hello::decode_exact(&leg.recv("hello").await.unwrap()).unwrap();
        if let Some(reason) = opts.refuse {
            leg.send(&LoginDisconnect::plain(reason).encode())
                .await
                .unwrap();
            return None;
        }
        if opts.encrypt {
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
        if let Some(t) = opts.compression {
            leg.send(&LoginCompression { threshold: t }.encode())
                .await
                .unwrap();
            leg.inbound
                .set_compression(crate::frame::threshold_from_wire(t));
            leg.outbound
                .set_compression(crate::frame::threshold_from_wire(t));
        }
        if opts.custom_query {
            leg.send(
                &CustomQuery {
                    message_id: 7,
                    channel: "velocity:player_info".into(),
                    data: vec![1],
                }
                .encode(),
            )
            .await
            .unwrap();
            let a = CustomQueryAnswer::decode_exact(&leg.recv("answer").await.unwrap()).unwrap();
            assert_eq!(
                a,
                CustomQueryAnswer {
                    message_id: 7,
                    data: None
                }
            );
        }
        let finished = LoginFinished {
            profile: profile(&hello.name),
            session_id: Uuid::from_u128(0x5e55),
        }
        .encode();
        leg.send(&finished).await.unwrap();
        LoginAcknowledged::decode_exact(&leg.recv("ack").await.unwrap()).unwrap();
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
            // An older client protocol: forwarded as is.
            bot.login("Steve", "localhost", 25565, 770).await.unwrap();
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
                protocol_version: 770,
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

    #[test]
    fn dashless_ids() {
        assert_eq!(
            dashless("4566E69F-c907-48ee-8d71-d7ba5aa00d20"),
            "4566e69fc90748ee8d71d7ba5aa00d20"
        );
    }
}
