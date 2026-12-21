//! Minecraft account: Live -> XBL user token -> XSTS (`rp://api.minecraftservices.com/`) ->
//! `login_with_xbox` -> profile; session server `join`/`hasJoined`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::live::{self, LiveToken};
use crate::util::{now_unix, read_cache, write_cache};
use crate::{CacheDir, Config, Error, Prompt, status_error, xbox};

/// Relying party of the Minecraft services API.
pub const MINECRAFT_SERVICES_RP: &str = "rp://api.minecraftservices.com/";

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

    /// Minecraft access token as of login (valid ~24h). Session calls made through this
    /// account refresh it themselves.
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
