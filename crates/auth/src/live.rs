//! Microsoft Live (login.live.com) device-code OAuth and refresh.
//!
//! Ported from gophertunnel `minecraft/auth/live.go` and go-xsapi `xal/sisu/oauth2.go`: the
//! device authorization goes to `oauth20_connect.srf` with `response_type=device_code`, tokens
//! come from `oauth20_token.srf`, client credentials are sent in the form body, and the only
//! scope is `service::user.auth.xboxlive.com::MBI_SSL`.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::util::now_unix;
use crate::{Config, Error, Prompt};

/// Minecraft for Android (gophertunnel `auth.AndroidConfig.ClientID`).
pub const BEDROCK_CLIENT_ID: &str = "0000000048183522";
/// Client id used for the Java edition sign-in: the Minecraft Java launcher's Live client.
/// `login_with_xbox` only accepts tokens from client ids registered for Java; the Android
/// Bedrock client is refused with 403 "Invalid app registration". Override with
/// [`Config::java_client_id`] if needed.
pub const JAVA_CLIENT_ID: &str = "00000000402b5328";
/// The one scope Xbox Live accepts for user authentication.
pub const SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";
/// User-Agent of XAL on Android (gophertunnel `auth.AndroidConfig.UserAgent`).
pub const XAL_USER_AGENT: &str = "XAL Android 2025.04.20250326.000";

const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

/// A Microsoft account OAuth token as cached on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveToken {
    pub client_id: String,
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    /// Unix seconds.
    pub expires_at: i64,
}

impl LiveToken {
    /// Usable for at least another minute.
    pub fn valid(&self) -> bool {
        !self.access_token.is_empty() && self.expires_at - 60 > now_unix()
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Seconds {
    N(i64),
    S(String),
}

impl Seconds {
    fn get(&self) -> i64 {
        match self {
            Seconds::N(n) => *n,
            Seconds::S(s) => s.trim().parse().unwrap_or(0),
        }
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    expires_in: Seconds,
}

impl TokenResponse {
    fn into_token(self, client_id: &str) -> Result<LiveToken, Error> {
        if self.access_token.is_empty() {
            return Err(Error::Protocol(
                "live token response without access_token".into(),
            ));
        }
        Ok(LiveToken {
            client_id: client_id.to_string(),
            access_token: self.access_token,
            refresh_token: self.refresh_token,
            expires_at: now_unix() + self.expires_in.get(),
        })
    }
}

#[derive(Deserialize)]
struct OAuthError {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

#[derive(Deserialize)]
struct DeviceAuth {
    device_code: String,
    user_code: String,
    #[serde(alias = "verification_url")]
    verification_uri: String,
    expires_in: Seconds,
    interval: Option<Seconds>,
}

/// Run the device-code flow: request a code, show it through `prompt`, poll until the user has
/// signed in.
pub async fn device_code_flow(
    cfg: &Config,
    client_id: &str,
    prompt: &Prompt,
) -> Result<LiveToken, Error> {
    let resp = cfg
        .http
        .send(
            http::Request::post(&cfg.live_device_code_url)
                .header("Accept", "application/json")
                .form(&[
                    ("client_id", client_id),
                    ("scope", SCOPE),
                    ("response_type", "device_code"),
                ]),
        )
        .await?;
    if !resp.is_success() {
        return Err(crate::status_error("start device code flow", &resp));
    }
    let da: DeviceAuth = resp.json()?;
    if da.device_code.is_empty() || da.user_code.is_empty() || da.verification_uri.is_empty() {
        return Err(Error::Protocol("incomplete device code response".into()));
    }
    prompt(&da.verification_uri, &da.user_code);

    let deadline =
        tokio::time::Instant::now() + Duration::from_secs(da.expires_in.get().max(1) as u64);
    let mut interval =
        Duration::from_secs(da.interval.as_ref().map(Seconds::get).unwrap_or(5).max(0) as u64);
    loop {
        tokio::time::sleep(interval).await;
        if tokio::time::Instant::now() >= deadline {
            return Err(Error::Denied(
                "device code expired before sign-in completed".into(),
            ));
        }
        let resp = cfg
            .http
            .send(
                http::Request::post(&cfg.live_token_url)
                    .header("Accept", "application/json")
                    .form(&[
                        ("client_id", client_id),
                        ("device_code", &da.device_code),
                        ("grant_type", DEVICE_GRANT),
                    ]),
            )
            .await;
        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                log::warn!("device code poll failed, retrying: {e}");
                continue;
            }
        };
        if resp.status == 200 {
            return resp.json::<TokenResponse>()?.into_token(client_id);
        }
        if resp.status >= 500 {
            continue;
        }
        let err: OAuthError = resp.json().unwrap_or(OAuthError {
            error: String::new(),
            error_description: resp.text(),
        });
        match err.error.as_str() {
            "authorization_pending" => {}
            "slow_down" => interval += Duration::from_secs(5),
            "authorization_declined" | "access_denied" => {
                return Err(Error::Denied("sign-in was declined".into()));
            }
            "expired_token" => return Err(Error::Denied("device code expired".into())),
            _ => {
                return Err(Error::Http(format!(
                    "device code poll: HTTP {} {} {}",
                    resp.status, err.error, err.error_description
                )));
            }
        }
    }
}

/// Exchange the refresh token for a new access token. `invalid_grant` (revoked or expired
/// refresh token) becomes [`Error::InteractionRequired`].
pub async fn refresh(cfg: &Config, token: &LiveToken) -> Result<LiveToken, Error> {
    if token.refresh_token.is_empty() {
        return Err(interaction_required("cached token has no refresh token"));
    }
    let resp = cfg
        .http
        .send(
            http::Request::post(&cfg.live_token_url)
                .header("User-Agent", XAL_USER_AGENT)
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", &token.refresh_token),
                    ("scope", SCOPE),
                    ("client_id", &token.client_id),
                ]),
        )
        .await?;
    if resp.status == 200 {
        let mut fresh = resp.json::<TokenResponse>()?.into_token(&token.client_id)?;
        if fresh.refresh_token.is_empty() {
            fresh.refresh_token = token.refresh_token.clone();
        }
        return Ok(fresh);
    }
    if let Ok(e) = resp.json::<OAuthError>()
        && e.error == "invalid_grant"
    {
        return Err(interaction_required(&format!(
            "Microsoft refresh token rejected ({})",
            e.error_description
        )));
    }
    Err(crate::status_error("refresh Microsoft token", &resp))
}

pub(crate) fn interaction_required(why: &str) -> Error {
    Error::InteractionRequired {
        verification_uri: String::new(),
        user_code: String::new(),
        message: format!("Microsoft sign-in required: {why}; run `mcbridge auth <edition>`"),
    }
}

/// Cached token if still valid, else a refreshed one, else the device-code flow when a prompt is
/// available, else [`Error::InteractionRequired`].
pub async fn obtain(
    cfg: &Config,
    client_id: &str,
    cached: Option<LiveToken>,
    prompt: Option<&Prompt>,
) -> Result<LiveToken, Error> {
    let cached = cached.filter(|t| t.client_id == client_id);
    if let Some(t) = &cached {
        if t.valid() {
            return Ok(t.clone());
        }
        match refresh(cfg, t).await {
            Ok(t) => return Ok(t),
            Err(Error::InteractionRequired { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    match prompt {
        Some(p) => device_code_flow(cfg, client_id, p).await,
        None => Err(interaction_required(if cached.is_some() {
            "cached token can no longer be refreshed"
        } else {
            "no cached Microsoft token"
        })),
    }
}
