//! Authentication and account services. Implemented by the auth agent.
//!
//! Layers:
//! - `live`: Microsoft Live device-code OAuth with per-edition client ids, refresh, JSON cache.
//! - `xbox`: XBL user token, XSTS tokens per relying party, device/title (SISU) flow for Bedrock.
//! - `bedrock`: multiplayer token for a P-384 public key (PlayFab -> minecraft-services),
//!   Bedrock Realms API (realm by invite, join address).
//! - `java`: minecraftservices `login_with_xbox`, profile, player certificates, session server
//!   `join`/`hasJoined`, Java Realms API.

use std::path::PathBuf;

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

/// Upstream address resolved for a game session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    pub host: String,
    pub port: u16,
}

/// Progress callback for interactive sign-in: called with the verification URL and code.
pub type Prompt = Box<dyn Fn(&str, &str) + Send + Sync>;

pub mod bedrock {
    //! Bedrock account: Xbox identity plus multiplayer token minting and Realms.
    use super::*;

    /// Identity presented to Bedrock servers.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    pub struct Identity {
        pub xuid: String,
        pub display_name: String,
        /// UUID string the identity token carries.
        pub identity: String,
    }

    pub struct Account {
        _private: (),
    }

    impl Account {
        /// Load from cache, refreshing silently; otherwise run the device-code flow via `prompt`.
        pub async fn login(_cache: &CacheDir, _prompt: Option<Prompt>) -> Result<Account, Error> {
            Err(Error::Protocol("bedrock auth not implemented yet".into()))
        }

        pub fn identity(&self) -> &Identity {
            unimplemented!("bedrock auth not implemented yet")
        }

        /// Multiplayer token bound to the DER/SEC1 encoded P-384 public key of a session.
        pub async fn multiplayer_token(&self, _public_key_der: &[u8]) -> Result<String, Error> {
            Err(Error::Protocol("bedrock auth not implemented yet".into()))
        }

        /// Resolve a Realm by invite code and join it, returning its RakNet address.
        pub async fn realm_address(&self, _invite_code: &str) -> Result<Upstream, Error> {
            Err(Error::Protocol("bedrock realms not implemented yet".into()))
        }
    }
}

pub mod java {
    //! Java account: Minecraft access token, profile, certificates, session server, Realms.
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    pub struct Profile {
        /// UUID without dashes as the API returns it.
        pub id: String,
        pub name: String,
    }

    pub struct Account {
        _private: (),
    }

    impl Account {
        pub async fn login(_cache: &CacheDir, _prompt: Option<Prompt>) -> Result<Account, Error> {
            Err(Error::Protocol("java auth not implemented yet".into()))
        }

        pub fn profile(&self) -> &Profile {
            unimplemented!("java auth not implemented yet")
        }

        pub fn access_token(&self) -> &str {
            unimplemented!("java auth not implemented yet")
        }

        /// Session server `join` for the encryption handshake.
        pub async fn session_join(&self, _server_hash: &str) -> Result<(), Error> {
            Err(Error::Protocol("java session not implemented yet".into()))
        }

        pub async fn realm_address(&self, _realm_id: i64) -> Result<Upstream, Error> {
            Err(Error::Protocol("java realms not implemented yet".into()))
        }
    }

    /// Session server `hasJoined` used by the proxy's listener when `online_mode` is set.
    pub async fn has_joined(_username: &str, _server_hash: &str) -> Result<Profile, Error> {
        Err(Error::Protocol("java session not implemented yet".into()))
    }
}
