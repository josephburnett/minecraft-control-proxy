//! Authentication and account services. Implemented by the auth agent.
//!
//! Layers:
//! - `live`: Microsoft Live device-code OAuth with per-edition client ids, refresh, JSON cache.
//! - `xbox`: XBL user token, XSTS tokens per relying party, device/title (SISU) flow for Bedrock.
//! - `bedrock`: multiplayer token for a P-384 public key (PlayFab -> minecraft-services),
//!   Bedrock Realms API (realm by invite, join address).
//! - `java`: minecraftservices `login_with_xbox`, profile, player certificates, session server
//!   `join`/`hasJoined`, Java Realms API.
//!
//! The exact endpoints, headers, bodies and token claims are documented in `README.md`.

use std::path::PathBuf;
use std::time::Duration;

pub mod jwt;
pub mod live;
mod util;
pub mod xbox;

mod bedrock_impl;
mod java_impl;

pub use util::identity_from_xuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Http(String),
    /// User must complete the device-code flow; `message` is what to show them.
    InteractionRequired {
        verification_uri: String,
        user_code: String,
        message: String,
    },
    Denied(String),
    Protocol(String),
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Http(s) => write!(f, "http: {s}"),
            Error::InteractionRequired { message, .. } => write!(f, "{message}"),
            Error::Denied(s) => write!(f, "denied: {s}"),
            Error::Protocol(s) => write!(f, "protocol: {s}"),
            Error::Io(s) => write!(f, "io: {s}"),
        }
    }
}
impl std::error::Error for Error {}

impl From<http::Error> for Error {
    fn from(e: http::Error) -> Self {
        Error::Http(e.to_string())
    }
}

/// Where cached tokens live (one JSON file per edition, mode 0600).
#[derive(Debug, Clone)]
pub struct CacheDir(pub PathBuf);

impl CacheDir {
    /// Cache file for one edition (`bedrock.json`, `java.json`).
    pub fn file(&self, edition: &str) -> PathBuf {
        self.0.join(format!("{edition}.json"))
    }
}

/// Upstream address resolved for a game session.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Upstream {
    pub host: String,
    pub port: u16,
}

impl Upstream {
    /// Parse `host:port` / `[v6]:port` as returned by the Realms join endpoints.
    pub fn parse(address: &str, default_port: u16) -> Result<Upstream, Error> {
        let address = address.trim();
        let bad = || Error::Protocol(format!("unparseable server address {address:?}"));
        if address.is_empty() {
            return Err(bad());
        }
        if let Some(rest) = address.strip_prefix('[') {
            let (host, after) = rest.split_once(']').ok_or_else(bad)?;
            let port = match after.strip_prefix(':') {
                Some(p) => p.parse().map_err(|_| bad())?,
                None if after.is_empty() => default_port,
                None => return Err(bad()),
            };
            return Ok(Upstream {
                host: host.to_string(),
                port,
            });
        }
        match address.rsplit_once(':') {
            // More than one colon without brackets: a bare IPv6 literal.
            Some((h, _)) if h.contains(':') => Ok(Upstream {
                host: address.to_string(),
                port: default_port,
            }),
            Some((h, p)) if !h.is_empty() => Ok(Upstream {
                host: h.to_string(),
                port: p.parse().map_err(|_| bad())?,
            }),
            Some(_) => Err(bad()),
            None => Ok(Upstream {
                host: address.to_string(),
                port: default_port,
            }),
        }
    }
}

/// One Realm as listed by `realms_list()` (for `mcbridge realms <edition>`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RealmInfo {
    pub id: i64,
    pub name: String,
    /// Owner name (Java) or owner XUID (Bedrock, whose API leaves the name empty).
    pub owner: String,
    /// `OPEN`, `CLOSED`, `UNINITIALIZED`, ...
    pub state: String,
}

/// Progress callback for interactive sign-in: called with the verification URL and code.
pub type Prompt = Box<dyn Fn(&str, &str) + Send + Sync>;

/// Client ids, versions and service URLs. `Config::default()` is production; tests point the
/// URLs at a local server.
#[derive(Debug, Clone)]
pub struct Config {
    pub http: http::Client,
    /// Microsoft Live OAuth client id for Bedrock: Minecraft for Android, as in gophertunnel
    /// `auth.AndroidConfig`.
    pub bedrock_client_id: String,
    /// Microsoft Live OAuth client id for Java. See README ("Java client id").
    pub java_client_id: String,
    /// Game version sent as `Client-Version` / `gameVersion` (gophertunnel 1.63.0).
    pub bedrock_game_version: String,
    /// Network protocol number (`x-networkprotocolversion`, `networkProtocolVersion`).
    pub bedrock_protocol: u32,
    /// Java client version for the Realms `version=` cookie.
    pub java_client_version: String,
    /// How long `realm_address` keeps retrying while a Realm starts (503).
    pub realm_join_deadline: Duration,

    pub live_device_code_url: String,
    pub live_token_url: String,
    pub xbl_user_authenticate_url: String,
    pub device_authenticate_url: String,
    pub sisu_authorize_url: String,
    pub xsts_authorize_url: String,
    pub nsal_default_url: String,
    pub nsal_current_url: String,
    pub discovery_base: String,
    /// Replaces `https://<titleid>.playfabapi.com` (tests only).
    pub playfab_base: Option<String>,
    pub minecraft_chain_url: String,
    /// Used when discovery has no `realms_frontend_bedrock_legacy` entry.
    pub bedrock_realms_fallback: String,
    pub minecraft_services_base: String,
    pub session_server_base: String,
    pub java_realms_base: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            http: http::Client::new(),
            bedrock_client_id: live::BEDROCK_CLIENT_ID.into(),
            java_client_id: live::JAVA_CLIENT_ID.into(),
            bedrock_game_version: "1.26.60".into(),
            bedrock_protocol: 2225,
            java_client_version: "26.3".into(),
            realm_join_deadline: Duration::from_secs(180),
            live_device_code_url: "https://login.live.com/oauth20_connect.srf".into(),
            live_token_url: "https://login.live.com/oauth20_token.srf".into(),
            xbl_user_authenticate_url: "https://user.auth.xboxlive.com/user/authenticate".into(),
            device_authenticate_url: "https://device.auth.xboxlive.com/device/authenticate".into(),
            sisu_authorize_url: "https://sisu.xboxlive.com/authorize".into(),
            xsts_authorize_url: "https://xsts.auth.xboxlive.com/xsts/authorize".into(),
            nsal_default_url: "https://title.mgt.xboxlive.com/titles/default/endpoints?type=1"
                .into(),
            nsal_current_url: "https://title.mgt.xboxlive.com/titles/current/endpoints".into(),
            discovery_base: "https://client.discovery.minecraft-services.net".into(),
            playfab_base: None,
            minecraft_chain_url: "https://multiplayer.minecraft.net/authentication".into(),
            bedrock_realms_fallback: "https://bedrock.frontendlegacy.realms.minecraft-services.net"
                .into(),
            minecraft_services_base: "https://api.minecraftservices.com".into(),
            session_server_base: "https://sessionserver.mojang.com".into(),
            java_realms_base: "https://pc.realms.minecraft.net".into(),
        }
    }
}

/// Map a non-2xx response to an error, keeping a short body excerpt for diagnostics.
pub(crate) fn status_error(what: &str, resp: &http::Response) -> Error {
    let mut body = resp.text();
    if body.len() > 512 {
        let mut cut = 512;
        while !body.is_char_boundary(cut) {
            cut -= 1;
        }
        body.truncate(cut);
    }
    let detail = match resp.header("x-err") {
        Some(x) => format!("{what}: HTTP {} (X-Err {x}) {body}", resp.status),
        None => format!("{what}: HTTP {} {body}", resp.status),
    };
    if resp.status == 401 || resp.status == 403 {
        Error::Denied(detail)
    } else {
        Error::Http(detail)
    }
}

pub mod bedrock {
    //! Bedrock account: Xbox identity plus multiplayer token minting and Realms.
    pub use crate::bedrock_impl::{
        Account, Identity, MultiplayerClaims, RealmEndpoint, parse_multiplayer_token,
    };
}

pub mod java {
    //! Java account: Minecraft access token, profile, certificates, session server, Realms.
    pub use crate::java_impl::{Account, Profile, has_joined, has_joined_with};
}

#[cfg(test)]
mod tests;
