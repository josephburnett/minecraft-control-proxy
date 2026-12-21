//! The Java proxy: TCP listener, one game session at a time, status mirroring, and the
//! [`mccore::Backend`] implementation.
//!
//! Connections are handled concurrently: server list pings are answered at any time with the
//! upstream's own status (fetched through a short cache), while only one game client may be
//! in a session; a second one gets a login disconnect saying the proxy is busy.
//!
//! A client on a protocol newer than every bundled version is let in with the newest version's
//! login and relayed opaquely ([`crate::relay`]): the snapshot carries `unsupported_version`,
//! which `status` reports, and the acting tools refuse with it.

use crate::actions::Actions;
use crate::observe::Observer;
use crate::packets::Packet;
use crate::packets::handshake::{Intent, Intention};
use crate::packets::status::{PingRequest, PongResponse, StatusRequest, StatusResponse};
use crate::relay::{self, PhaseCell, RelayEnd};
use crate::resolve;
use crate::session::{
    self, ClientAuth, HasJoinedFn, Identity, Leg, TcpLeg, UpstreamTarget, accept_client,
    dial_upstream, read_intention, refuse, select_version,
};
use crate::{Config, ServerStatus, UpstreamConfig};
use mccore::{
    Backend, BlockPos, BlockState, BoxFuture, CommandResult, Edition, Error, Event, EventLog,
    Snapshot, SnapshotStore, Status, World,
};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// How long a mirrored upstream status is reused.
const STATUS_CACHE: Duration = Duration::from_secs(5);
/// How long a resolved Realm address is reused for status pings (game sessions always ask
/// the Realms API, as the client does).
const REALM_ADDRESS_CACHE: Duration = Duration::from_secs(300);
/// Status fetches must not hold up the server list for long.
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Proxy {
    config: Config,
    account: Option<Arc<auth::java::Account>>,
    local_addr: SocketAddr,
    snapshot: Arc<SnapshotStore>,
    world: Arc<World>,
    events: Arc<EventLog>,
    observer: Arc<Observer>,
    actions: Actions,
    client_auth: ClientAuth,
    busy: AtomicBool,
    status_cache: tokio::sync::Mutex<Option<(Instant, String)>>,
    realm_cache: Mutex<Option<(Instant, (String, u16))>>,
    /// Version of the active session (none while waiting or relaying opaquely).
    session_version: Mutex<Option<&'static crate::version::Version>>,
}

impl Proxy {
    /// Bind the listener and start accepting. `account` is required unless `config.offline`
    /// (it is checked when a client connects, so the listener and status mirror work anyway).
    pub async fn start(
        config: Config,
        account: Option<Arc<auth::java::Account>>,
    ) -> Result<Arc<Proxy>, Error> {
        Proxy::start_with(config, account, session::session_server_has_joined()).await
    }

    /// [`start`](Self::start) with an explicit session server check for the client leg.
    pub async fn start_with(
        config: Config,
        account: Option<Arc<auth::java::Account>>,
        has_joined: HasJoinedFn,
    ) -> Result<Arc<Proxy>, Error> {
        let listener = TcpListener::bind(config.listen)
            .await
            .map_err(|e| Error::Io(format!("listen on {}: {e}", config.listen)))?;
        let local_addr = listener.local_addr()?;
        let key = if config.online_mode {
            let k = tokio::task::spawn_blocking(crate::crypto::ServerKey::generate)
                .await
                .map_err(|e| Error::Protocol(e.to_string()))?
                .map_err(|e| Error::Protocol(e.to_string()))?;
            Some(Arc::new(k))
        } else {
            None
        };
        let snapshot = Arc::new(SnapshotStore::new(Edition::Java));
        let world = Arc::new(World::new());
        let events = Arc::new(EventLog::default());
        let observer = Arc::new(Observer::new(
            snapshot.clone(),
            world.clone(),
            events.clone(),
        ));
        let server = match &config.upstream {
            UpstreamConfig::Address(a) => a.clone(),
            UpstreamConfig::Realm(id) => format!("realm {id}"),
        };
        snapshot.update(|s| {
            s.server = Some(server);
            s.status = Status::WaitingForClient;
        });
        events.push(Event::Status {
            status: Status::WaitingForClient,
            detail: Some(format!("listening on {local_addr}")),
        });
        let client_auth = ClientAuth {
            online_mode: config.online_mode,
            allow_identities: config.allow_identities.clone(),
            key,
            has_joined,
        };
        let proxy = Arc::new(Proxy {
            actions: Actions::new(observer.clone(), events.clone()),
            config,
            account,
            local_addr,
            snapshot,
            world,
            events,
            observer,
            client_auth,
            busy: AtomicBool::new(false),
            status_cache: tokio::sync::Mutex::new(None),
            realm_cache: Mutex::new(None),
            session_version: Mutex::new(None),
        });
        let me = proxy.clone();
        tokio::spawn(async move { me.accept_loop(listener).await });
        Ok(proxy)
    }

    /// The bound listen address (useful with port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn observer(&self) -> &Arc<Observer> {
        &self.observer
    }

    /// Server list ping against `address` (`host[:port]`, SRV applied as the client does).
    pub async fn status_query(address: &str) -> Result<(ServerStatus, Duration), Error> {
        let (host, port) = resolve::resolve_address(address).await?;
        let mut stream = connect(&host, port, STATUS_TIMEOUT).await?;
        tokio::time::timeout(
            STATUS_TIMEOUT,
            crate::query_status(&mut stream, &host, port),
        )
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|e| Error::Io(format!("status query to {host}:{port}: {e}")))
    }

    fn set_status(&self, status: Status, detail: Option<String>) {
        self.snapshot.update(|s| s.status = status);
        self.events.push(Event::Status { status, detail });
    }

    async fn accept_loop(self: Arc<Self>, listener: TcpListener) {
        loop {
            let (stream, peer) = match listener.accept().await {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("{}: accept failed: {e}", self.config.name);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let me = self.clone();
            tokio::spawn(async move { me.handle_connection(stream, peer).await });
        }
    }

    async fn handle_connection(self: Arc<Self>, stream: TcpStream, peer: SocketAddr) {
        let mut leg = Leg::tcp(stream, format!("client {peer}"));
        let intention = match read_intention(&mut leg).await {
            Ok(i) => i,
            Err(e) => {
                log::debug!("{}: {e}", self.config.name);
                return;
            }
        };
        if intention.intent == Intent::Status {
            if let Err(e) = self.serve_status(&mut leg, &intention).await {
                log::debug!("{}: status ping from {peer}: {e}", self.config.name);
            }
            leg.close().await;
            return;
        }
        let version = match select_version(&mut leg, &intention).await {
            Ok(v) => v,
            Err(e) => {
                log::info!("{}: {peer}: {e}", self.config.name);
                return;
            }
        };
        if self.busy.swap(true, Ordering::AcqRel) {
            log::info!("{}: refusing {peer}: a session is active", self.config.name);
            if leg.recv("login hello").await.is_ok() {
                refuse(
                    &mut leg,
                    "This mcbridge proxy is busy: another game session is active.",
                )
                .await;
            }
            return;
        }
        match leg.unsupported {
            Some(protocol) => log::info!(
                "{}: game client {peer} connecting with protocol {protocol}, newer than every \
                 bundled version: {} login, then relayed without observation or tools",
                self.config.name,
                version.name()
            ),
            None => log::info!(
                "{}: game client {peer} connecting with {} (protocol {})",
                self.config.name,
                version.name(),
                version.protocol()
            ),
        }
        if leg.unsupported.is_none() {
            *self
                .session_version
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(version);
        }
        let result = self.run_session(leg, intention, peer).await;
        *self
            .session_version
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let detail = match &result {
            Ok(end) => {
                log::info!(
                    "{}: session ended ({:?}): {}",
                    self.config.name,
                    end.side,
                    end.reason
                );
                end.reason.clone()
            }
            Err(e) => {
                log::warn!("{}: session failed: {e}", self.config.name);
                e.to_string()
            }
        };
        self.actions.detach();
        self.observer.reset();
        self.world.clear();
        let undecoded = self.snapshot.get().undecoded;
        self.snapshot.reset_session(Status::Disconnected);
        self.events.push(Event::Status {
            status: Status::Disconnected,
            detail: Some(detail),
        });
        if undecoded.is_empty() {
            log::info!("{}: every watched packet decoded", self.config.name);
        } else {
            log::warn!(
                "{}: packets this session that did not decode: {undecoded:?}",
                self.config.name
            );
        }
        self.busy.store(false, Ordering::Release);
    }

    async fn run_session(
        &self,
        leg: TcpLeg,
        intention: Intention,
        peer: SocketAddr,
    ) -> Result<RelayEnd, Error> {
        self.set_status(Status::Connecting, Some(format!("client {peer}")));
        let started = Instant::now();
        let mut client = accept_client(leg, intention, &self.client_auth).await?;
        let identity = if self.config.offline {
            Identity::Offline
        } else {
            match &self.account {
                Some(a) => Identity::Account(a.clone()),
                None => {
                    let msg = "mcbridge has no Java account signed in (run `mcbridge auth java`)";
                    return Err(refuse(&mut client.leg, msg).await);
                }
            }
        };
        let (host, port) = match self.resolve_upstream(true).await {
            Ok(a) => a,
            Err(e) => {
                let msg = format!("mcbridge could not resolve the upstream server: {e}");
                return Err(refuse(&mut client.leg, &msg).await);
            }
        };
        let stream = match connect(&host, port, session::STEP_TIMEOUT).await {
            Ok(s) => s,
            Err(e) => {
                let msg = format!("mcbridge could not reach {host}:{port}: {e}");
                return Err(refuse(&mut client.leg, &msg).await);
            }
        };
        let up = Leg::tcp(stream, format!("server {host}:{port}"));
        let target = UpstreamTarget { host, port };
        let ready = dial_upstream(&mut client, up, &target, &identity).await?;
        log::info!(
            "{}: logged in upstream as {} ({}) in {} ms",
            self.config.name,
            ready.profile.name,
            ready.profile.uuid,
            started.elapsed().as_millis()
        );
        self.observer
            .set_profile(ready.profile.uuid, &ready.profile.name);
        let (tx, rx) = mpsc::channel(64);
        let phase = Arc::new(PhaseCell::default());
        if let Some(protocol) = client.leg.unsupported {
            // Nothing will be observed, so the session is "connected" from here, with a note.
            let note = crate::version::unsupported_note(protocol);
            log::warn!("{}: {note}", self.config.name);
            self.snapshot.update(|s| {
                s.status = Status::Connected;
                s.unsupported_version = Some(note.clone());
            });
            self.events.push(Event::Status {
                status: Status::Connected,
                detail: Some(note),
            });
        } else {
            self.actions.attach(tx, phase.clone());
        }
        Ok(relay::run(client.leg, ready.leg, rx, self.observer.clone(), phase).await)
    }

    /// Host and port to connect to. `for_session` always asks the Realms API for Realms.
    async fn resolve_upstream(&self, for_session: bool) -> Result<(String, u16), Error> {
        match &self.config.upstream {
            UpstreamConfig::Address(a) => resolve::resolve_address(a).await,
            UpstreamConfig::Realm(id) => {
                if !for_session
                    && let Some((at, addr)) = self
                        .realm_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                    && at.elapsed() < REALM_ADDRESS_CACHE
                {
                    return Ok(addr);
                }
                let acct = self.account.as_ref().ok_or_else(|| {
                    Error::Unsupported("a Java account is required to join a Realm".into())
                })?;
                let u = acct
                    .realm_address(*id)
                    .await
                    .map_err(|e| Error::Io(format!("Realm {id}: {e}")))?;
                let addr = (u.host, u.port);
                *self.realm_cache.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((Instant::now(), addr.clone()));
                Ok(addr)
            }
        }
    }

    /// Answer a server list ping with the upstream's status.
    async fn serve_status(&self, leg: &mut TcpLeg, intention: &Intention) -> Result<(), Error> {
        let req = leg.recv("status request").await?;
        StatusRequest::decode(&req).map_err(|e| Error::Protocol(e.to_string()))?;
        let json = self.upstream_status(intention.protocol_version).await;
        leg.send(&StatusResponse { json }.encode()).await?;
        // The client pings next; answering locally measures the client-proxy hop, as the
        // server's own answer would measure the client-server one.
        if let Ok(p) = leg.recv("ping request").await
            && let Ok(ping) = PingRequest::decode(&p)
        {
            leg.send(
                &PongResponse {
                    timestamp: ping.timestamp,
                }
                .encode(),
            )
            .await?;
        }
        Ok(())
    }

    async fn upstream_status(&self, protocol: i32) -> String {
        let mut cache = self.status_cache.lock().await;
        if let Some((at, json)) = cache.as_ref()
            && at.elapsed() < STATUS_CACHE
        {
            return json.clone();
        }
        match self.fetch_upstream_status(protocol).await {
            Ok(json) => {
                *cache = Some((Instant::now(), json.clone()));
                json
            }
            Err(e) => {
                log::debug!("{}: upstream status: {e}", self.config.name);
                let name = crate::version::by_protocol(protocol)
                    .map(|v| v.name().to_owned())
                    .unwrap_or_else(crate::version::supported_names);
                serde_json::json!({
                    "version": {"name": name, "protocol": protocol},
                    "description": {"text": format!("mcbridge: upstream unreachable ({e})")},
                })
                .to_string()
            }
        }
    }

    async fn fetch_upstream_status(&self, protocol: i32) -> Result<String, Error> {
        let (host, port) = self.resolve_upstream(false).await?;
        let stream = connect(&host, port, STATUS_TIMEOUT).await?;
        let mut leg = Leg::tcp(stream, format!("server {host}:{port}"));
        let fut = async {
            leg.send(
                &Intention {
                    protocol_version: protocol,
                    address: host.clone(),
                    port,
                    intent: Intent::Status,
                }
                .encode(),
            )
            .await?;
            leg.send(&StatusRequest.encode()).await?;
            let p = leg.recv("status response").await?;
            let resp = StatusResponse::decode(&p).map_err(|e| Error::Protocol(e.to_string()))?;
            Ok::<_, Error>(resp.json)
        };
        let json = tokio::time::timeout(STATUS_TIMEOUT, fut)
            .await
            .map_err(|_| Error::Timeout)??;
        leg.close().await;
        Ok(json)
    }
}

async fn connect(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, Error> {
    match tokio::time::timeout(timeout, TcpStream::connect((host, port))).await {
        Err(_) => Err(Error::Io(format!(
            "timed out connecting to {host}:{port} after {}s",
            timeout.as_secs()
        ))),
        Ok(Err(e)) => Err(Error::Io(format!("connect {host}:{port}: {e}"))),
        Ok(Ok(s)) => Ok(s),
    }
}

impl Proxy {
    /// Acting tools refuse while the client's protocol is not bundled.
    fn supported(&self) -> Result<(), Error> {
        match self.snapshot.get().unsupported_version {
            Some(note) => Err(Error::Unsupported(note)),
            None => Ok(()),
        }
    }
}

impl Backend for Proxy {
    fn name(&self) -> &str {
        &self.config.name
    }

    fn edition(&self) -> Edition {
        Edition::Java
    }

    fn snapshot(&self) -> Snapshot {
        self.snapshot.get()
    }

    fn world(&self) -> Arc<World> {
        self.world.clone()
    }

    fn events(&self) -> Arc<EventLog> {
        self.events.clone()
    }

    fn send_chat<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            self.supported()?;
            let name = self.snapshot.get().player_name.ok_or(Error::NotConnected)?;
            self.actions.send_chat(&name, text).await
        })
    }

    fn run_command<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<CommandResult, Error>> {
        Box::pin(async move {
            self.supported()?;
            self.actions.run_command(command, timeout).await
        })
    }

    fn run_command_quiet<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<CommandResult, Error>> {
        Box::pin(async move {
            self.supported()?;
            self.actions.run_command_quiet(command, timeout).await
        })
    }

    fn quiet_supported(&self) -> bool {
        true
    }

    fn data_version(&self) -> Option<i32> {
        self.session_version
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|v| v.data_version())
    }

    fn place_block<'a>(
        &'a self,
        _pos: BlockPos,
        _block: &'a BlockState,
    ) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(async {
            Err(Error::Unsupported(
                "faithful block placement is not implemented for Java; use the `build` tool \
                 (setblock/fill commands) instead"
                    .into(),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::ids;
    use crate::packets::play::{ChatCommand, PlayerPosition, SystemChat};
    use crate::packets::split_id;
    use crate::session::tests::{FakeOpts, fake_upstream};
    use crate::testbot::Bot;
    use mccore::Vec3;
    use std::sync::atomic::AtomicUsize;

    fn config(upstream: SocketAddr, online_mode: bool) -> Config {
        Config {
            name: "test".into(),
            listen: "127.0.0.1:0".parse().unwrap(),
            upstream: UpstreamConfig::Address(upstream.to_string()),
            online_mode,
            allow_identities: vec![],
            offline: true,
        }
    }

    async fn wait_status(p: &Proxy, s: Status) {
        for _ in 0..500 {
            if p.snapshot().status == s {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("status {s:?} not reached: {:?}", p.snapshot().status);
    }

    #[tokio::test]
    async fn status_is_mirrored_from_upstream_with_a_cache() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                h.fetch_add(1, Ordering::SeqCst);
                let mut leg = Leg::tcp(s, "proxy");
                let i = Intention::decode(&leg.recv("hs").await.unwrap()).unwrap();
                assert_eq!(i.intent, Intent::Status);
                leg.recv("req").await.unwrap();
                let json = r#"{"version":{"name":"26.3","protocol":777},"players":{"max":20,"online":3},"description":{"text":"Upstream MOTD"}}"#;
                leg.send(&StatusResponse { json: json.into() }.encode())
                    .await
                    .unwrap();
            }
        });
        let proxy = Proxy::start(config(addr, false), None).await.unwrap();
        let listen = proxy.local_addr().to_string();
        let (s, _) = Proxy::status_query(&listen).await.unwrap();
        assert_eq!(s.description_plain(), "Upstream MOTD");
        assert_eq!(s.players.unwrap().online, 3);
        let (s, _) = Proxy::status_query(&listen).await.unwrap();
        assert_eq!(s.description_plain(), "Upstream MOTD");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "second ping served from cache"
        );
        assert_eq!(proxy.snapshot().status, Status::WaitingForClient);
    }

    #[tokio::test]
    async fn unreachable_upstream_status_and_no_session_actions() {
        // A port nothing listens on.
        let dead = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap()
        };
        let proxy = Proxy::start(config(dead, false), None).await.unwrap();
        let (s, _) = Proxy::status_query(&proxy.local_addr().to_string())
            .await
            .unwrap();
        assert!(s.description_plain().contains("upstream unreachable"));
        assert_eq!(
            proxy
                .run_command("time set day", Duration::from_millis(10))
                .await,
            Err(Error::NotConnected)
        );
        assert_eq!(proxy.send_chat("hi").await, Err(Error::NotConnected));
        assert!(matches!(
            proxy
                .place_block(BlockPos::new(0, 0, 0), &BlockState::new("stone"))
                .await,
            Err(Error::Unsupported(m)) if m.contains("build")
        ));
        assert_eq!(proxy.name(), "test");
        assert_eq!(proxy.edition(), Edition::Java);
        assert_eq!(proxy.snapshot().server, Some(dead.to_string()));

        // A game client is told why it cannot join, and the proxy goes back to waiting.
        let stream = TcpStream::connect(proxy.local_addr()).await.unwrap();
        let mut bot = Bot::new(Leg::tcp(stream, "proxy"));
        let err = bot
            .login("Steve", "localhost", 25565, 777)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("could not reach"), "{err}");
        wait_status(&proxy, Status::Disconnected).await;
    }

    #[tokio::test]
    async fn unsupported_protocol_is_refused_and_pings_work_for_any_protocol() {
        let dead = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap()
        };
        let proxy = Proxy::start(config(dead, false), None).await.unwrap();
        // Older than the oldest bundled version, and between two bundled versions.
        for protocol in [770, 778] {
            let stream = TcpStream::connect(proxy.local_addr()).await.unwrap();
            let mut bot = Bot::new(Leg::tcp(stream, "proxy"));
            let err = bot
                .login("Steve", "localhost", 25565, protocol)
                .await
                .unwrap_err();
            assert_eq!(
                err.to_string(),
                format!(
                    "protocol error: login disconnect: {}",
                    crate::version::unsupported_message(protocol)
                ),
            );
        }
        // Refused before a session started.
        assert_eq!(proxy.snapshot().status, Status::WaitingForClient);

        // A server list ping from an unknown protocol is still answered.
        let stream = TcpStream::connect(proxy.local_addr()).await.unwrap();
        let mut leg = Leg::tcp(stream, "proxy");
        leg.send(
            &Intention {
                protocol_version: 9999,
                address: "localhost".into(),
                port: 25565,
                intent: Intent::Status,
            }
            .encode(),
        )
        .await
        .unwrap();
        leg.send(&StatusRequest.encode()).await.unwrap();
        let resp = StatusResponse::decode(&leg.recv("status").await.unwrap()).unwrap();
        let status = resp.status().unwrap();
        assert_eq!(status.version.protocol, 9999);
        assert_eq!(status.version.name, crate::version::supported_names());
    }

    /// Full session: online-mode client leg (stubbed session server), offline upstream with
    /// encryption and compression, configuration, play, a command, then the server closes.
    #[tokio::test]
    async fn full_session_through_the_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let leg = Leg::tcp(s, "proxy");
            let fake = fake_upstream(
                leg,
                FakeOpts {
                    encrypt: true,
                    compression: Some(128),
                    ..FakeOpts::default()
                },
            )
            .await
            .unwrap();
            let mut leg = fake.leg;
            leg.send(&crate::relay::tests::dimension_registry())
                .await
                .unwrap();
            leg.send(&[ids::configuration::clientbound::FINISH_CONFIGURATION as u8])
                .await
                .unwrap();
            // Wait for the client's acknowledgement before switching to play.
            loop {
                let p = leg.recv("ack").await.unwrap();
                if split_id(&p).unwrap().0 == ids::configuration::serverbound::FINISH_CONFIGURATION
                {
                    break;
                }
            }
            leg.send(&crate::relay::tests::login_packet())
                .await
                .unwrap();
            leg.send(
                &PlayerPosition {
                    teleport_id: 1,
                    position: Vec3::new(0.5, 64.0, 0.5),
                    velocity: Vec3::default(),
                    yaw: 0.0,
                    pitch: 0.0,
                    flags: 0,
                }
                .encode(),
            )
            .await
            .unwrap();
            let mut seen = Vec::new();
            loop {
                let p = leg.recv("play").await.unwrap();
                let (id, _) = split_id(&p).unwrap();
                seen.push(id);
                if id == ids::play::serverbound::CHAT_COMMAND {
                    let c = ChatCommand::decode_exact(&p).unwrap();
                    assert_eq!(c.command, "time query time");
                    leg.send(
                        &SystemChat {
                            content: crate::packets::Text::literal(
                                "Clock minecraft:overworld is at 1234 tick(s)",
                            ),
                            overlay: false,
                        }
                        .encode(),
                    )
                    .await
                    .unwrap();
                    break;
                }
            }
            // Give the proxy time to collect, then end the session from the server side.
            tokio::time::sleep(Duration::from_millis(300)).await;
            seen
        });

        let has_joined: HasJoinedFn = Arc::new(|name, _hash| {
            Box::pin(async move {
                Ok(auth::java::Profile {
                    id: "000000000000000000000000000abcde".into(),
                    name,
                })
            })
        });
        let mut cfg = config(addr, true);
        cfg.allow_identities = vec!["00000000-0000-0000-0000-0000000abcde".into()];
        let proxy = Proxy::start_with(cfg, None, has_joined).await.unwrap();
        let stream = TcpStream::connect(proxy.local_addr()).await.unwrap();
        let mut bot = Bot::new(Leg::tcp(stream, "proxy"));
        bot.login("Steve", "localhost", 25565, 777).await.unwrap();
        assert!(
            bot.leg.inbound.is_encrypted(),
            "online mode encrypts the client leg"
        );
        assert_eq!(bot.leg.inbound.threshold(), None, "client leg uncompressed");
        let bot_task = tokio::spawn(bot.run());

        wait_status(&proxy, Status::Connected).await;
        let snap = proxy.snapshot();
        assert_eq!(snap.player_name.as_deref(), Some("Steve"));
        // The client answers the teleport itself; position comes from the stream.
        for _ in 0..100 {
            if proxy.snapshot().position.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(proxy.snapshot().position, Some(Vec3::new(0.5, 64.0, 0.5)));
        let r = proxy
            .run_command("/time query time", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(r.success, Some(true));
        assert_eq!(
            r.output,
            vec!["Clock minecraft:overworld is at 1234 tick(s)"]
        );

        let seen = server.await.unwrap();
        // The proxy sent nothing of its own but the command: the client's teleport accept
        // and movement went through, no keep-alive or movement was synthesized.
        assert!(seen.contains(&ids::play::serverbound::ACCEPT_TELEPORTATION));
        assert_eq!(
            seen.iter()
                .filter(|i| **i == ids::play::serverbound::ACCEPT_TELEPORTATION)
                .count(),
            1
        );
        wait_status(&proxy, Status::Disconnected).await;
        assert!(proxy.snapshot().player_name.is_none());
        let statuses: Vec<Status> = proxy
            .events()
            .since(0, 10_000)
            .into_iter()
            .filter_map(|s| match s.event {
                Event::Status { status, .. } => Some(status),
                _ => None,
            })
            .collect();
        assert_eq!(
            statuses,
            vec![
                Status::WaitingForClient,
                Status::Connecting,
                Status::Connected,
                Status::Disconnected
            ]
        );
        let _ = bot_task.await;
    }

    /// A 779 session through the listener: online-mode client leg (X25519 exchange, stubbed
    /// session server), upstream with the exchange, encryption and deferred compression. After
    /// login, configuration packets cross both legs in both directions unaltered.
    #[tokio::test]
    async fn session_779_through_the_listener() {
        use crate::packets::{Direction, Space, State};
        let v = crate::version::by_protocol(779).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let fake = fake_upstream(
                Leg::tcp(s, "proxy"),
                FakeOpts {
                    encrypt: true,
                    compression: Some(128),
                    ..FakeOpts::default()
                },
            )
            .await
            .unwrap();
            let mut leg = fake.leg;
            assert_eq!(fake.intention.protocol_version, 779);
            assert!(leg.inbound.is_encrypted());
            assert_eq!(leg.inbound.threshold(), Some(128));
            // The client's first configuration packet, relayed raw.
            let info = leg.recv("client information").await.unwrap();
            assert_eq!(
                leg.internal_id(Direction::Serverbound, &info).unwrap(),
                ids::configuration::serverbound::CLIENT_INFORMATION
            );
            // A keep-alive below the threshold and a payload above it, then the echo.
            let space = Space::new(State::Configuration, Direction::Clientbound);
            let mut keep_alive = vec![
                v.wire_id(space, ids::configuration::clientbound::KEEP_ALIVE)
                    .unwrap() as u8,
            ];
            keep_alive.extend_from_slice(&0x0123_4567_89ab_cdefi64.to_be_bytes());
            let mut big = vec![
                v.wire_id(space, ids::configuration::clientbound::CUSTOM_PAYLOAD)
                    .unwrap() as u8,
            ];
            big.extend_from_slice(b"\x0bmcbridge:xx");
            big.extend(std::iter::repeat_n(0x5a, 4000));
            leg.send(&big).await.unwrap();
            leg.send(&keep_alive).await.unwrap();
            let echo = leg.recv("keep-alive echo").await.unwrap();
            assert_eq!(
                leg.internal_id(Direction::Serverbound, &echo).unwrap(),
                ids::configuration::serverbound::KEEP_ALIVE
            );
            assert_eq!(echo[1..], keep_alive[1..]);
            (fake.finished_raw, big)
        });

        let has_joined: HasJoinedFn = Arc::new(|name, digest| {
            Box::pin(async move {
                assert_eq!(digest.len(), 40);
                Ok(auth::java::Profile {
                    id: "000000000000000000000000000abcde".into(),
                    name,
                })
            })
        });
        let proxy = Proxy::start_with(config(addr, true), None, has_joined)
            .await
            .unwrap();
        let stream = TcpStream::connect(proxy.local_addr()).await.unwrap();
        let mut bot = Bot::new(Leg::tcp(stream, "proxy"));
        bot.login("Steve", "localhost", 25565, 779).await.unwrap();
        assert!(bot.leg.inbound.is_encrypted(), "online mode encrypts");
        assert_eq!(bot.leg.inbound.threshold(), None, "client leg uncompressed");
        assert_eq!(bot.login_finished_options, Some(0));
        let (_, first) = bot.next().await.unwrap();
        let (_, second) = bot.next().await.unwrap();
        let (finished, big) = server.await.unwrap();
        assert_eq!(first, big, "relayed byte for byte");
        assert_eq!(second.len(), 9);
        let relayed = bot.login_finished_raw.unwrap();
        assert_eq!(relayed[..relayed.len() - 1], finished[..finished.len() - 1]);
        wait_status(&proxy, Status::Disconnected).await;
        assert_eq!(proxy.observer().decode_errors(), 0);
    }

    fn packet(space: crate::packets::Space, internal: i32, body: &[u8]) -> Vec<u8> {
        let v = crate::version::latest();
        let mut w = crate::codec::Writer::new();
        w.varint(v.wire_id(space, internal).unwrap()).bytes(body);
        w.into_inner()
    }

    /// A client on a protocol newer than every bundled one (9999) logs in with the newest
    /// version's login (here online mode on the client leg, encryption and compression
    /// upstream) against a stub upstream of that protocol. After login nothing is read: packets
    /// whose ids mean `disconnect`, `finish_configuration`, `start_configuration` or
    /// `configuration_acknowledged` in the newest version are relayed byte for byte without
    /// ending the session or switching tables. Observation and the acting tools are off, and
    /// `status` says why.
    #[tokio::test]
    async fn newer_protocol_is_relayed_opaquely_with_tools_off() {
        use crate::packets::{Direction, Space, State};
        let ccb = Space::new(State::Configuration, Direction::Clientbound);
        let csb = Space::new(State::Configuration, Direction::Serverbound);
        let pcb = Space::new(State::Play, Direction::Clientbound);
        let psb = Space::new(State::Play, Direction::Serverbound);
        let mut big = vec![0x33];
        big.extend(std::iter::repeat_n(0x5a, 4000));
        let to_client = vec![
            packet(
                ccb,
                ids::configuration::clientbound::DISCONNECT,
                b"\x08not one",
            ),
            packet(
                ccb,
                ids::configuration::clientbound::FINISH_CONFIGURATION,
                &[],
            ),
            packet(pcb, ids::play::clientbound::START_CONFIGURATION, &[]),
            packet(
                pcb,
                ids::play::clientbound::DISCONNECT,
                b"\x0anot one either",
            ),
            big,
        ];
        let to_server = vec![
            packet(
                csb,
                ids::configuration::serverbound::FINISH_CONFIGURATION,
                &[],
            ),
            packet(psb, ids::play::serverbound::CONFIGURATION_ACKNOWLEDGED, &[]),
            packet(psb, ids::play::serverbound::CHAT_COMMAND, b"\x04kill"),
        ];
        let last = vec![0x7e, 1, 2, 3];

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (sent, expected, final_packet) = (to_client.clone(), to_server.clone(), last.clone());
        let server = tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let fake = fake_upstream(
                Leg::tcp(s, "proxy"),
                FakeOpts {
                    encrypt: true,
                    compression: Some(128),
                    ..FakeOpts::default()
                },
            )
            .await
            .unwrap();
            let mut leg = fake.leg;
            assert_eq!(
                fake.intention.protocol_version, 9999,
                "forwarded as declared"
            );
            assert!(leg.inbound.is_encrypted());
            assert_eq!(leg.inbound.threshold(), Some(128));
            leg.recv("client information").await.unwrap();
            for p in &sent {
                leg.send(p).await.unwrap();
            }
            for want in &expected {
                assert_eq!(&leg.recv("opaque packet").await.unwrap(), want);
            }
            leg.send(&final_packet).await.unwrap();
            // Wait for the client to close (the session must still be up until then).
            assert!(leg.recv("end").await.is_err());
        });

        let has_joined: HasJoinedFn = Arc::new(|name, _| {
            Box::pin(async move {
                Ok(auth::java::Profile {
                    id: "000000000000000000000000000abcde".into(),
                    name,
                })
            })
        });
        let proxy = Proxy::start_with(config(addr, true), None, has_joined)
            .await
            .unwrap();
        let stream = TcpStream::connect(proxy.local_addr()).await.unwrap();
        let mut bot = Bot::new(Leg::tcp(stream, "proxy"));
        bot.login("Steve", "localhost", 25565, 9999).await.unwrap();
        assert!(bot.leg.inbound.is_encrypted(), "online mode encrypts");
        assert_eq!(bot.leg.inbound.threshold(), None, "client leg uncompressed");
        for want in &to_client {
            assert_eq!(&bot.leg.recv("opaque packet").await.unwrap(), want);
        }

        wait_status(&proxy, Status::Connected).await;
        let snap = proxy.snapshot();
        let note = snap
            .unsupported_version
            .clone()
            .expect("unsupported_version");
        assert_eq!(note, crate::version::unsupported_note(9999));
        assert!(note.starts_with("protocol 9999; playing works, tools are off until mcbridge is updated: run make add-version"));
        assert_eq!(snap.player_name.as_deref(), Some("Steve"));
        assert_eq!(
            serde_json::to_value(&snap).unwrap()["unsupported_version"],
            note.as_str()
        );
        for err in [
            proxy
                .run_command("time set day", Duration::from_secs(1))
                .await
                .unwrap_err(),
            proxy.send_chat("hi").await.unwrap_err(),
        ] {
            assert_eq!(err, Error::Unsupported(note.clone()));
        }

        for p in &to_server {
            bot.leg.send(p).await.unwrap();
        }
        assert_eq!(bot.leg.recv("last").await.unwrap(), last);
        assert_eq!(proxy.snapshot().status, Status::Connected, "still relaying");
        assert_eq!(proxy.observer().decode_errors(), 0, "nothing decoded");
        assert!(proxy.snapshot().position.is_none(), "nothing observed");
        bot.leg.close().await;
        drop(bot);
        server.await.unwrap();
        wait_status(&proxy, Status::Disconnected).await;
        assert_eq!(proxy.snapshot().unsupported_version, None);
        let connected_note = proxy.events().since(0, 1000).into_iter().any(|e| {
            matches!(&e.event, Event::Status { status: Status::Connected, detail: Some(d) } if *d == note)
        });
        assert!(connected_note, "the note is in the event log");
    }

    /// On a protocol newer than every bundled one, a login the newest flow cannot complete
    /// ends with the refusal every unsupported protocol gets, plus the reason.
    #[tokio::test]
    async fn newer_protocol_login_failure_says_the_version_is_unsupported() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let mut leg = Leg::tcp(s, "proxy");
            let i = Intention::decode(&leg.recv("intention").await.unwrap()).unwrap();
            assert_eq!(i.protocol_version, 9999);
            leg.recv("hello").await.unwrap();
            // A login packet the newest version does not have.
            leg.send(&[0x7f, 0]).await.unwrap();
            let _ = leg.recv("close").await;
        });
        let proxy = Proxy::start(config(addr, false), None).await.unwrap();
        let stream = TcpStream::connect(proxy.local_addr()).await.unwrap();
        let mut bot = Bot::new(Leg::tcp(stream, "proxy"));
        let err = bot
            .login("Steve", "localhost", 25565, 9999)
            .await
            .unwrap_err()
            .to_string();
        let latest = crate::version::latest().name();
        assert!(
            err.starts_with(&format!(
                "protocol error: login disconnect: {} (mcbridge tried the {latest} login: ",
                crate::version::unsupported_message(9999)
            )),
            "{err}"
        );
        assert!(err.contains("unexpected login packet 0x7f"), "{err}");
        wait_status(&proxy, Status::Disconnected).await;
        assert_eq!(proxy.snapshot().unsupported_version, None);
    }
}
