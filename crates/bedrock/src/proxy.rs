//! The Bedrock proxy: NetherNet listener, one session at a time, and the `Backend` impl.
//!
//! A session (`run_session`) is:
//!
//! 1. Start dialing upstream immediately (DESIGN.md "Lockstep handshake").
//! 2. Client leg login up to ClientToServerHandshake (`session::accept_client`).
//! 3. Upstream leg login (`session::dial_upstream`) with the proxy's identity: a session key,
//!    `multiplayer_token` and `minecraft_chain` for it, or a self-signed login for offline
//!    servers.
//! 4. PlayStatus(LoginSuccess) to the client, status `Connected`, then `relay::run` until one
//!    side ends. A failure before step 4 is reported to the client with a Disconnect.
//!
//! A second client while a session is active gets NetworkSettings and a Disconnect "proxy busy".

use crate::jwt::KeyPair;
use crate::login::{self, IdentityData, UpstreamAuth};
use crate::observe::Shared;
use crate::relay::{self, Injection};
use crate::session::{self, ClientLogin, ClientPolicy, Leg, SessionError};
use crate::transport::Transport;
use crate::{Config, UpstreamConfig};
use mccore::{Backend, BlockPos, BlockState, BoxFuture, CommandResult, Edition, Error, Status};
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{OnceCell, mpsc};

/// How long to wait for the NetherNet connection to upstream.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the listener's advertisement is refreshed from a LAN upstream.
pub const STATUS_REFRESH: Duration = Duration::from_secs(30);

/// Online login material minted for one session key.
#[derive(Debug, Clone)]
pub struct OnlineAuth {
    pub token: String,
    pub claims: auth::bedrock::MultiplayerClaims,
    /// The Minecraft (legacy) chain; always sent next to the token, as gophertunnel does.
    pub chain: Vec<String>,
    pub identity: IdentityData,
}

/// Mint the multiplayer token and Minecraft chain for `key` (both bound to its public key).
pub async fn mint_online(
    account: &auth::bedrock::Account,
    key: &KeyPair,
) -> Result<OnlineAuth, String> {
    let spki = key.public_der();
    let token = account
        .multiplayer_token(&spki)
        .await
        .map_err(|e| format!("multiplayer token: {e}"))?;
    let claims = auth::bedrock::parse_multiplayer_token(&token)
        .map_err(|e| format!("multiplayer token claims: {e}"))?;
    let json = account
        .minecraft_chain(&spki)
        .await
        .map_err(|e| format!("Minecraft chain: {e}"))?;
    let chain = parse_chain(&json).ok_or("Minecraft chain response has no chain")?;
    let id = account.identity();
    let identity = IdentityData {
        xuid: id.xuid.clone(),
        identity: id.identity.clone(),
        display_name: id.display_name.clone(),
        title_id: String::new(),
        playfab_title_id: claims.playfab_title_id.clone(),
        playfab_id: claims.playfab_id.clone(),
    };
    Ok(OnlineAuth {
        token,
        claims,
        chain,
        identity,
    })
}

/// The upstream login for a session: online material when minted, else a self-signed login
/// with the client's identity (gophertunnel `clearXBLIdentityData`: no XUID, no title id).
pub fn upstream_auth(online: Option<&OnlineAuth>, client: &ClientLogin) -> UpstreamAuth {
    if let Some(o) = online {
        return UpstreamAuth::Token {
            token: o.token.clone(),
            identity: o.identity.clone(),
            minecraft_chain: Some(o.chain.clone()),
        };
    }
    let c = &client.identity;
    UpstreamAuth::Offline {
        identity: IdentityData {
            xuid: String::new(),
            identity: if c.identity.is_empty() {
                uuid::Uuid::new_v4().to_string()
            } else {
                c.identity.clone()
            },
            display_name: c.display_name.clone(),
            title_id: String::new(),
            playfab_title_id: String::new(),
            playfab_id: String::new(),
        },
        legacy: false,
    }
}

/// An upstream connection ready for the login.
pub struct Dialed<U> {
    pub transport: Arc<U>,
    /// Address for the client data (`ServerAddress`) and the snapshot.
    pub address: String,
    /// Online login material for the session key (`None`: offline login).
    pub online: Option<OnlineAuth>,
}

/// `{"chain":[...]}` -> the JWTs.
fn parse_chain(json: &str) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let chain: Vec<String> = v
        .get("chain")?
        .as_array()?
        .iter()
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect();
    (!chain.is_empty()).then_some(chain)
}

/// Everything a session needs besides its transports.
pub struct SessionContext {
    pub shared: Arc<Shared>,
    pub allow_identities: Vec<String>,
    pub verifier: Option<Arc<login::TokenVerifier>>,
    /// `false` when the proxy is online but has no signed-in account (clients are refused).
    pub can_login: bool,
    pub step_timeout: Duration,
}

/// Run one session to its end. `key` is the session key of the upstream login; `connect`
/// dials upstream (minting online login material for `key` first when online).
pub async fn run_session<C, U, F>(
    ctx: &SessionContext,
    client: Arc<C>,
    key: KeyPair,
    connect: F,
) -> String
where
    C: Transport,
    U: Transport,
    F: Future<Output = Result<Dialed<U>, String>> + Send + 'static,
{
    let shared = &ctx.shared;
    shared.set_status(Status::Connecting, Some("game client connected".into()));
    let upstream = tokio::spawn(connect);
    let mut client_leg = Leg::new(client, "client");
    client_leg.step_timeout = ctx.step_timeout;

    let policy = ClientPolicy {
        allow_identities: &ctx.allow_identities,
        verifier: ctx.verifier.as_deref(),
    };
    let client_login = match session::accept_client(&mut client_leg, &policy).await {
        Ok(l) => l,
        Err(e) => {
            upstream.abort();
            client_leg.transport.close().await;
            return format!("client login failed: {e}");
        }
    };
    log::info!(
        "client {} ({}) logged in{}",
        client_login.identity.display_name,
        if client_login.identity.xuid.is_empty() {
            "offline"
        } else {
            &client_login.identity.xuid
        },
        if client_login.verified {
            ", identity verified"
        } else {
            ""
        }
    );

    if !ctx.can_login {
        upstream.abort();
        let msg = "The proxy has no signed-in account. Run `mcbridge auth bedrock`.";
        client_leg.disconnect(msg).await;
        return msg.to_string();
    };

    let dialed = match upstream.await {
        Ok(Ok(u)) => u,
        Ok(Err(e)) => {
            client_leg
                .disconnect(&format!("Could not reach the server: {e}"))
                .await;
            return format!("upstream connect failed: {e}");
        }
        Err(e) => {
            client_leg.disconnect("Could not reach the server.").await;
            return format!("upstream connect task failed: {e}");
        }
    };
    let server_address = dialed.address.clone();
    let mut upstream_leg = Leg::new(dialed.transport, "upstream");
    upstream_leg.step_timeout = ctx.step_timeout;
    let auth = upstream_auth(dialed.online.as_ref(), &client_login);
    let info = session::dial_upstream(
        &mut upstream_leg,
        &client_login,
        &key,
        &auth,
        &server_address,
    )
    .await;
    let info = match info {
        Ok(i) => i,
        Err(e) => {
            upstream_leg.transport.close().await;
            let shown = match &e {
                SessionError::Disconnected(m) => m.clone(),
                other => format!("Login to the server failed: {other}"),
            };
            client_leg.disconnect(&shown).await;
            return format!("upstream login failed: {e}");
        }
    };
    if let Err(e) = session::finish_client_login(&mut client_leg).await {
        upstream_leg.transport.close().await;
        client_leg.transport.close().await;
        return format!("client login failed: {e}");
    }

    let (tx, rx) = mpsc::unbounded_channel();
    *shared.inject.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    shared.begin_session(&client_login.identity, &info.identity, &server_address);
    shared.set_status(
        Status::Connected,
        Some(format!(
            "{} via {server_address} (upstream compression {:?}, encrypted {})",
            info.identity.display_name, info.compression, info.encrypted
        )),
    );
    let end = relay::run(
        client_leg,
        upstream_leg,
        shared.clone(),
        Injection {
            to_server: rx,
            to_client: None,
        },
    )
    .await;
    end.reason
}

/// Answer a client while another session is active.
pub async fn reject_busy<T: Transport>(transport: Arc<T>) {
    let mut leg = Leg::new(transport, "client");
    leg.step_timeout = Duration::from_secs(5);
    if leg
        .expect(
            &[crate::packets::ids::REQUEST_NETWORK_SETTINGS],
            "RequestNetworkSettings",
        )
        .await
        .is_ok()
    {
        let _ = leg
            .send(&crate::packets::NetworkSettings {
                compression_threshold: 0,
                compression_algorithm: crate::batch::Compression::None.settings_id(),
                ..Default::default()
            })
            .await;
        leg.enc
            .enable_compression(crate::batch::Compression::None, 0);
    }
    leg.disconnect("This proxy is busy: another player is using it.")
        .await;
}

/// JWKS fetcher on the `http` crate: discovery -> issuer -> OpenID configuration -> JWKS.
pub async fn make_verifier(game_version: &str) -> Result<login::TokenVerifier, String> {
    let client = http::Client::new();
    let disc = client
        .send_ok(http::Request::get(login::discovery_url(game_version)))
        .await
        .map_err(|e| format!("discovery: {e}"))?;
    let issuer = login::discovery_issuer(&disc.text()).map_err(|e| e.to_string())?;
    let iss = issuer.clone();
    let fetch: login::JwksFetcher = Arc::new(move || {
        let client = client.clone();
        let iss = iss.clone();
        Box::pin(async move {
            let cfg_url = format!(
                "{}/.well-known/openid-configuration",
                iss.trim_end_matches('/')
            );
            let cfg = client
                .send_ok(http::Request::get(cfg_url))
                .await
                .map_err(|e| format!("openid configuration: {e}"))?;
            let jwks_uri = login::openid_jwks_uri(&cfg.text()).map_err(|e| e.to_string())?;
            let jwks = client
                .send_ok(http::Request::get(jwks_uri))
                .await
                .map_err(|e| format!("jwks: {e}"))?;
            login::Jwks::parse(&jwks.text()).map_err(|e| e.to_string())
        })
    });
    Ok(login::TokenVerifier::new(issuer, fetch))
}

/// Resolve the configured upstream to a NetherNet target and the address string for the
/// client data.
pub async fn resolve_upstream(
    upstream: &UpstreamConfig,
    account: Option<&Arc<auth::bedrock::Account>>,
) -> Result<(nethernet::Target, String), String> {
    match upstream {
        UpstreamConfig::Address(addr) => {
            let sock = lookup(addr).await?;
            Ok((nethernet::Target::Lan(sock), addr.clone()))
        }
        UpstreamConfig::RealmInvite(code) => {
            let account = account.ok_or("Realms need a signed-in account")?;
            // The auth crate retries while the Realm is starting (503 / Retry-After).
            let ep = account
                .realm_join(code)
                .await
                .map_err(|e| format!("Realm join: {e}"))?;
            match ep {
                auth::bedrock::RealmEndpoint::NetherNet {
                    network_id,
                    protocol,
                } => {
                    log::info!("Realm network {network_id} ({protocol})");
                    let id = network_id.clone();
                    Ok((
                        nethernet::Target::Signaled {
                            network_id: id,
                            account: account.clone(),
                        },
                        network_id,
                    ))
                }
                auth::bedrock::RealmEndpoint::Address(up) => {
                    let addr = format!("{}:{}", up.host, up.port);
                    log::warn!(
                        "Realm returned a RakNet address {addr}; trying NetherNet signaling there"
                    );
                    let sock = lookup(&addr).await?;
                    Ok((nethernet::Target::Lan(sock), addr))
                }
            }
        }
    }
}

/// Identity provider domain of a self-signed NetherNet identity (the value the nethernet
/// crate's dialer uses by default; not exported there).
pub const OFFLINE_IDENTITY_DOMAIN: &str = "https://authorization.franchise.minecraft-services.net/";

/// UDP port of NetherNet LAN discovery.
pub const LAN_DISCOVERY_PORT: u16 = 7551;

fn discovery_addr(addr: SocketAddr) -> SocketAddr {
    SocketAddr::new(addr.ip(), LAN_DISCOVERY_PORT)
}

/// Connect to a server by address: HTTP signaling on its port first; when that fails, LAN
/// discovery signaling on the same host (BDS 1.26.61 answers only LAN discovery, UDP 7551).
pub async fn connect_address(
    target: nethernet::Target,
    options: nethernet::ConnectOptions,
) -> io::Result<nethernet::Connection> {
    let nethernet::Target::Lan(addr) = target else {
        return nethernet::Connection::connect_with(target, options).await;
    };
    let http_err = match nethernet::Connection::connect_with(
        nethernet::Target::Lan(addr),
        nethernet::ConnectOptions {
            timeout: options.timeout.min(Duration::from_secs(5)),
            ..options.clone()
        },
    )
    .await
    {
        Ok(c) => {
            log::info!("connected to {addr} with HTTP signaling");
            return Ok(c);
        }
        Err(e) => e,
    };
    let disc = discovery_addr(addr);
    log::debug!("HTTP signaling at {addr} failed ({http_err}); trying LAN discovery at {disc}");
    let found = nethernet::discovery::discover_at(&[disc], Duration::from_millis(800))
        .await
        .unwrap_or_default();
    let network_id = found
        .iter()
        .find(|s| s.addr.ip() == addr.ip())
        .map(|s| s.network_id);
    nethernet::Connection::connect_with(
        nethernet::Target::LanDiscovery {
            addr: disc,
            network_id,
        },
        options,
    )
    .await
    .inspect(|_| {
        log::info!("connected to {addr} with LAN discovery signaling ({disc})");
    })
    .map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("HTTP signaling: {http_err}; LAN discovery signaling: {e}"),
        )
    })
}

/// Status through HTTP signaling, else through LAN discovery on the same host.
pub async fn status_any(
    addr: SocketAddr,
    timeout: Duration,
) -> io::Result<nethernet::Advertisement> {
    let http_err = match nethernet::status(addr, timeout).await {
        Ok(a) => return Ok(a),
        Err(e) => e,
    };
    let found = nethernet::discovery::discover_at(&[discovery_addr(addr)], timeout).await?;
    let Some(d) = found.into_iter().find_map(|s| s.data) else {
        return Err(io::Error::other(format!(
            "HTTP signaling: {http_err}; no LAN discovery answer"
        )));
    };
    Ok(nethernet::Advertisement {
        motd: d.server_name,
        level_name: d.level_name,
        game_mode: match d.game_type {
            0 => "Survival",
            1 => "Creative",
            2 => "Adventure",
            _ => "Survival",
        }
        .into(),
        players: d.player_count.max(0) as u32,
        max_players: d.max_player_count.max(0) as u32,
        protocol_version: d.protocol,
        game_version: d.version,
    })
}

async fn lookup(addr: &str) -> Result<SocketAddr, String> {
    tokio::net::lookup_host(addr)
        .await
        .map_err(|e| format!("resolve {addr}: {e}"))?
        .next()
        .ok_or_else(|| format!("resolve {addr}: no address"))
}

/// Settings that are not part of the per-proxy configuration file entry.
#[derive(Debug, Clone, Default)]
pub struct ProxyOptions {
    /// File holding the listener's persistent NetherNet identity key (P-384 scalar, hex). It
    /// is created (mode 0600) when missing. Clients remember this key (trust on first use), so
    /// a stable key avoids a prompt after every restart. `None`: a fresh key per process.
    pub identity_key_file: Option<PathBuf>,
}

/// Default identity key file used by [`Proxy::start`], relative to the working directory
/// (next to the default `.auth` token cache).
pub const DEFAULT_IDENTITY_KEY_FILE: &str = ".auth/bedrock-nethernet-identity.key";

/// Load the identity key from `path`, creating it when missing.
pub fn load_or_create_identity_key(path: &Path) -> io::Result<KeyPair> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let text = text.trim();
            let bytes: Option<Vec<u8>> = (0..text.len())
                .step_by(2)
                .map(|i| {
                    text.get(i..i + 2)
                        .and_then(|h| u8::from_str_radix(h, 16).ok())
                })
                .collect();
            let bytes = bytes.ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "identity key file is not hex")
            })?;
            KeyPair::from_scalar(&bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let key = KeyPair::generate();
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
                }
            }
            let hex: String = key
                .secret_scalar()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            use std::io::Write;
            opts.open(path)?.write_all(format!("{hex}\n").as_bytes())?;
            log::info!("created NetherNet identity key {}", path.display());
            Ok(key)
        }
        Err(e) => Err(e),
    }
}

/// A running Bedrock proxy.
pub struct Proxy {
    config: Config,
    account: Option<Arc<auth::bedrock::Account>>,
    shared: Arc<Shared>,
    listener: Arc<nethernet::Listener>,
    busy: AtomicBool,
    verifier: OnceCell<Arc<login::TokenVerifier>>,
}

impl Proxy {
    /// Bind the NetherNet listener and start accepting sessions in the background. The
    /// listener identity key persists in [`DEFAULT_IDENTITY_KEY_FILE`].
    pub async fn start(
        config: Config,
        account: Option<Arc<auth::bedrock::Account>>,
    ) -> Result<Arc<Proxy>, Error> {
        Proxy::start_with(
            config,
            account,
            ProxyOptions {
                identity_key_file: Some(PathBuf::from(DEFAULT_IDENTITY_KEY_FILE)),
            },
        )
        .await
    }

    /// [`start`](Proxy::start) with explicit options.
    pub async fn start_with(
        config: Config,
        account: Option<Arc<auth::bedrock::Account>>,
        options: ProxyOptions,
    ) -> Result<Arc<Proxy>, Error> {
        let identity_key = match &options.identity_key_file {
            Some(path) => match load_or_create_identity_key(path) {
                Ok(k) => Some(k.signing.clone()),
                Err(e) => {
                    log::warn!(
                        "NetherNet identity key {}: {e}; using a fresh key",
                        path.display()
                    );
                    None
                }
            },
            None => None,
        };
        let advertisement = nethernet::Advertisement {
            motd: config.name.clone(),
            level_name: "mcbridge".into(),
            game_mode: "Survival".into(),
            players: 0,
            max_players: 1,
            protocol_version: crate::protocol::PROTOCOL_VERSION,
            game_version: crate::protocol::GAME_VERSION.into(),
        };
        let listener = nethernet::Listener::bind(
            config.listen,
            nethernet::ListenConfig {
                advertisement,
                lan_discovery: true,
                max_connections: 4,
                identity_key,
                ..Default::default()
            },
        )
        .await
        .map_err(|e| Error::Io(format!("bind {}: {e}", config.listen)))?;
        let shared = Arc::new(Shared::new());
        shared.snapshot.update(|s| {
            s.server = Some(match &config.upstream {
                UpstreamConfig::Address(a) => a.clone(),
                UpstreamConfig::RealmInvite(_) => "realm".into(),
            })
        });
        shared.set_status(Status::WaitingForClient, Some("listening".into()));
        let proxy = Arc::new(Proxy {
            config,
            account,
            shared,
            listener: Arc::new(listener),
            busy: AtomicBool::new(false),
            verifier: OnceCell::new(),
        });
        tokio::spawn(proxy.clone().accept_loop());
        tokio::spawn(proxy.clone().mirror_status());
        Ok(proxy)
    }

    /// Status of a LAN/dedicated server (`ping`): HTTP signaling status, else LAN discovery.
    pub async fn status_query(
        addr: SocketAddr,
        timeout: Duration,
    ) -> io::Result<nethernet::Advertisement> {
        status_any(addr, timeout).await
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    async fn mirror_status(self: Arc<Self>) {
        match &self.config.upstream {
            UpstreamConfig::Address(addr) => loop {
                match lookup(addr).await {
                    Ok(sock) => match status_any(sock, Duration::from_secs(5)).await {
                        Ok(adv) => self.listener.set_advertisement(adv),
                        Err(e) => log::debug!("status of {addr}: {e}"),
                    },
                    Err(e) => log::debug!("{e}"),
                }
                tokio::time::sleep(STATUS_REFRESH).await;
            },
            UpstreamConfig::RealmInvite(_) => {
                // The auth crate does not map an invite code to a Realm name; with exactly one
                // visible Realm its name is unambiguous.
                let Some(account) = &self.account else { return };
                if let Ok(realms) = account.realms_list().await
                    && let [realm] = realms.as_slice()
                {
                    self.listener.set_advertisement(nethernet::Advertisement {
                        motd: realm.name.clone(),
                        level_name: realm.name.clone(),
                        game_mode: "Survival".into(),
                        players: 0,
                        max_players: 10,
                        protocol_version: crate::protocol::PROTOCOL_VERSION,
                        game_version: crate::protocol::GAME_VERSION.into(),
                    });
                }
            }
        }
    }

    async fn accept_loop(self: Arc<Self>) {
        loop {
            let conn = match self.listener.accept().await {
                Ok(c) => Arc::new(c),
                Err(e) => {
                    log::warn!("bedrock proxy {}: accept: {e}", self.config.name);
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                }
            };
            if self.busy.swap(true, Ordering::SeqCst) {
                tokio::spawn(reject_busy(conn));
                continue;
            }
            let me = self.clone();
            tokio::spawn(async move {
                let reason = me.session(conn).await;
                log::info!("bedrock proxy {}: session ended: {reason}", me.config.name);
                me.shared
                    .reset_session(Status::Disconnected, Some(reason.clone()));
                me.busy.store(false, Ordering::SeqCst);
            });
        }
    }

    async fn session(&self, conn: Arc<nethernet::Connection>) -> String {
        let verifier = if self.config.allow_identities.is_empty() {
            None
        } else {
            match self
                .verifier
                .get_or_try_init(|| async {
                    make_verifier(crate::protocol::GAME_VERSION)
                        .await
                        .map(Arc::new)
                })
                .await
            {
                Ok(v) => Some(v.clone()),
                Err(e) => {
                    log::error!("cannot set up client identity verification: {e}");
                    None
                }
            }
        };
        let online_account = if self.config.offline {
            None
        } else {
            self.account.clone()
        };
        let ctx = SessionContext {
            shared: self.shared.clone(),
            allow_identities: self.config.allow_identities.clone(),
            verifier,
            can_login: self.config.offline || self.account.is_some(),
            step_timeout: session::STEP_TIMEOUT,
        };
        let upstream = self.config.upstream.clone();
        let account = self.account.clone();
        let key = KeyPair::generate();
        let signing = key.signing.clone();
        let session_key = key.clone();
        let connect = async move {
            let (target, address) = resolve_upstream(&upstream, account.as_ref()).await?;
            let online = match &online_account {
                Some(a) => Some(mint_online(a, &session_key).await?),
                None => None,
            };
            // The NetherNet identity is bound to the same key as the Login (servers compare
            // the two to stop replays): the multiplayer token online, self-signed offline.
            let identity = match &online {
                Some(o) => {
                    nethernet::Identity::new(signing, o.token.clone(), o.claims.issuer.clone())
                }
                None => nethernet::Identity::self_signed(signing, OFFLINE_IDENTITY_DOMAIN)
                    .map_err(|e| format!("self-signed NetherNet identity: {e}"))?,
            };
            let identity = Some(identity);
            let conn = connect_address(
                target,
                nethernet::ConnectOptions {
                    timeout: CONNECT_TIMEOUT,
                    identity,
                    require_server_identity: false,
                },
            )
            .await
            .map_err(|e| format!("connect {address}: {e}"))?;
            Ok(Dialed {
                transport: Arc::new(conn),
                address,
                online,
            })
        };
        run_session(&ctx, conn, key, connect).await
    }
}

impl Backend for Proxy {
    fn name(&self) -> &str {
        &self.config.name
    }

    fn edition(&self) -> Edition {
        Edition::Bedrock
    }

    fn snapshot(&self) -> mccore::Snapshot {
        self.shared.full_snapshot()
    }

    fn world(&self) -> Arc<mccore::World> {
        self.shared.world.clone()
    }

    fn events(&self) -> Arc<mccore::EventLog> {
        self.shared.events.clone()
    }

    fn send_chat<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(self.shared.send_chat(text))
    }

    fn run_command<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<CommandResult, Error>> {
        Box::pin(self.shared.run_command(command, timeout))
    }

    fn place_block<'a>(
        &'a self,
        pos: BlockPos,
        block: &'a BlockState,
    ) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(self.shared.place_block(pos, block))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::peek_id;
    use crate::packets::{self, ids};
    use crate::testutil::*;
    use crate::transport::MemTransport;
    use mccore::Event;

    fn ctx(shared: Arc<Shared>) -> SessionContext {
        SessionContext {
            shared,
            allow_identities: vec![],
            verifier: None,
            can_login: true,
            step_timeout: Duration::from_secs(5),
        }
    }

    fn ids_of(b: &crate::batch::Batch) -> Vec<u32> {
        b.iter().map(|p| peek_id(p).unwrap().0).collect()
    }

    /// Our dialer (as the game client) -> run_session -> a fake server speaking the login.
    #[tokio::test]
    async fn chain_through_session() {
        let shared = Arc::new(Shared::new());
        let (game_t, proxy_client_t) = MemTransport::pair();
        let (proxy_up_t, server_t) = MemTransport::pair();
        let proxy_up_t = Arc::new(proxy_up_t);
        let connect = async move {
            Ok(Dialed {
                transport: proxy_up_t,
                address: "bds.test:19132".into(),
                online: None,
            })
        };
        let sh = shared.clone();
        let session = tokio::spawn(async move {
            run_session(
                &ctx(sh),
                Arc::new(proxy_client_t),
                KeyPair::generate(),
                connect,
            )
            .await
        });

        // The fake server: listener-side login (compression none), then the start of the game.
        let server = tokio::spawn(async move {
            let mut leg = Leg::new(Arc::new(server_t), "proxy");
            let policy = ClientPolicy {
                allow_identities: &[],
                verifier: None,
            };
            let login = session::accept_client(&mut leg, &policy).await.unwrap();
            session::finish_client_login(&mut leg).await.unwrap();
            leg.send(&packets::ResourcePacksInfo { raw: vec![7] })
                .await
                .unwrap();
            (leg, login)
        });

        let (key, client) = game_client("Steve");
        let mut game = Leg::new(Arc::new(game_t), "proxy");
        let info = session::dial_upstream(
            &mut game,
            &client,
            &key,
            &offline_auth("Steve"),
            "proxy:19132",
        )
        .await
        .unwrap();
        assert!(info.encrypted);
        assert_eq!(info.compression, crate::batch::Compression::None);
        let (mut server, login) = server.await.unwrap();
        // The server saw the client's client data with the upstream address, the client's
        // offline identity without XUID.
        assert_eq!(login.identity.display_name, "Steve");
        assert_eq!(login.identity.xuid, "");
        assert_eq!(
            login.parsed.client_data_raw["ServerAddress"],
            "bds.test:19132"
        );
        assert_eq!(login.parsed.client_data_raw["DeviceModel"], "Test Device");
        assert_eq!(login.parsed.client_data_raw["DeviceOS"], 7);

        // ResourcePacksInfo relayed raw to the game; ClientCacheStatus relayed raw upstream.
        let b = game.recv_batch().await.unwrap();
        assert_eq!(
            b.get(0).unwrap(),
            pk(&packets::ResourcePacksInfo { raw: vec![7] })
        );
        game.send(&packets::ClientCacheStatus { enabled: false })
            .await
            .unwrap();
        let b = server.recv_batch().await.unwrap();
        assert_eq!(ids_of(&b), vec![ids::CLIENT_CACHE_STATUS]);
        assert_eq!(shared.snapshot.get().status, Status::Connected);
        assert_eq!(shared.snapshot.get().player_name.as_deref(), Some("Steve"));

        // StartGame and a chunk flow to the game and into the model.
        let sg = packets::StartGame {
            entity_unique_id: -3,
            entity_runtime_id: 3,
            player_position: codec_v(0.5, 70.62, 0.5),
            use_block_network_id_hashes: true,
            ..Default::default()
        };
        let chunk = packets::LevelChunk {
            sub_chunk_count: 1,
            raw_payload: uniform_sub_chunk(4, stone_rid()),
            ..Default::default()
        };
        server.send_raw(&[pk(&sg), pk(&chunk)]).await.unwrap();
        let b = game.recv_batch().await.unwrap();
        assert_eq!(b.get(0).unwrap(), pk(&sg));
        assert_eq!(b.get(1).unwrap(), pk(&chunk));
        wait_for(|| {
            shared
                .world
                .block_at(
                    &mccore::Dimension::Overworld,
                    mccore::BlockPos::new(1, 65, 1),
                )
                .is_some()
        })
        .await;

        // run_command goes upstream as CommandRequest and returns the server's output.
        let sh = shared.clone();
        let cmd = tokio::spawn(async move {
            sh.run_command("time query daytime", Duration::from_secs(3))
                .await
        });
        let b = server.recv_batch().await.unwrap();
        assert_eq!(ids_of(&b), vec![ids::COMMAND_REQUEST]);
        let req: packets::CommandRequest = packets::decode_packet(b.get(0).unwrap()).unwrap();
        server
            .send(&packets::CommandOutput {
                origin: req.origin,
                output_type: "alloutput".into(),
                success_count: 1,
                messages: vec![packets::CommandOutputMessage {
                    message: "commands.time.query.daytime".into(),
                    success: true,
                    parameters: vec!["1000".into()],
                }],
                data_set: None,
            })
            .await
            .unwrap();
        let r = cmd.await.unwrap().unwrap();
        assert_eq!(r.success, Some(true));
        assert_eq!(
            r.output,
            vec!["commands.time.query.daytime (1000)".to_string()]
        );
        // The CommandOutput was also relayed to the game client unchanged.
        let b = game.recv_batch().await.unwrap();
        assert_eq!(ids_of(&b), vec![ids::COMMAND_OUTPUT]);

        // The server disconnects: the session ends and reports why.
        server
            .send(&packets::Disconnect {
                message: "Server closed".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        server.transport.close().await;
        let reason = session.await.unwrap();
        assert!(reason.starts_with("upstream"), "{reason}");
        let ev: Vec<Event> = shared
            .events
            .since(0, 1000)
            .into_iter()
            .map(|s| s.event)
            .collect();
        assert!(ev.contains(&Event::Disconnected {
            reason: "Server closed".into()
        }));
    }

    fn codec_v(x: f32, y: f32, z: f32) -> crate::codec::Vec3 {
        crate::codec::Vec3::new(x, y, z)
    }

    async fn wait_for(f: impl Fn() -> bool) {
        for _ in 0..200 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("condition not reached");
    }

    async fn failing_session(
        connect: impl Future<Output = Result<Dialed<MemTransport>, String>> + Send + 'static,
        can_login: bool,
    ) -> (String, session::Result<session::UpstreamInfo>) {
        let shared = Arc::new(Shared::new());
        let (game_t, proxy_client_t) = MemTransport::pair();
        let mut c = ctx(shared);
        c.can_login = can_login;
        let session = tokio::spawn(async move {
            run_session(&c, Arc::new(proxy_client_t), KeyPair::generate(), connect).await
        });
        let (key, client) = game_client("Steve");
        let mut game = Leg::new(Arc::new(game_t), "proxy");
        let r =
            session::dial_upstream(&mut game, &client, &key, &offline_auth("Steve"), "p:1").await;
        (session.await.unwrap(), r)
    }

    #[tokio::test]
    async fn upstream_failures_reach_the_client() {
        let (reason, r) = failing_session(async { Err("no route".to_string()) }, true).await;
        assert!(reason.contains("no route"), "{reason}");
        match r {
            Err(SessionError::Disconnected(m)) => assert!(m.contains("no route"), "{m}"),
            other => panic!("{other:?}"),
        }

        let (reason, r) = failing_session(async { Err("unused".to_string()) }, false).await;
        assert!(reason.contains("no signed-in account"), "{reason}");
        assert!(matches!(r, Err(SessionError::Disconnected(_))));

        // The server refuses the login: its message is shown to the client.
        let (up, server_t) = MemTransport::pair();
        tokio::spawn(async move {
            let mut leg = Leg::new(Arc::new(server_t), "proxy");
            leg.expect(&[ids::REQUEST_NETWORK_SETTINGS], "rns")
                .await
                .unwrap();
            leg.send(&packets::Disconnect {
                message: "You are banned".into(),
                ..Default::default()
            })
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_secs(1)).await;
        });
        let up = Arc::new(up);
        let (reason, r) = failing_session(
            async move {
                Ok(Dialed {
                    transport: up,
                    address: "x:1".into(),
                    online: None,
                })
            },
            true,
        )
        .await;
        assert!(reason.contains("banned"), "{reason}");
        match r {
            Err(SessionError::Disconnected(m)) => assert_eq!(m, "You are banned"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn busy_proxy_rejects_second_client() {
        let (game_t, proxy_t) = MemTransport::pair();
        tokio::spawn(reject_busy(Arc::new(proxy_t)));
        let (key, client) = game_client("Late");
        let mut game = Leg::new(Arc::new(game_t), "proxy");
        let r =
            session::dial_upstream(&mut game, &client, &key, &offline_auth("Late"), "p:1").await;
        match r {
            Err(SessionError::Disconnected(m)) => assert!(m.contains("busy"), "{m}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn identity_key_persists() {
        let dir = std::env::temp_dir().join(format!("mcbridge-key-{}", uuid::Uuid::new_v4()));
        let path = dir.join("sub").join("id.key");
        let a = load_or_create_identity_key(&path).unwrap();
        let b = load_or_create_identity_key(&path).unwrap();
        assert_eq!(a.public_der(), b.public_der());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(&path, "zz").unwrap();
        assert!(load_or_create_identity_key(&path).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_json() {
        assert_eq!(
            parse_chain(r#"{"chain":["a","b"]}"#),
            Some(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(parse_chain(r#"{"chain":[]}"#), None);
        assert_eq!(parse_chain("nope"), None);
    }
}
