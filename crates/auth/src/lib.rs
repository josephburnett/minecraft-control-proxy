//! Microsoft account sign-in and the Minecraft services mcbridge uses.
//!
//! Layers:
//! - `live`: Microsoft Live device-code OAuth with the Java launcher's client id, refresh.
//! - `xbox`: XBL user token and XSTS tokens per relying party.
//! - `java`: minecraftservices `login_with_xbox`, profile, session server `join`/`hasJoined`,
//!   Realms API.
//!
//! The exact endpoints, headers and bodies are documented in `README.md`.

use std::path::PathBuf;
use std::time::Duration;

pub mod live;
mod util;
pub mod xbox;

mod java_impl;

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

/// Where cached tokens live (`java.json`, mode 0600).
#[derive(Debug, Clone)]
pub struct CacheDir(pub PathBuf);

impl CacheDir {
    /// The token cache file.
    pub fn file(&self) -> PathBuf {
        self.0.join("java.json")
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

/// One Realm as listed by `realms_list()` (for `mcbridge realms`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RealmInfo {
    pub id: i64,
    pub name: String,
    /// Owner name.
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
    /// Microsoft Live OAuth client id: the Minecraft Java launcher's.
    pub java_client_id: String,
    /// Java client version for the Realms `version=` cookie.
    pub java_client_version: String,
    /// How long `realm_address` keeps retrying while a Realm starts (503).
    pub realm_join_deadline: Duration,

    pub live_device_code_url: String,
    pub live_token_url: String,
    pub xbl_user_authenticate_url: String,
    pub xsts_authorize_url: String,
    pub minecraft_services_base: String,
    pub session_server_base: String,
    pub java_realms_base: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            http: http::Client::new(),
            java_client_id: live::JAVA_CLIENT_ID.into(),
            java_client_version: "26.3".into(),
            realm_join_deadline: Duration::from_secs(180),
            live_device_code_url: "https://login.live.com/oauth20_connect.srf".into(),
            live_token_url: "https://login.live.com/oauth20_token.srf".into(),
            xbl_user_authenticate_url: "https://user.auth.xboxlive.com/user/authenticate".into(),
            xsts_authorize_url: "https://xsts.auth.xboxlive.com/xsts/authorize".into(),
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

pub mod java {
    //! Minecraft account: access token, profile, session server, Realms.
    pub use crate::java_impl::{Account, Profile, has_joined, has_joined_with};
}

#[cfg(test)]
mod tests;
