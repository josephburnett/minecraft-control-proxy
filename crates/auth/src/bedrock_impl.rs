//! Bedrock account: Live -> SISU (device, title, user tokens) -> XSTS per relying party ->
//! PlayFab -> minecraft-services session token -> multiplayer token for a P-384 key, plus the
//! legacy Mojang chain and the Bedrock Realms API.
//!
//! Ported from gophertunnel v1.63.0 (`minecraft/dial.go`, `minecraft/service`,
//! `minecraft/realms`, `minecraft/auth/minecraft.go`), go-playfab v2.0.2, and cross-checked
//! against cinnabar-mc/bedrock-services (dev, 2026-10-31) for the headers and device fields
//! the current client sends.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::live::{self, LiveToken};
use crate::util::{
    identity_from_xuid, now_unix, parse_rfc3339, random_uuid, read_cache, write_cache,
};
use crate::xbox::{self, DeviceState};
use crate::{CacheDir, Config, Error, Prompt, RealmInfo, Upstream, jwt, status_error};

/// User-Agent of libHttpClient, which the game uses for minecraft-services calls.
pub const SERVICES_USER_AGENT: &str = "libhttpclient/1.0.0.0";
/// Relying party for the Bedrock Realms API.
pub const REALMS_RP: &str = "https://pocket.realms.minecraft.net/";
/// Relying party for `multiplayer.minecraft.net` (legacy chain) when NSAL has no entry.
pub const MULTIPLAYER_RP: &str = "https://multiplayer.minecraft.net/";
/// Relying party for PlayFab title 20CA2 when NSAL has no entry (go-xsapi tests use the same).
pub const PLAYFAB_RP: &str = "https://b980a380.minecraft.playfabapi.com/";
/// PlayFab title of retail Bedrock, if discovery does not say otherwise.
pub const PLAYFAB_TITLE: &str = "20CA2";
/// `x-clientplatform` sent to Realms (cinnabar).
pub const REALMS_CLIENT_PLATFORM: &str = "Android";
/// PlayFab login results are reused for 24h minus 15min (go-playfab `loginExpiration`).
const PLAYFAB_REUSE: i64 = 24 * 3600 - 15 * 60;
const REALMS_DEFAULT_RETRY: Duration = Duration::from_secs(3);

/// Identity presented to Bedrock servers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub xuid: String,
    pub display_name: String,
    /// UUID string the identity token carries.
    pub identity: String,
}

/// Where a Realms join points.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RealmEndpoint {
    /// `networkProtocol` `DEFAULT` (or absent): a RakNet `host:port`.
    Address(Upstream),
    /// `NETHERNET` / `NETHERNET_JSONRPC`: connect through the Xbox Live signaling service to
    /// this network id (an opaque string; may be decimal or UUID-shaped).
    NetherNet {
        network_id: String,
        protocol: String,
    },
}

/// Claims of a multiplayer token (the `Token` field of the Login connection request), as
/// gophertunnel `login.tokenClaims` reads them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiplayerClaims {
    /// `xid`
    pub xuid: String,
    /// `xname`
    pub display_name: String,
    /// `leguuid` when present, otherwise derived from the XUID like servers do.
    pub identity: String,
    /// `cpk`: base64 SPKI DER of the session's P-384 public key.
    pub client_public_key: String,
    /// `mid`: PlayFab master player id.
    pub playfab_id: String,
    /// `tid`: PlayFab title id (`20CA2`).
    pub playfab_title_id: String,
    /// `ipt`: identity provider type (`PlayFab`).
    pub identity_provider: String,
    pub issuer: String,
    pub audience: String,
    /// Unix seconds.
    pub expires_at: i64,
    pub not_before: i64,
}

/// Read the claims of a multiplayer token without verifying it.
pub fn parse_multiplayer_token(token: &str) -> Result<MultiplayerClaims, Error> {
    let c: Value = jwt::decode_claims(token)?;
    let s = |k: &str| {
        c.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let n = |k: &str| c.get(k).and_then(Value::as_i64).unwrap_or_default();
    let audience = match c.get("aud") {
        Some(Value::Array(a)) => a
            .first()
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        Some(Value::String(a)) => a.clone(),
        _ => String::new(),
    };
    let xuid = s("xid");
    let identity = match s("leguuid") {
        id if !id.is_empty() => id,
        _ if !xuid.is_empty() => identity_from_xuid(&xuid),
        _ => String::new(),
    };
    Ok(MultiplayerClaims {
        display_name: s("xname"),
        identity,
        client_public_key: s("cpk"),
        playfab_id: s("mid"),
        playfab_title_id: s("tid"),
        identity_provider: s("ipt"),
        issuer: s("iss"),
        audience,
        expires_at: n("exp"),
        not_before: n("nbf"),
        xuid,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheFile {
    live: LiveToken,
    #[serde(default)]
    device: Option<DeviceState>,
    /// Persistent device id reported to minecraft-services (`device.id`).
    #[serde(default)]
    minecraft_device_id: Option<String>,
}

#[derive(Debug, Clone)]
struct Discovery {
    auth_service: String,
    playfab_title: String,
    realms: Option<String>,
    /// Raw `serviceEnvironments` object.
    environments: Value,
}

#[derive(Debug, Clone)]
struct PlayFab {
    ticket: String,
    obtained: i64,
}

#[derive(Debug, Clone)]
struct ServiceToken {
    /// `MCToken eyJ...`
    header: String,
    valid_until: i64,
}

struct State {
    live: LiveToken,
    xbox: xbox::Session,
    minecraft_device_id: String,
    session_id: String,
    discovery: Option<Discovery>,
    playfab: Option<PlayFab>,
    service: Option<ServiceToken>,
    realms_version: Option<String>,
}

pub struct Account {
    cfg: Config,
    cache_path: PathBuf,
    identity: Identity,
    state: tokio::sync::Mutex<State>,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("bedrock::Account")
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}

impl Account {
    /// Load from cache, refreshing silently; otherwise run the device-code flow via `prompt`.
    pub async fn login(cache: &CacheDir, prompt: Option<Prompt>) -> Result<Account, Error> {
        Account::login_with(cache, prompt, Config::default()).await
    }

    /// [`login`](Account::login) with explicit client ids, versions and URLs.
    pub async fn login_with(
        cache: &CacheDir,
        prompt: Option<Prompt>,
        cfg: Config,
    ) -> Result<Account, Error> {
        let cache_path = cache.file("bedrock");
        let cached: Option<CacheFile> = read_cache(&cache_path)?;
        let (cached_live, device, mcid) = match cached {
            Some(c) => (Some(c.live), c.device, c.minecraft_device_id),
            None => (None, None, None),
        };
        let live = live::obtain(&cfg, &cfg.bedrock_client_id, cached_live, prompt.as_ref()).await?;
        let mut xbox = xbox::Session::new(&cfg.bedrock_client_id, device)?;
        let minecraft_device_id = match mcid {
            Some(id) => id,
            None => random_uuid()?,
        };
        // Persist the Live token before anything else can fail: the refresh token may have
        // rotated.
        let mut file = CacheFile {
            live: live.clone(),
            device: Some(xbox.device_state()),
            minecraft_device_id: Some(minecraft_device_id.clone()),
        };
        write_cache(&cache_path, &file)?;

        let sisu = xbox.sisu(&cfg, &live.access_token).await?;
        file.device = Some(xbox.device_state());
        write_cache(&cache_path, &file)?;

        let xuid = sisu
            .authorization
            .xuid()
            .ok_or_else(|| Error::Protocol("Xbox authorization token has no XUID".into()))?
            .to_string();
        let display_name = sisu
            .authorization
            .gamertag()
            .unwrap_or_default()
            .to_string();
        let identity = Identity {
            identity: identity_from_xuid(&xuid),
            xuid,
            display_name,
        };
        log::info!(
            "bedrock: signed in as {} ({})",
            identity.display_name,
            identity.xuid
        );
        Ok(Account {
            cache_path,
            identity,
            state: tokio::sync::Mutex::new(State {
                live,
                xbox,
                minecraft_device_id,
                session_id: random_uuid()?,
                discovery: None,
                playfab: None,
                service: None,
                realms_version: None,
            }),
            cfg,
        })
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Multiplayer token bound to the DER/SEC1 encoded P-384 public key of a session.
    ///
    /// `POST <auth serviceUri>/api/v1.0/multiplayer/session/start` with
    /// `{"publicKey": base64(SPKI DER)}`; the key becomes the token's `cpk` claim.
    pub async fn multiplayer_token(&self, public_key_der: &[u8]) -> Result<String, Error> {
        let spki = jwt::p384_spki_der(&jwt::parse_p384_public_key(public_key_der)?);
        let mut st = self.state.lock().await;
        let mut retried = false;
        loop {
            let service = self.service_token(&mut st).await?;
            let disc = self.discovery(&mut st).await?;
            let url = format!(
                "{}/api/v1.0/multiplayer/session/start",
                disc.auth_service.trim_end_matches('/')
            );
            let req = http::Request::post(url)
                .header("Accept", "application/json")
                .header("User-Agent", SERVICES_USER_AGENT)
                .header("session-id", st.session_id.clone())
                .header("Authorization", service.header.clone())
                .json(&json!({ "publicKey": jwt::b64_encode(&spki) }));
            let resp = self.cfg.http.send(req).await?;
            if resp.status == 401 && !retried {
                // The service token was rejected: drop it (and the PlayFab ticket) once.
                st.service = None;
                st.playfab = None;
                retried = true;
                continue;
            }
            if !resp.is_success() {
                return Err(status_error("mint multiplayer token", &resp));
            }
            let v: Value = resp.json()?;
            let token = v["result"]["signedToken"].as_str().unwrap_or_default();
            if token.is_empty() {
                return Err(Error::Protocol(
                    "multiplayer token response without signedToken".into(),
                ));
            }
            let claims = parse_multiplayer_token(token)?;
            if claims.client_public_key != jwt::b64_encode(&spki) {
                log::warn!("multiplayer token cpk does not match the session key");
            }
            return Ok(token.to_string());
        }
    }

    /// Legacy Mojang-signed chain (`{"chain":[...]}`) for the session key. gophertunnel still
    /// sends it in the Login `Certificate` next to the multiplayer token, and reads
    /// `extraData` (XUID, identity, displayName) from its last JWT.
    ///
    /// `POST https://multiplayer.minecraft.net/authentication` with
    /// `{"identityPublicKey": base64(SPKI DER)}`, `User-Agent: MCPE/Android`,
    /// `Client-Version`, XSTS for `https://multiplayer.minecraft.net/`, no `Signature`.
    pub async fn minecraft_chain(&self, public_key_der: &[u8]) -> Result<String, Error> {
        let spki = jwt::p384_spki_der(&jwt::parse_p384_public_key(public_key_der)?);
        let mut st = self.state.lock().await;
        let access = self.live_access(&mut st).await?;
        let url = self.cfg.minecraft_chain_url.clone();
        let rp = st
            .xbox
            .relying_party_for(&self.cfg, &access, &url, MULTIPLAYER_RP)
            .await?;
        let xsts = st.xbox.xsts(&self.cfg, &access, &rp).await?;
        let req = http::Request::post(url)
            .header("User-Agent", "MCPE/Android")
            .header("Client-Version", self.cfg.bedrock_game_version.clone())
            .header("Authorization", xsts.header()?)
            .json(&json!({ "identityPublicKey": jwt::b64_encode(&spki) }));
        let resp = self.cfg.http.send(req).await?;
        if !resp.is_success() {
            return Err(status_error("request Minecraft chain", &resp));
        }
        let v: Value = resp.json()?;
        if !v.get("chain").is_some_and(Value::is_array) {
            return Err(Error::Protocol(
                "Minecraft chain response without chain".into(),
            ));
        }
        Ok(resp.text())
    }

    /// Resolve a Realm by invite code and join it, returning its RakNet address.
    ///
    /// Realms that assign a NetherNet network (all of them since Bedrock 26.60) yield an error
    /// here; use [`realm_join`](Account::realm_join) to get the network id.
    pub async fn realm_address(&self, invite_code: &str) -> Result<Upstream, Error> {
        match self.realm_join(invite_code).await? {
            RealmEndpoint::Address(up) => Ok(up),
            RealmEndpoint::NetherNet {
                network_id,
                protocol,
            } => Err(Error::Protocol(format!(
                "Realm assigned NetherNet network {network_id:?} ({protocol}); use realm_join for NetherNet"
            ))),
        }
    }

    /// Resolve a Realm by invite code (`GET /worlds/v1/link/<code>`) and join it
    /// (`POST /worlds/<id>/join`), waiting while it starts (503 / 277 with `Retry-After`).
    pub async fn realm_join(&self, invite_code: &str) -> Result<RealmEndpoint, Error> {
        let code = invite_code.trim();
        if code.is_empty()
            || !code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(Error::Protocol(format!(
                "bad Realm invite code {invite_code:?}"
            )));
        }
        let mut st = self.state.lock().await;
        let resp = self
            .realms_request(&mut st, "GET", &format!("/worlds/v1/link/{code}"), None)
            .await?;
        let realm: Value = realms_ok("look up Realm invite", &resp)?.json()?;
        let id = realm["id"]
            .as_i64()
            .ok_or_else(|| Error::Protocol("Realm lookup response without id".into()))?;
        log::info!(
            "bedrock realm {id}: {:?}",
            realm["name"].as_str().unwrap_or_default()
        );
        self.join_realm_id(&mut st, id).await
    }

    /// Join a Realm by id (as listed by [`realms_list`](Account::realms_list)).
    pub async fn realm_join_id(&self, realm_id: i64) -> Result<RealmEndpoint, Error> {
        let mut st = self.state.lock().await;
        self.join_realm_id(&mut st, realm_id).await
    }

    async fn join_realm_id(&self, st: &mut State, id: i64) -> Result<RealmEndpoint, Error> {
        let deadline = tokio::time::Instant::now() + self.cfg.realm_join_deadline;
        let body = serde_json::to_vec(&json!({"joinIntention": "VANILLA", "pingRegions": []}))
            .expect("static JSON");
        // Current clients (and cinnabar, Oct 2026) join with POST and a join intention; gophertunnel
        // 1.63 still uses GET. Try POST first and fall back to GET if the service rejects the method.
        let mut use_post = true;
        loop {
            let path = format!("/worlds/{id}/join");
            let mut resp = if use_post {
                self.realms_request(st, "POST", &path, Some(body.clone()))
                    .await?
            } else {
                self.realms_request(st, "GET", &path, None).await?
            };
            if use_post && matches!(resp.status, 404 | 405) {
                log::info!(
                    "bedrock realm join: POST rejected ({}), retrying with GET",
                    resp.status
                );
                use_post = false;
                resp = self.realms_request(st, "GET", &path, None).await?;
            }
            if matches!(resp.status, 503 | 277) {
                let wait = retry_after(&resp).unwrap_or(REALMS_DEFAULT_RETRY);
                if tokio::time::Instant::now() + wait > deadline {
                    return Err(Error::Http(format!("Realm {id} did not start in time")));
                }
                log::info!("bedrock realm {id} is starting; retrying in {wait:?}");
                tokio::time::sleep(wait).await;
                continue;
            }
            let v: Value = realms_ok("join Realm", &resp)?.json()?;
            return realm_endpoint(&v);
        }
    }

    /// minecraft-services authorization header (`MCToken eyJ...`), renewed when it expires.
    /// The Xbox Live signaling WebSocket for NetherNet authenticates with it.
    pub async fn services_token(&self) -> Result<String, Error> {
        let mut st = self.state.lock().await;
        Ok(self.service_token(&mut st).await?.header)
    }

    /// Drop a services token the caller saw rejected (HTTP 401) so the next call mints a new one.
    pub async fn reject_services_token(&self, header: &str) {
        let mut st = self.state.lock().await;
        if st.service.as_ref().is_some_and(|t| t.header == header) {
            st.service = None;
        }
    }

    /// `serviceUri` of a minecraft-services discovery environment (`prod`), e.g. `"signaling"`,
    /// `"signaling-afd"`, `"auth"`, `"realms_frontend_bedrock_legacy"`.
    pub async fn discovery_service_uri(&self, service: &str) -> Result<Option<String>, Error> {
        let mut st = self.state.lock().await;
        let d = self.discovery(&mut st).await?;
        Ok(d.environments[service]["prod"]["serviceUri"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned))
    }

    /// Realms this account can see: `GET /worlds`.
    pub async fn realms_list(&self) -> Result<Vec<RealmInfo>, Error> {
        let mut st = self.state.lock().await;
        let resp = self.realms_request(&mut st, "GET", "/worlds", None).await?;
        let v: Value = realms_ok("list Realms", &resp)?.json()?;
        Ok(parse_realm_list(&v))
    }

    // ---- internals -------------------------------------------------------------------------

    async fn live_access(&self, st: &mut State) -> Result<String, Error> {
        if !st.live.valid() {
            st.live = live::refresh(&self.cfg, &st.live).await?;
            let file = CacheFile {
                live: st.live.clone(),
                device: Some(st.xbox.device_state()),
                minecraft_device_id: Some(st.minecraft_device_id.clone()),
            };
            if let Err(e) = write_cache(&self.cache_path, &file) {
                log::warn!("could not persist refreshed bedrock token: {e}");
            }
        }
        Ok(st.live.access_token.clone())
    }

    async fn discovery(&self, st: &mut State) -> Result<Discovery, Error> {
        if let Some(d) = &st.discovery {
            return Ok(d.clone());
        }
        let url = format!(
            "{}/api/v1.0/discovery/MinecraftPE/builds/{}",
            self.cfg.discovery_base.trim_end_matches('/'),
            self.cfg.bedrock_game_version
        );
        let req = http::Request::get(url)
            .header("Content-Type", "application/json")
            .header("User-Agent", SERVICES_USER_AGENT);
        let resp = self.cfg.http.send(req).await?;
        if !resp.is_success() {
            return Err(status_error("minecraft-services discovery", &resp));
        }
        let v: Value = resp.json()?;
        let envs = &v["result"]["serviceEnvironments"];
        let auth = &envs["auth"]["prod"];
        let auth_service = auth["serviceUri"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Protocol("discovery without auth serviceUri".into()))?
            .to_string();
        let playfab_title = auth["playfabTitleId"]
            .as_str()
            .or(auth["playFabTitleId"].as_str())
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .unwrap_or(PLAYFAB_TITLE)
            .to_string();
        let realms = envs["realms_frontend_bedrock_legacy"]["prod"]["serviceUri"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let d = Discovery {
            auth_service,
            playfab_title,
            realms,
            environments: envs.clone(),
        };
        st.discovery = Some(d.clone());
        Ok(d)
    }

    /// PlayFab `LoginWithXbox` session ticket, reused for up to 24h.
    async fn playfab_ticket(&self, st: &mut State) -> Result<String, Error> {
        if let Some(p) = st
            .playfab
            .as_ref()
            .filter(|p| now_unix() < p.obtained + PLAYFAB_REUSE)
        {
            return Ok(p.ticket.clone());
        }
        let disc = self.discovery(st).await?;
        let base = match &self.cfg.playfab_base {
            Some(b) => b.trim_end_matches('/').to_string(),
            None => format!(
                "https://{}.playfabapi.com",
                disc.playfab_title.to_ascii_lowercase()
            ),
        };
        let url = format!("{base}/Client/LoginWithXbox");
        let access = self.live_access(st).await?;
        let rp = st
            .xbox
            .relying_party_for(&self.cfg, &access, &url, PLAYFAB_RP)
            .await?;
        let xsts = st.xbox.xsts(&self.cfg, &access, &rp).await?;
        let req = http::Request::post(url)
            .header("Accept-Language", "en-US, en")
            .json(&json!({
                "TitleId": disc.playfab_title,
                "CreateAccount": true,
                "XboxToken": xsts.header()?,
            }));
        let resp = self.cfg.http.send(req).await?;
        if !resp.is_success() {
            return Err(status_error("PlayFab LoginWithXbox", &resp));
        }
        let v: Value = resp.json()?;
        let ticket = v["data"]["SessionTicket"].as_str().unwrap_or_default();
        if ticket.is_empty()
            || v["data"]["PlayFabId"]
                .as_str()
                .unwrap_or_default()
                .is_empty()
        {
            return Err(Error::Protocol(
                "PlayFab login result without SessionTicket/PlayFabId".into(),
            ));
        }
        st.playfab = Some(PlayFab {
            ticket: ticket.to_string(),
            obtained: now_unix(),
        });
        Ok(ticket.to_string())
    }

    /// minecraft-services session token (`MCToken ...`) via `POST /api/v1.0/session/start`.
    async fn service_token(&self, st: &mut State) -> Result<ServiceToken, Error> {
        if let Some(t) = st
            .service
            .as_ref()
            .filter(|t| t.valid_until - 60 > now_unix())
        {
            return Ok(t.clone());
        }
        let ticket = self.playfab_ticket(st).await?;
        let disc = self.discovery(st).await?;
        let body = json!({
            "device": {
                "applicationType": "MinecraftPE",
                "capabilities": [],
                "gameVersion": self.cfg.bedrock_game_version,
                "id": st.minecraft_device_id,
                "memory": (16u64 << 30).to_string(),
                "hardwareMemoryTier": 5,
                "networkProtocolVersion": self.cfg.bedrock_protocol,
                "platform": "Windows10",
                "playFabTitleId": disc.playfab_title,
                "storePlatform": "uwp.store",
                "type": "Windows10",
            },
            "user": {
                "language": "en",
                "languageCode": "en-US",
                "regionCode": "US",
                "token": ticket,
                "tokenType": "PlayFab",
            },
        });
        let url = format!(
            "{}/api/v1.0/session/start",
            disc.auth_service.trim_end_matches('/')
        );
        let req = http::Request::post(url)
            .header("Accept", "application/json")
            .header("User-Agent", SERVICES_USER_AGENT)
            .header("session-id", st.session_id.clone())
            .json(&body);
        let resp = self.cfg.http.send(req).await?;
        if resp.status == 401 {
            st.playfab = None;
        }
        if !resp.is_success() {
            return Err(status_error("minecraft-services session start", &resp));
        }
        let v: Value = resp.json()?;
        let header = v["result"]["authorizationHeader"]
            .as_str()
            .unwrap_or_default();
        if !header.starts_with("MCToken ") {
            return Err(Error::Protocol(
                "session start result without MCToken authorizationHeader".into(),
            ));
        }
        let valid_until = v["result"]["validUntil"]
            .as_str()
            .and_then(parse_rfc3339)
            .ok_or_else(|| Error::Protocol("session start result without validUntil".into()))?;
        let t = ServiceToken {
            header: header.to_string(),
            valid_until,
        };
        st.service = Some(t.clone());
        Ok(t)
    }

    async fn realms_base(&self, st: &mut State) -> String {
        match self.discovery(st).await {
            Ok(Discovery {
                realms: Some(r), ..
            }) => r.trim_end_matches('/').to_string(),
            Ok(_) => self
                .cfg
                .bedrock_realms_fallback
                .trim_end_matches('/')
                .to_string(),
            Err(e) => {
                log::warn!("discovery failed ({e}); using the default Realms URL");
                self.cfg
                    .bedrock_realms_fallback
                    .trim_end_matches('/')
                    .to_string()
            }
        }
    }

    async fn realms_send(
        &self,
        st: &mut State,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        version: &str,
    ) -> Result<http::Response, Error> {
        let base = self.realms_base(st).await;
        let access = self.live_access(st).await?;
        let xsts = st.xbox.xsts(&self.cfg, &access, REALMS_RP).await?;
        let mut req = http::Request::get(format!("{base}{path}"))
            .header("User-Agent", SERVICES_USER_AGENT)
            .header("Authorization", xsts.header()?)
            .header("Client-Version", version)
            .header("x-clientplatform", REALMS_CLIENT_PLATFORM)
            .header(
                "x-networkprotocolversion",
                self.cfg.bedrock_protocol.to_string(),
            );
        req.method = method.to_string();
        if let Some(b) = body {
            req = req.header("Content-Type", "application/json").body(b);
        }
        Ok(self.cfg.http.send(req).await?)
    }

    /// Realms request with gophertunnel's `Client-Version` negotiation: on
    /// `400 {"reason":"unknown_client_version"}` walk the patch version down via
    /// `GET /mco/client/compatible` and retry with the first `COMPATIBLE` one.
    async fn realms_request(
        &self,
        st: &mut State,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<http::Response, Error> {
        let sent = st
            .realms_version
            .clone()
            .unwrap_or_else(|| self.cfg.bedrock_game_version.clone());
        let resp = self
            .realms_send(st, method, path, body.clone(), &sent)
            .await?;
        if !unknown_client_version(&resp) {
            return Ok(resp);
        }
        for candidate in version_candidates(&self.cfg.bedrock_game_version) {
            if candidate == sent {
                continue;
            }
            let c = self
                .realms_send(st, "GET", "/mco/client/compatible", None, &candidate)
                .await?;
            if c.status == 200 && c.text().trim().eq_ignore_ascii_case("COMPATIBLE") {
                st.realms_version = Some(candidate.clone());
                return self.realms_send(st, method, path, body, &candidate).await;
            }
            if c.status != 200 && !unknown_client_version(&c) {
                break;
            }
        }
        Ok(resp)
    }
}

fn unknown_client_version(resp: &http::Response) -> bool {
    resp.status == 400
        && resp
            .json::<Value>()
            .is_ok_and(|v| v["reason"] == "unknown_client_version")
}

/// `1.26.60` -> `1.26.60, 1.26.59, ...` (at most 25, gophertunnel `versionCandidates`).
fn version_candidates(version: &str) -> Vec<String> {
    let parts: Vec<u32> = version
        .split('.')
        .take(3)
        .filter_map(|p| p.parse().ok())
        .collect();
    match parts[..] {
        [major, minor, patch] => (0..=patch.min(24))
            .map(|i| format!("{major}.{minor}.{}", patch - i))
            .collect(),
        _ => vec![version.to_string()],
    }
}

fn retry_after(resp: &http::Response) -> Option<Duration> {
    resp.header("retry-after")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| Duration::from_secs(s.min(60)))
}

fn realms_ok<'a>(what: &str, resp: &'a http::Response) -> Result<&'a http::Response, Error> {
    match resp.status {
        200..=299 => Ok(resp),
        403 => Err(Error::Denied(format!(
            "{what}: this account is not a member of the Realm"
        ))),
        404 => Err(Error::Protocol(format!("{what}: Realm not found"))),
        _ => Err(status_error(what, resp)),
    }
}

/// Interpret a Realms join response.
fn realm_endpoint(v: &Value) -> Result<RealmEndpoint, Error> {
    let address = v["address"].as_str().unwrap_or_default().trim();
    let protocol = v["networkProtocol"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    match protocol.as_str() {
        "" | "DEFAULT" | "RAKNET" => Upstream::parse(address, 19132).map(RealmEndpoint::Address),
        p if p.starts_with("NETHERNET") => {
            if address.is_empty() {
                return Err(Error::Protocol(
                    "Realm join response without a NetherNet network id".into(),
                ));
            }
            Ok(RealmEndpoint::NetherNet {
                network_id: address.to_string(),
                protocol,
            })
        }
        other => Err(Error::Protocol(format!(
            "Realm uses unknown network protocol {other} (address {address:?})"
        ))),
    }
}

pub(crate) fn parse_realm_list(v: &Value) -> Vec<RealmInfo> {
    v["servers"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    let owner = r["owner"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .or(r["ownerUUID"].as_str());
                    Some(RealmInfo {
                        id: r["id"].as_i64()?,
                        name: r["name"].as_str().unwrap_or_default().to_string(),
                        owner: owner.unwrap_or_default().to_string(),
                        state: r["state"].as_str().unwrap_or_default().to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn candidates() {
        assert_eq!(version_candidates("1.26.2"), ["1.26.2", "1.26.1", "1.26.0"]);
        assert_eq!(version_candidates("1.26.60").len(), 25);
        assert_eq!(version_candidates("weird"), ["weird"]);
    }

    #[test]
    fn endpoint_from_join() {
        let ok = realm_endpoint(&json!({"address": "1.2.3.4:19133", "networkProtocol": "DEFAULT"}))
            .unwrap();
        assert_eq!(
            ok,
            RealmEndpoint::Address(Upstream {
                host: "1.2.3.4".into(),
                port: 19133
            })
        );
        let ok = realm_endpoint(&json!({"address": "realm.example:19132"})).unwrap();
        assert!(
            matches!(ok, RealmEndpoint::Address(Upstream { ref host, .. }) if host == "realm.example")
        );
        let nn = realm_endpoint(
            &json!({"address": " e7032735-bd67 ", "networkProtocol": "nethernet_jsonrpc"}),
        )
        .unwrap();
        assert_eq!(
            nn,
            RealmEndpoint::NetherNet {
                network_id: "e7032735-bd67".into(),
                protocol: "NETHERNET_JSONRPC".into()
            }
        );
        assert!(realm_endpoint(&json!({"address": "", "networkProtocol": "NETHERNET"})).is_err());
        assert!(realm_endpoint(&json!({"address": "x", "networkProtocol": "FUTURE"})).is_err());
    }
}
