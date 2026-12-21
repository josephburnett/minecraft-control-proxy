//! Xbox Live authentication: the classic XBL user token from a Microsoft Live access token, and
//! XSTS tokens for a relying party from that user token alone. This is the flow every Java
//! launcher uses; none of its requests are signed.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::util::parse_rfc3339;
use crate::{Config, Error};

pub const SANDBOX: &str = "RETAIL";

/// `Authorization` value for Xbox Live services: `XBL3.0 x=<uhs>;<token>`.
pub fn xbl3_header(user_hash: &str, token: &str) -> String {
    format!("XBL3.0 x={user_hash};{token}")
}

/// A token issued by the Xbox authentication services (the XBL user token or an XSTS token).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XasToken {
    pub token: String,
    /// Unix seconds.
    pub not_after: i64,
    /// Raw `DisplayClaims` object (`xui`).
    pub display_claims: Value,
}

impl XasToken {
    /// User hash (`uhs`) for the `XBL3.0` header.
    pub fn user_hash(&self) -> Option<&str> {
        self.display_claims.get("xui")?.get(0)?.get("uhs")?.as_str()
    }

    /// `XBL3.0 x=<uhs>;<token>`.
    pub fn header(&self) -> Result<String, Error> {
        let uhs = self
            .user_hash()
            .ok_or_else(|| Error::Protocol("XSTS token without user hash".into()))?;
        Ok(xbl3_header(uhs, &self.token))
    }

    /// Parse the `{IssueInstant, NotAfter, Token, DisplayClaims}` wire object.
    pub fn from_wire(v: &Value) -> Result<XasToken, Error> {
        let token = v.get("Token").and_then(Value::as_str).unwrap_or_default();
        let not_after = v
            .get("NotAfter")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)
            .ok_or_else(|| Error::Protocol("Xbox token without NotAfter".into()))?;
        if token.is_empty() {
            return Err(Error::Protocol("Xbox token response without Token".into()));
        }
        Ok(XasToken {
            token: token.to_string(),
            not_after,
            display_claims: v.get("DisplayClaims").cloned().unwrap_or(Value::Null),
        })
    }
}

/// Human-readable text for the Xbox `XErr` codes go-xsapi knows.
pub fn xerr_message(code: u64) -> Option<&'static str> {
    Some(match code {
        0x8015DC03 => "account suspended from Xbox Live (see https://enforcement.xbox.com)",
        0x8015DC05 => "online features disabled for this account by a guardian",
        0x8015DC09 => {
            "no Xbox Live profile exists for this Microsoft account; sign in once at https://www.xbox.com to create one"
        }
        0x8015DC0A => "the Microsoft account must accept the Terms of Use first",
        0x8015DC0B => "Xbox Live is not available in this account's country",
        0x8015DC0C | 0x8015DC0D => "age verification or screen-time limits block this account",
        0x8015DC0E => "child account must be added to a family by an adult first",
        0x8015DC13 => "the gamertag must be changed before signing in",
        0x8015DC16 => "signed in on too many devices of this type",
        0x8015DC1E => "already signed in to this title on another device",
        _ => return None,
    })
}

fn xbox_error(what: &str, resp: &http::Response) -> Error {
    let code = resp
        .header("x-err")
        .and_then(|x| x.parse::<u64>().ok())
        .or_else(|| resp.json::<Value>().ok()?.get("XErr")?.as_u64());
    match code.and_then(xerr_message) {
        Some(msg) => Error::Denied(format!("{what}: {msg} (XErr {})", code.unwrap_or(0))),
        None => crate::status_error(what, resp),
    }
}

async fn send_json(cfg: &Config, what: &str, req: http::Request) -> Result<Value, Error> {
    let resp = cfg.http.send(req).await?;
    if !resp.is_success() {
        return Err(xbox_error(what, &resp));
    }
    resp.json::<Value>().map_err(Into::into)
}

/// Classic XBL user token (`user.auth.xboxlive.com`) from a Live access token.
pub async fn user_token(cfg: &Config, live_access_token: &str) -> Result<XasToken, Error> {
    let body = json!({
        "RelyingParty": "http://auth.xboxlive.com",
        "TokenType": "JWT",
        "Properties": {
            "AuthMethod": "RPS",
            "SiteName": "user.auth.xboxlive.com",
            "RpsTicket": format!("t={live_access_token}"),
        },
    });
    let req = http::Request::post(&cfg.xbl_user_authenticate_url)
        .header("Accept", "application/json")
        .header("x-xbl-contract-version", "1")
        .json(&body);
    XasToken::from_wire(&send_json(cfg, "XBL user token", req).await?)
}

/// XSTS token for `relying_party` (such as `rp://api.minecraftservices.com/`) from a user token.
pub async fn xsts(cfg: &Config, relying_party: &str, user: &XasToken) -> Result<XasToken, Error> {
    let body = json!({
        "RelyingParty": relying_party,
        "TokenType": "JWT",
        "Properties": {
            "SandboxId": SANDBOX,
            "UserTokens": [user.token],
        },
    });
    let req = http::Request::post(&cfg.xsts_authorize_url)
        .header("Accept", "application/json")
        .header("x-xbl-contract-version", "1")
        .json(&body);
    XasToken::from_wire(&send_json(cfg, &format!("XSTS for {relying_party}"), req).await?)
}
