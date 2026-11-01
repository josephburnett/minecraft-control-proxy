//! Xbox Live authentication: device tokens (XASD), the SISU authorization that yields title,
//! user and `http://xboxlive.com` tokens, XSTS tokens per relying party, the classic XBL user
//! token flow, NSAL title data, and request signing with the P-256 proof key.
//!
//! Ported from go-xsapi v2.0.3 (`xal/sisu`, `xal/xasd`, `xal/xsts`, `xal/nsal`,
//! `xal/internal/signature.go`).

use std::collections::HashMap;

use base64::Engine as _;
use p256::ecdsa::signature::Signer as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::util::{now_unix, observe_date, parse_rfc3339, server_filetime};
use crate::{Config, Error, jwt};

/// Default relying party; its XSTS token carries `xid` (XUID) and `gtg` (gamertag).
pub const XBOX_LIVE_RP: &str = "http://xboxlive.com";
/// Device type and OS version reported for the Android title (gophertunnel `AndroidConfig`).
pub const DEVICE_TYPE: &str = "Android";
pub const DEVICE_VERSION: &str = "13";
pub const SANDBOX: &str = "RETAIL";

/// `Authorization` value for Xbox Live services: `XBL3.0 x=<uhs>;<token>`.
pub fn xbl3_header(user_hash: &str, token: &str) -> String {
    format!("XBL3.0 x={user_hash};{token}")
}

/// A token issued by one of the Xbox authentication services (XASD, XAST, XASU, XSTS, SISU).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XasToken {
    pub token: String,
    /// Unix seconds.
    pub not_after: i64,
    /// Raw `DisplayClaims` object (`xui`, `xdi`, `xti`).
    pub display_claims: Value,
}

impl XasToken {
    /// Valid for at least another minute (go-xsapi `expirationDelta`).
    pub fn valid(&self) -> bool {
        !self.token.is_empty() && self.not_after - 60 > now_unix()
    }

    fn xui(&self, key: &str) -> Option<&str> {
        self.display_claims.get("xui")?.get(0)?.get(key)?.as_str()
    }
    /// User hash (`uhs`) for the `XBL3.0` header.
    pub fn user_hash(&self) -> Option<&str> {
        self.xui("uhs")
    }
    /// XUID, only on `http://xboxlive.com` tokens.
    pub fn xuid(&self) -> Option<&str> {
        self.xui("xid")
    }
    /// Gamertag, only on `http://xboxlive.com` tokens.
    pub fn gamertag(&self) -> Option<&str> {
        self.xui("gtg")
    }
    /// Xbox device id (`xdi.did`) on device tokens.
    pub fn device_id(&self) -> Option<&str> {
        self.display_claims.get("xdi")?.get("did")?.as_str()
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

/// ECDSA P-256 proof key bound to a device token. It signs every request to the Xbox
/// authentication services.
#[derive(Clone)]
pub struct ProofKey(pub p256::ecdsa::SigningKey);

impl std::fmt::Debug for ProofKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProofKey(..)")
    }
}

impl ProofKey {
    pub fn generate() -> Result<ProofKey, Error> {
        Ok(ProofKey(jwt::generate_p256()?))
    }
    /// Private scalar as base64url (cache format).
    pub fn to_cache(&self) -> String {
        jwt::b64url_encode(&self.0.to_bytes())
    }
    pub fn from_cache(s: &str) -> Result<ProofKey, Error> {
        p256::ecdsa::SigningKey::from_slice(&jwt::b64url_decode(s)?)
            .map(ProofKey)
            .map_err(|_| Error::Protocol("bad cached proof key".into()))
    }
    /// Public key as the JWK go-jose emits for `jose.JSONWebKey{Algorithm: ES256, Use: "sig"}`.
    pub fn jwk(&self) -> Value {
        let point = self.0.verifying_key().to_sec1_point(false);
        let b = point.as_bytes();
        json!({
            "use": "sig",
            "kty": "EC",
            "crv": "P-256",
            "alg": "ES256",
            "x": jwt::b64url_encode(&b[1..33]),
            "y": jwt::b64url_encode(&b[33..65]),
        })
    }
}

/// NSAL signature policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SignaturePolicy {
    pub version: u32,
    /// 0 = sign the whole body.
    #[serde(default)]
    pub max_body_bytes: usize,
    #[serde(default)]
    pub extra_headers: Vec<String>,
}

impl Default for SignaturePolicy {
    /// go-xsapi `AuthPolicy`: version 1, whole body, only `Authorization`. Used for the device,
    /// XSTS and NSAL requests.
    fn default() -> Self {
        SignaturePolicy {
            version: 1,
            max_body_bytes: 0,
            extra_headers: Vec::new(),
        }
    }
}

impl SignaturePolicy {
    /// Bytes hashed with SHA-256 and signed:
    /// `version(u32 BE) 0 filetime(u64 BE) 0 METHOD 0 path?query 0 Authorization 0 [extra 0]*
    /// body[..max] 0`.
    pub fn signing_input(
        &self,
        method: &str,
        path_and_query: &str,
        header: &dyn Fn(&str) -> Option<String>,
        body: &[u8],
        filetime: u64,
    ) -> Vec<u8> {
        let mut buf = Vec::with_capacity(64 + body.len());
        buf.extend_from_slice(&self.version.to_be_bytes());
        buf.push(0);
        buf.extend_from_slice(&filetime.to_be_bytes());
        buf.push(0);
        buf.extend_from_slice(method.as_bytes());
        buf.push(0);
        buf.extend_from_slice(path_and_query.as_bytes());
        buf.push(0);
        for name in
            std::iter::once("Authorization").chain(self.extra_headers.iter().map(String::as_str))
        {
            buf.extend_from_slice(header(name).unwrap_or_default().as_bytes());
            buf.push(0);
        }
        let n = if self.max_body_bytes == 0 {
            body.len()
        } else {
            body.len().min(self.max_body_bytes)
        };
        buf.extend_from_slice(&body[..n]);
        buf.push(0);
        buf
    }

    /// `Signature` header value: base64(version(u32 BE) || filetime(u64 BE) || r || s).
    pub fn sign(
        &self,
        req: &http::Request,
        key: &ProofKey,
        filetime: u64,
    ) -> Result<String, Error> {
        let url = http::Url::parse(&req.url)?;
        let method = req.method.to_ascii_uppercase();
        let header = |n: &str| req.header_value(n).map(str::to_owned);
        let input = self.signing_input(&method, &url.path, &header, &req.body, filetime);
        let sig: p256::ecdsa::Signature = key.0.sign(&input);
        let mut out = Vec::with_capacity(76);
        out.extend_from_slice(&self.version.to_be_bytes());
        out.extend_from_slice(&filetime.to_be_bytes());
        out.extend_from_slice(&sig.to_bytes());
        Ok(base64::engine::general_purpose::STANDARD.encode(out))
    }

    /// Attach a `Signature` header using the current server-time estimate.
    pub fn apply(&self, req: http::Request, key: &ProofKey) -> Result<http::Request, Error> {
        let sig = self.sign(&req, key, server_filetime())?;
        Ok(req.header("Signature", sig))
    }
}

/// SHA-256 helper exposed for tests that recompute a signature digest.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// NSAL title data: which relying party and signature policy apply to a URL.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TitleData {
    #[serde(rename = "EndPoints", default)]
    pub endpoints: Vec<NsalEndpoint>,
    #[serde(rename = "SignaturePolicies", default)]
    pub signature_policies: Vec<SignaturePolicy>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct NsalEndpoint {
    pub protocol: String,
    pub host: String,
    pub host_type: String,
    pub port: u16,
    pub path: String,
    pub relying_party: String,
    pub signature_policy_index: Option<i64>,
}

impl NsalEndpoint {
    fn matches(&self, url: &http::Url) -> bool {
        if self.relying_party.is_empty() || self.protocol != url.scheme {
            return false;
        }
        let host_ok = match self.host_type.as_str() {
            "fqdn" => self.host.eq_ignore_ascii_case(&url.host),
            "wildcard" => match self.host.strip_prefix('*') {
                Some(suffix) => {
                    url.host.len() >= suffix.len()
                        && url.host[url.host.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
                }
                None => false,
            },
            _ => false,
        };
        host_ok
            && (self.port == 0 || self.port == url.port)
            && (self.path.is_empty() || self.path == url.path_only())
    }
}

impl TitleData {
    /// go-xsapi `TitleData.Match`: an FQDN match wins immediately, otherwise the last match.
    pub fn resolve(&self, url: &str) -> Option<(String, SignaturePolicy)> {
        let url = http::Url::parse(url).ok()?;
        let mut found = None;
        for e in &self.endpoints {
            if !e.matches(&url) {
                continue;
            }
            let policy = e
                .signature_policy_index
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| self.signature_policies.get(i).cloned())
                .unwrap_or_default();
            found = Some((e.relying_party.clone(), policy));
            if e.host_type == "fqdn" {
                break;
            }
        }
        found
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
    observe_date(&resp);
    if !resp.is_success() {
        return Err(xbox_error(what, &resp));
    }
    resp.json::<Value>().map_err(Into::into)
}

/// Signed POST used by XASD and XSTS (go-xsapi `internal.TokenRequest.Do`).
async fn token_request(
    cfg: &Config,
    what: &str,
    url: &str,
    body: &Value,
    key: &ProofKey,
) -> Result<Value, Error> {
    let req = http::Request::post(url)
        .header("User-Agent", crate::live::XAL_USER_AGENT)
        .header("x-xbl-contract-version", "1")
        .json(body);
    let req = SignaturePolicy::default().apply(req, key)?;
    send_json(cfg, what, req).await
}

/// Device token (XASD) for a freshly generated Android device id.
pub async fn device_token(cfg: &Config, key: &ProofKey) -> Result<XasToken, Error> {
    let id = format!("{{{}}}", crate::util::random_uuid()?);
    let body = json!({
        "RelyingParty": "http://auth.xboxlive.com",
        "TokenType": "JWT",
        "Properties": {
            "AuthMethod": "ProofOfPossession",
            "Id": id,
            "DeviceType": DEVICE_TYPE,
            "Version": DEVICE_VERSION,
            "ProofKey": key.jwk(),
        },
    });
    let v = token_request(
        cfg,
        "device token",
        &cfg.device_authenticate_url,
        &body,
        key,
    )
    .await?;
    XasToken::from_wire(&v)
}

/// Fetch NSAL title data. `auth` is `None` for the public default title data.
pub async fn title_data(
    cfg: &Config,
    url: &str,
    auth: Option<(&XasToken, &ProofKey)>,
) -> Result<TitleData, Error> {
    let mut req = http::Request::get(url).header("x-xbl-contract-version", "1");
    if let Some((token, key)) = auth {
        req = req.header("Authorization", token.header()?);
        req = SignaturePolicy::default().apply(req, key)?;
    }
    let v = send_json(cfg, "NSAL title data", req).await?;
    serde_json::from_value(v).map_err(|e| Error::Protocol(format!("NSAL title data: {e}")))
}

/// Result of the SISU authorization.
#[derive(Debug, Clone)]
pub struct SisuTokens {
    pub title: XasToken,
    pub user: XasToken,
    /// XSTS token for `http://xboxlive.com` (carries XUID and gamertag).
    pub authorization: XasToken,
}

/// `POST https://sisu.xboxlive.com/authorize`, signed with the policy NSAL gives for
/// `sisu.xboxlive.com` (go-xsapi `Session.authorize`).
pub async fn sisu_authorize(
    cfg: &Config,
    client_id: &str,
    live_access_token: &str,
    device: &XasToken,
    key: &ProofKey,
    policy: &SignaturePolicy,
) -> Result<SisuTokens, Error> {
    let body = json!({
        "AccessToken": format!("t={live_access_token}"),
        "AppId": client_id,
        "DeviceToken": device.token,
        "Sandbox": SANDBOX,
        "UseModernGamertag": true,
        "SiteName": "user.auth.xboxlive.com",
        "RelyingParty": XBOX_LIVE_RP,
        "ProofKey": key.jwk(),
    });
    let req = http::Request::post(&cfg.sisu_authorize_url)
        .header("User-Agent", crate::live::XAL_USER_AGENT)
        .json(&body);
    let req = policy.apply(req, key)?;
    let v = send_json(cfg, "SISU authorize", req).await?;
    let get = |k: &str| {
        v.get(k)
            .ok_or_else(|| Error::Protocol(format!("SISU response without {k}")))
            .and_then(XasToken::from_wire)
    };
    Ok(SisuTokens {
        title: get("TitleToken")?,
        user: get("UserToken")?,
        authorization: get("AuthorizationToken")?,
    })
}

/// XSTS for `relying_party` from device, title and user tokens, signed (go-xsapi
/// `xsts.Authorize`).
pub async fn xsts_authorize(
    cfg: &Config,
    relying_party: &str,
    sisu: &SisuTokens,
    device: &XasToken,
    key: &ProofKey,
) -> Result<XasToken, Error> {
    let body = json!({
        "RelyingParty": relying_party,
        "TokenType": "JWT",
        "Properties": {
            "SandboxId": SANDBOX,
            "DeviceToken": device.token,
            "TitleToken": sisu.title.token,
            "UserTokens": [sisu.user.token],
        },
    });
    let v = token_request(
        cfg,
        &format!("XSTS for {relying_party}"),
        &cfg.xsts_authorize_url,
        &body,
        key,
    )
    .await?;
    XasToken::from_wire(&v)
}

/// Classic XBL user token (`user.auth.xboxlive.com`) from a Live access token, the flow every
/// Java launcher uses. Unsigned.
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

/// XSTS from a user token alone (no device or title), unsigned. Enough for
/// `rp://api.minecraftservices.com/`.
pub async fn xsts_user_only(
    cfg: &Config,
    relying_party: &str,
    user: &XasToken,
) -> Result<XasToken, Error> {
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

/// Device proof key and token, persisted so we do not mint a new device on every start
/// (XASD rate-limits).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceState {
    pub proof_key: String,
    pub token: Option<XasToken>,
}

/// A SISU session: device token + proof key, SISU tokens, XSTS per relying party and NSAL
/// title data, all cached in memory and refreshed on expiry (go-xsapi `sisu.Session`).
#[derive(Debug)]
pub struct Session {
    pub client_id: String,
    pub key: ProofKey,
    pub device: Option<XasToken>,
    pub sisu: Option<SisuTokens>,
    xsts: HashMap<String, XasToken>,
    nsal_default: Option<TitleData>,
    nsal_current: Option<TitleData>,
}

impl Session {
    pub fn new(client_id: &str, device: Option<DeviceState>) -> Result<Session, Error> {
        let (key, token) = match device.map(|d| (ProofKey::from_cache(&d.proof_key), d.token)) {
            Some((Ok(k), t)) => (k, t),
            _ => (ProofKey::generate()?, None),
        };
        Ok(Session {
            client_id: client_id.to_string(),
            key,
            device: token,
            sisu: None,
            xsts: HashMap::new(),
            nsal_default: None,
            nsal_current: None,
        })
    }

    pub fn device_state(&self) -> DeviceState {
        DeviceState {
            proof_key: self.key.to_cache(),
            token: self.device.clone(),
        }
    }

    async fn ensure_device(&mut self, cfg: &Config) -> Result<XasToken, Error> {
        if let Some(d) = self.device.as_ref().filter(|d| d.valid()) {
            return Ok(d.clone());
        }
        let d = device_token(cfg, &self.key).await?;
        self.device = Some(d.clone());
        self.sisu = None;
        Ok(d)
    }

    async fn default_title(&mut self, cfg: &Config) -> Result<&TitleData, Error> {
        if self.nsal_default.is_none() {
            self.nsal_default = Some(title_data(cfg, &cfg.nsal_default_url, None).await?);
        }
        Ok(self.nsal_default.as_ref().expect("set above"))
    }

    /// Title, user and `http://xboxlive.com` tokens, re-authorizing when any has expired.
    pub async fn sisu(
        &mut self,
        cfg: &Config,
        live_access_token: &str,
    ) -> Result<SisuTokens, Error> {
        if let Some(s) = self
            .sisu
            .as_ref()
            .filter(|s| s.title.valid() && s.user.valid() && s.authorization.valid())
        {
            return Ok(s.clone());
        }
        let device = self.ensure_device(cfg).await?;
        let sisu_url = cfg.sisu_authorize_url.clone();
        let policy = match self.default_title(cfg).await {
            Ok(t) => t.resolve(&sisu_url).map(|(_, p)| p).unwrap_or_default(),
            Err(e) => {
                log::warn!(
                    "NSAL default title data unavailable ({e}); signing SISU with the auth policy"
                );
                SignaturePolicy::default()
            }
        };
        let tokens = match sisu_authorize(
            cfg,
            &self.client_id,
            live_access_token,
            &device,
            &self.key,
            &policy,
        )
        .await
        {
            // A stale cached device token: mint a new device once and retry. Account-level
            // refusals (a known XErr such as "no profile" or "suspended") are not retried: a new
            // device would not help, and XASD rate-limits device creation, which is why the
            // device is cached in the first place.
            Err(Error::Denied(ref msg)) if self.device.is_some() && !msg.contains("(XErr ") => {
                self.device = None;
                let device = self.ensure_device(cfg).await?;
                sisu_authorize(
                    cfg,
                    &self.client_id,
                    live_access_token,
                    &device,
                    &self.key,
                    &policy,
                )
                .await?
            }
            r => r?,
        };
        self.xsts
            .insert(XBOX_LIVE_RP.into(), tokens.authorization.clone());
        self.sisu = Some(tokens.clone());
        Ok(tokens)
    }

    /// XSTS token for a relying party, cached until expiry.
    pub async fn xsts(
        &mut self,
        cfg: &Config,
        live_access_token: &str,
        relying_party: &str,
    ) -> Result<XasToken, Error> {
        if let Some(t) = self.xsts.get(relying_party).filter(|t| t.valid()) {
            return Ok(t.clone());
        }
        let sisu = self.sisu(cfg, live_access_token).await?;
        if relying_party == XBOX_LIVE_RP {
            return Ok(sisu.authorization);
        }
        let device = self.ensure_device(cfg).await?;
        let t = xsts_authorize(cfg, relying_party, &sisu, &device, &self.key).await?;
        self.xsts.insert(relying_party.into(), t.clone());
        Ok(t)
    }

    /// Relying party for a service URL via NSAL (`current` title first, then `default`), with a
    /// fallback when NSAL is unreachable or has no match.
    pub async fn relying_party_for(
        &mut self,
        cfg: &Config,
        live_access_token: &str,
        url: &str,
        fallback: &str,
    ) -> Result<String, Error> {
        if self.nsal_current.is_none() {
            let auth = self.xsts(cfg, live_access_token, XBOX_LIVE_RP).await?;
            match title_data(cfg, &cfg.nsal_current_url, Some((&auth, &self.key))).await {
                Ok(t) => self.nsal_current = Some(t),
                Err(e) => log::warn!("NSAL current title data unavailable: {e}"),
            }
        }
        if let Some((rp, _)) = self.nsal_current.as_ref().and_then(|t| t.resolve(url)) {
            return Ok(rp);
        }
        // Generic xboxlive.com matches from the default data are fine; anything else would be
        // a guess, so prefer the known relying party.
        if let Ok(t) = self.default_title(cfg).await
            && let Some((rp, _)) = t.resolve(url)
            && (rp == XBOX_LIVE_RP || fallback.is_empty())
        {
            return Ok(rp);
        }
        log::debug!("no NSAL relying party for {url}; using {fallback}");
        Ok(fallback.to_string())
    }
}
