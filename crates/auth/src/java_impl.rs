//! Minecraft account: Live -> XBL user token -> XSTS (`rp://api.minecraftservices.com/`) ->
//! `login_with_xbox` -> profile; session server `join`/`hasJoined`; Realms.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::live::{self, LiveToken};
use crate::util::{now_unix, read_cache, write_cache};
use crate::{CacheDir, Config, Error, Prompt, RealmInfo, Upstream, status_error, xbox};

/// Relying party of the Minecraft services API.
pub const MINECRAFT_SERVICES_RP: &str = "rp://api.minecraftservices.com/";
const REALMS_DEFAULT_RETRY: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// UUID without dashes as the API returns it.
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MinecraftToken {
    access_token: String,
    /// Unix seconds.
    expires_at: i64,
    profile: Profile,
}

impl MinecraftToken {
    fn valid(&self) -> bool {
        !self.access_token.is_empty() && self.expires_at - 300 > now_unix()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheFile {
    live: LiveToken,
    #[serde(default)]
    minecraft: Option<MinecraftToken>,
}

pub struct Account {
    cfg: Config,
    cache_path: PathBuf,
    profile: Profile,
    /// Access token as of login, returned by [`Account::access_token`].
    access_token: String,
    state: tokio::sync::Mutex<CacheFile>,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("java::Account")
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

/// Live access token -> Minecraft access token and profile.
async fn minecraft_login(cfg: &Config, live_access: &str) -> Result<MinecraftToken, Error> {
    let user = xbox::user_token(cfg, live_access).await?;
    let xsts = xbox::xsts(cfg, MINECRAFT_SERVICES_RP, &user).await?;
    let base = cfg.minecraft_services_base.trim_end_matches('/');
    let resp = cfg
        .http
        .send(
            http::Request::post(format!("{base}/authentication/login_with_xbox"))
                .header("Accept", "application/json")
                .json(&json!({ "identityToken": xsts.header()? })),
        )
        .await?;
    if !resp.is_success() {
        return Err(status_error("Minecraft login_with_xbox", &resp));
    }
    let v: Value = resp.json()?;
    let access_token = v["access_token"].as_str().unwrap_or_default().to_string();
    if access_token.is_empty() {
        return Err(Error::Protocol(
            "login_with_xbox response without access_token".into(),
        ));
    }
    let expires_in = v["expires_in"].as_i64().unwrap_or(86_400);
    let resp = cfg
        .http
        .send(
            http::Request::get(format!("{base}/minecraft/profile"))
                .header("Authorization", format!("Bearer {access_token}")),
        )
        .await?;
    if resp.status == 404 {
        return Err(Error::Denied(
            "this Microsoft account does not own Minecraft: Java Edition".into(),
        ));
    }
    if !resp.is_success() {
        return Err(status_error("Minecraft profile", &resp));
    }
    let profile: Profile = resp.json()?;
    Ok(MinecraftToken {
        access_token,
        expires_at: now_unix() + expires_in,
        profile,
    })
}

impl Account {
    pub async fn login(cache: &CacheDir, prompt: Option<Prompt>) -> Result<Account, Error> {
        Account::login_with(cache, prompt, Config::default()).await
    }

    /// [`login`](Account::login) with explicit client ids and URLs.
    pub async fn login_with(
        cache: &CacheDir,
        prompt: Option<Prompt>,
        cfg: Config,
    ) -> Result<Account, Error> {
        let cache_path = cache.file();
        let cached: Option<CacheFile> = read_cache(&cache_path)?;
        let cached = cached.filter(|c| c.live.client_id == cfg.java_client_id);
        let file = match cached {
            Some(c) if c.minecraft.as_ref().is_some_and(MinecraftToken::valid) => c,
            cached => {
                let live = live::obtain(
                    &cfg,
                    &cfg.java_client_id,
                    cached.map(|c| c.live),
                    prompt.as_ref(),
                )
                .await?;
                let mut file = CacheFile {
                    live,
                    minecraft: None,
                };
                write_cache(&cache_path, &file)?;
                file.minecraft = Some(minecraft_login(&cfg, &file.live.access_token).await?);
                write_cache(&cache_path, &file)?;
                file
            }
        };
        let mc = file.minecraft.clone().expect("set above");
        log::info!("signed in as {} ({})", mc.profile.name, mc.profile.id);
        Ok(Account {
            cfg,
            cache_path,
            profile: mc.profile,
            access_token: mc.access_token,
            state: tokio::sync::Mutex::new(file),
        })
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Minecraft access token as of login (valid ~24h). Session and Realms calls made through
    /// this account refresh it themselves.
    pub fn access_token(&self) -> &str {
        &self.access_token
    }

    /// Current Minecraft access token, refreshing via Live -> XBL -> XSTS when it expires.
    pub async fn current_access_token(&self) -> Result<String, Error> {
        let mut st = self.state.lock().await;
        if let Some(mc) = st.minecraft.as_ref().filter(|m| m.valid()) {
            return Ok(mc.access_token.clone());
        }
        if !st.live.valid() {
            st.live = live::refresh(&self.cfg, &st.live).await?;
        }
        let mc = minecraft_login(&self.cfg, &st.live.access_token).await?;
        st.minecraft = Some(mc.clone());
        if let Err(e) = write_cache(&self.cache_path, &*st) {
            log::warn!("could not persist refreshed Minecraft token: {e}");
        }
        Ok(mc.access_token)
    }

    /// Session server `join` for the encryption handshake.
    pub async fn session_join(&self, server_hash: &str) -> Result<(), Error> {
        let token = self.current_access_token().await?;
        let url = format!(
            "{}/session/minecraft/join",
            self.cfg.session_server_base.trim_end_matches('/')
        );
        let resp = self
            .cfg
            .http
            .send(http::Request::post(url).json(&json!({
                "accessToken": token,
                "selectedProfile": self.profile.id,
                "serverId": server_hash,
            })))
            .await?;
        if !resp.is_success() {
            return Err(status_error("session server join", &resp));
        }
        Ok(())
    }

    fn realms_cookie(&self, token: &str) -> String {
        format!(
            "sid=token:{token}:{}; user={}; version={}",
            self.profile.id, self.profile.name, self.cfg.java_client_version
        )
    }

    async fn realms_get(&self, path: &str) -> Result<http::Response, Error> {
        let token = self.current_access_token().await?;
        let url = format!("{}{path}", self.cfg.java_realms_base.trim_end_matches('/'));
        Ok(self
            .cfg
            .http
            .send(http::Request::get(url).header("Cookie", self.realms_cookie(&token)))
            .await?)
    }

    /// Join a Realm (`GET /worlds/v1/<id>/join/pc`), retrying while it starts (503).
    pub async fn realm_address(&self, realm_id: i64) -> Result<Upstream, Error> {
        let deadline = tokio::time::Instant::now() + self.cfg.realm_join_deadline;
        loop {
            let resp = self
                .realms_get(&format!("/worlds/v1/{realm_id}/join/pc"))
                .await?;
            match resp.status {
                200..=299 => {
                    let v: Value = resp.json()?;
                    return Upstream::parse(v["address"].as_str().unwrap_or_default(), 25565);
                }
                503 => {
                    let wait = resp
                        .header("retry-after")
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .map(|s| Duration::from_secs(s.min(60)))
                        .unwrap_or(REALMS_DEFAULT_RETRY);
                    if tokio::time::Instant::now() + wait > deadline {
                        return Err(Error::Http(format!(
                            "Realm {realm_id} did not start in time"
                        )));
                    }
                    log::info!("Realm {realm_id} is starting; retrying in {wait:?}");
                    tokio::time::sleep(wait).await;
                }
                403 => {
                    return Err(Error::Denied(format!(
                        "not allowed to join Realm {realm_id}: {}",
                        resp.text()
                    )));
                }
                404 => return Err(Error::Protocol(format!("Realm {realm_id} not found"))),
                _ => return Err(status_error("join Realm", &resp)),
            }
        }
    }

    /// Realms this account can see: `GET /worlds`.
    pub async fn realms_list(&self) -> Result<Vec<RealmInfo>, Error> {
        let resp = self.realms_get("/worlds").await?;
        if !resp.is_success() {
            return Err(status_error("list Realms", &resp));
        }
        Ok(parse_realm_list(&resp.json()?))
    }
}

fn parse_realm_list(v: &Value) -> Vec<RealmInfo> {
    v["servers"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    Some(RealmInfo {
                        id: r["id"].as_i64()?,
                        name: r["name"].as_str().unwrap_or_default().to_string(),
                        owner: r["owner"].as_str().unwrap_or_default().to_string(),
                        state: r["state"].as_str().unwrap_or_default().to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Session server `hasJoined` used by the proxy's listener when `online_mode` is set.
pub async fn has_joined(username: &str, server_hash: &str) -> Result<Profile, Error> {
    has_joined_with(&Config::default(), username, server_hash).await
}

/// [`has_joined`] against explicit URLs.
pub async fn has_joined_with(
    cfg: &Config,
    username: &str,
    server_hash: &str,
) -> Result<Profile, Error> {
    let url = format!(
        "{}/session/minecraft/hasJoined?username={}&serverId={}",
        cfg.session_server_base.trim_end_matches('/'),
        http::urlencode(username),
        http::urlencode(server_hash)
    );
    let resp = cfg.http.send(http::Request::get(url)).await?;
    match resp.status {
        200 => resp.json::<Profile>().map_err(Into::into),
        204 => Err(Error::Denied(format!(
            "{username} has not joined via the session server"
        ))),
        _ => Err(status_error("session server hasJoined", &resp)),
    }
}
