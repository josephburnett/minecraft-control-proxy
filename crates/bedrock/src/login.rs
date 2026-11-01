//! The Login packet's connection request, client data and identity.
//!
//! Ported from gophertunnel v1.63.0 `minecraft/protocol/login/{request,data}.go` and the login parts
//! of `dial.go`, `listener.go` and `minecraft/service`.
//!
//! # Wire form
//!
//! The `Login` packet carries the client protocol (i32 big endian) and the connection request as a
//! varuint32-prefixed byte array (see `packets::Login`). The connection request is:
//!
//! ```text
//! i32 LE length, JSON "certificate"     i32 LE length, client data JWT
//! ```
//!
//! The JSON takes one of two shapes:
//!
//! - **Token form** (1.26.10 and later): `{"Certificate":"<JSON string {\"chain\":[...]}>",
//!   "AuthenticationType":0,"Token":"<multiplayer token>"}`. The multiplayer token is an OIDC JWT
//!   issued by Minecraft services (`/api/v1.0/multiplayer/session/start`) whose `cpk` claim is the
//!   client's P-384 public key; its other claims are the identity (`xid`, `xname`, `mid`, `tid`,
//!   `ipt`, optional `leguuid`). Servers verify it against the JWKS published by the issuer found
//!   through discovery. Real clients and gophertunnel also send the legacy Xbox chain in
//!   `Certificate` (prefixed with a self-signed link), which servers may use for `titleId`.
//! - **Legacy form**: `{"chain":[...]}`: a self-signed single JWT (offline) or a three-link chain
//!   rooted at Mojang's public key whose last link carries `extraData` (the identity).
//!
//! The client data JWT is ES384-signed with the client key (`cpk` in the token form, the last
//! `identityPublicKey` of the chain in the legacy form).
//!
//! # Identity-bound client data fields
//!
//! The proxy reuses the connecting client's client data for its own upstream login (design doc:
//! "only identity-bound fields are the proxy's"). From gophertunnel's behaviour and the claims
//! involved, these fields are identity- or connection-bound and are rewritten by
//! [`upstream_client_data`]:
//!
//! - `ServerAddress`: the address the client dialed (gophertunnel `defaultClientData` always sets it
//!   to the dialed address). Upstream gets the real upstream address.
//! - `ThirdPartyName`: gophertunnel always sets it to the identity's display name. Upstream gets the
//!   proxy account's display name.
//! - `PlayFabId`: the PlayFab id of the signed-in account (the token's `mid` claim identifies the
//!   same account). Replaced with the proxy's when known.
//! - `PlatformOnlineId`, `PlatformUserId`, `PlatformOfflineId`: platform account identifiers of the
//!   connecting device's signed-in user. Kept when the proxy's account is the client's account
//!   (same XUID), cleared otherwise so the server never sees one account's platform ids under
//!   another account.
//! - `DeviceOS` and `GameVersion`: gophertunnel's `setAndroidData` forces Android and the
//!   protocol's game version for authenticated logins because the legacy chain's `titleId` is the
//!   Android title. Kept by default; [`UpstreamOptions::device_os`] and
//!   [`UpstreamOptions::game_version`] override them (the session layer does for online logins).
//! - `PlayFabId` is always lowercased (gophertunnel lowercases it; PlayFab issues uppercase hex).
//!
//! Everything else (skin, device model, device id, language, UI profile, GUI scale, input modes,
//! self-signed id, client random id, game version, unknown future fields) is forwarded unchanged.
//! The key-bound parts (JWT signatures, `x5u`, `cpk`) are always the proxy's.

use crate::jwt::{self, Jws, KeyPair};
use p384::ecdsa::VerifyingKey;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "login: {}", self.0)
    }
}

impl std::error::Error for Error {}

impl From<jwt::Error> for Error {
    fn from(e: jwt::Error) -> Self {
        Error(e.0)
    }
}

fn err<T>(msg: impl Into<String>) -> Result<T, Error> {
    Err(Error(msg.into()))
}

/// Audience of the multiplayer token.
pub const MULTIPLAYER_AUDIENCE: &str = "api://auth-minecraft-services/multiplayer";

/// Mojang's legacy chain root key (base64 SPKI DER), from gophertunnel `login/request.go`.
pub const MOJANG_PUBLIC_KEY: &str = "MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAECRXueJeTDqNRRgJi/vlRufByu/2G0i2Ebt6YMar5QX/R0DIIyrJMcUpruK4QveTfJSTp3Shlq4Gk34cD/4GUWwkv0DVuzeuB+tXija7HBxii03NHDbPAD0AKnLr2wdAp";

/// Discovery endpoint for a client build; its `result.serviceEnvironments.auth.prod.issuer` is
/// the token issuer, whose `/.well-known/openid-configuration` names the JWKS URL.
pub fn discovery_url(game_version: &str) -> String {
    format!(
        "https://client.discovery.minecraft-services.net/api/v1.0/discovery/MinecraftPE/builds/{game_version}"
    )
}

/// Leeway for `exp`/`nbf` checks (seconds).
const TIME_LEEWAY: i64 = 60;

// ---------------------------------------------------------------------------------------------
// Identity and client data
// ---------------------------------------------------------------------------------------------

/// Identity of a player (gophertunnel `login.IdentityData`). The serde form is the legacy chain's
/// `extraData` object.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IdentityData {
    #[serde(rename = "XUID", default)]
    pub xuid: String,
    #[serde(rename = "identity", default)]
    pub identity: String,
    #[serde(rename = "displayName", default)]
    pub display_name: String,
    #[serde(rename = "titleId", default, skip_serializing_if = "String::is_empty")]
    pub title_id: String,
    /// From the token's `tid` claim; not part of `extraData`.
    #[serde(skip)]
    pub playfab_title_id: String,
    /// From the token's `mid` claim; not part of `extraData`.
    #[serde(skip)]
    pub playfab_id: String,
}

impl IdentityData {
    /// The UUID a server derives for a token login without `leguuid`: an MD5 (version 3) UUID of
    /// `"pocket-auth-1-xuid:" + xuid` (gophertunnel `identityFromXUID`).
    pub fn uuid_from_xuid(xuid: &str) -> uuid::Uuid {
        let mut data = b"pocket-auth-1-xuid:".to_vec();
        data.extend_from_slice(xuid.as_bytes());
        let mut b = md5(&data);
        b[6] = (b[6] & 0x0f) | 0x30;
        b[8] = (b[8] & 0x3f) | 0x80;
        uuid::Uuid::from_bytes(b)
    }

    fn from_token_claims(c: &Map<String, Value>) -> IdentityData {
        let s = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let xuid = s("xid");
        let mut identity = s("leguuid");
        if identity.is_empty() && !xuid.is_empty() {
            identity = IdentityData::uuid_from_xuid(&xuid).to_string();
        }
        IdentityData {
            xuid,
            identity,
            display_name: s("xname"),
            title_id: String::new(),
            playfab_title_id: s("tid"),
            playfab_id: s("mid"),
        }
    }
}

/// A skin animation frame set (gophertunnel `login.SkinAnimation`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SkinAnimation {
    #[serde(rename = "Frames")]
    pub frames: f64,
    #[serde(rename = "Image")]
    pub image: String,
    #[serde(rename = "ImageHeight")]
    pub image_height: i64,
    #[serde(rename = "ImageWidth")]
    pub image_width: i64,
    #[serde(rename = "Type")]
    pub kind: i64,
    #[serde(rename = "AnimationExpression")]
    pub animation_expression: i64,
}

/// A persona piece (gophertunnel `login.PersonaPiece`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonaPiece {
    #[serde(rename = "IsDefault")]
    pub default: bool,
    #[serde(rename = "PackId")]
    pub pack_id: String,
    #[serde(rename = "PieceId")]
    pub piece_id: String,
    #[serde(rename = "PieceType")]
    pub piece_type: String,
    #[serde(rename = "ProductId")]
    pub product_id: String,
}

/// Tint colours of a persona piece (gophertunnel `login.PersonaPieceTintColour`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonaPieceTintColour {
    #[serde(rename = "Colors")]
    pub colours: Vec<String>,
    #[serde(rename = "PieceType")]
    pub piece_type: String,
}

/// Client data claims (gophertunnel `login.ClientData`), field names and JSON keys exact.
/// Unknown keys are preserved in `extra`. For forwarding, prefer the raw claim map
/// ([`ParsedRequest::client_data_raw`]): it keeps numbers exactly as the client sent them.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientData {
    #[serde(rename = "AnimatedImageData")]
    pub animated_image_data: Vec<SkinAnimation>,
    #[serde(rename = "CapeData")]
    pub cape_data: String,
    #[serde(rename = "CapeId")]
    pub cape_id: String,
    #[serde(rename = "CapeImageHeight")]
    pub cape_image_height: i64,
    #[serde(rename = "CapeImageWidth")]
    pub cape_image_width: i64,
    #[serde(rename = "CapeOnClassicSkin")]
    pub cape_on_classic_skin: bool,
    #[serde(rename = "ClientRandomId")]
    pub client_random_id: i64,
    #[serde(rename = "CurrentInputMode")]
    pub current_input_mode: i64,
    #[serde(rename = "DefaultInputMode")]
    pub default_input_mode: i64,
    #[serde(rename = "DeviceModel")]
    pub device_model: String,
    #[serde(rename = "DeviceOS")]
    pub device_os: i64,
    #[serde(rename = "DeviceId")]
    pub device_id: String,
    #[serde(rename = "GameVersion")]
    pub game_version: String,
    #[serde(rename = "GuiScale")]
    pub gui_scale: i64,
    #[serde(rename = "FilterProfanity")]
    pub filter_profanity: bool,
    #[serde(rename = "ClientEditorConnectionIntent")]
    pub client_editor_connection_intent: i64,
    #[serde(rename = "ClientIsEditorCapable")]
    pub client_is_editor_capable: bool,
    #[serde(rename = "LanguageCode")]
    pub language_code: String,
    #[serde(rename = "PersonaSkin")]
    pub persona_skin: bool,
    #[serde(rename = "PlatformOfflineId")]
    pub platform_offline_id: String,
    #[serde(rename = "PlatformOnlineId")]
    pub platform_online_id: String,
    #[serde(rename = "PlatformUserId", skip_serializing_if = "String::is_empty")]
    pub platform_user_id: String,
    #[serde(rename = "PremiumSkin")]
    pub premium_skin: bool,
    #[serde(rename = "SelfSignedId")]
    pub self_signed_id: String,
    #[serde(rename = "ServerAddress")]
    pub server_address: String,
    #[serde(rename = "SkinAnimationData")]
    pub skin_animation_data: String,
    #[serde(rename = "SkinData")]
    pub skin_data: String,
    #[serde(rename = "SkinGeometryData")]
    pub skin_geometry: String,
    #[serde(rename = "SkinGeometryDataEngineVersion")]
    pub skin_geometry_version: String,
    #[serde(rename = "SkinId")]
    pub skin_id: String,
    #[serde(rename = "PlayFabId")]
    pub playfab_id: String,
    #[serde(rename = "SkinImageHeight")]
    pub skin_image_height: i64,
    #[serde(rename = "SkinImageWidth")]
    pub skin_image_width: i64,
    #[serde(rename = "SkinResourcePatch")]
    pub skin_resource_patch: String,
    #[serde(rename = "SkinColor")]
    pub skin_colour: String,
    #[serde(rename = "ArmSize")]
    pub arm_size: String,
    #[serde(rename = "PersonaPieces")]
    pub persona_pieces: Vec<PersonaPiece>,
    #[serde(rename = "PieceTintColors")]
    pub piece_tint_colours: Vec<PersonaPieceTintColour>,
    #[serde(rename = "ThirdPartyName")]
    pub third_party_name: String,
    #[serde(rename = "ThirdPartyNameOnly", skip_serializing_if = "Option::is_none")]
    pub third_party_name_only: Option<bool>,
    #[serde(rename = "UIProfile")]
    pub ui_profile: i64,
    #[serde(rename = "TrustedSkin")]
    pub trusted_skin: bool,
    #[serde(rename = "OverrideSkin")]
    pub override_skin: bool,
    #[serde(rename = "CompatibleWithClientSideChunkGen")]
    pub compatible_with_client_side_chunk_gen: bool,
    #[serde(rename = "MaxViewDistance")]
    pub max_view_distance: i64,
    #[serde(rename = "MemoryTier")]
    pub memory_tier: i64,
    #[serde(rename = "PlatformType")]
    pub platform_type: i64,
    #[serde(rename = "GraphicsMode")]
    pub graphics_mode: i64,
    #[serde(rename = "PartyId")]
    pub party_id: String,
    #[serde(rename = "IsPartyLeader")]
    pub party_leader: bool,
    #[serde(rename = "ProfileHash")]
    pub profile_hash: String,
    #[serde(rename = "Nonce", skip_serializing_if = "String::is_empty")]
    pub nonce: String,
    /// Keys not modelled above, preserved for forwarding.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ClientData {
    pub fn from_claims(claims: &Map<String, Value>) -> Result<ClientData, Error> {
        serde_json::from_value(Value::Object(claims.clone()))
            .map_err(|e| Error(format!("client data: {e}")))
    }

    pub fn to_claims(&self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Connection request
// ---------------------------------------------------------------------------------------------

/// The connection request carried in the Login packet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConnectionRequest {
    /// Certificate chain (JWTs). May be `[""]` (gophertunnel offline token form) or empty.
    pub chain: Vec<String>,
    /// `AuthenticationType` (token form only): 0 full, 1 guest, 2 self-signed.
    pub authentication_type: u8,
    /// Multiplayer token (token form only; empty in the legacy form).
    pub token: String,
    /// `true` for the legacy `{"chain":[...]}` JSON shape.
    pub legacy: bool,
    /// The client data JWT.
    pub client_data_jwt: String,
}

impl ConnectionRequest {
    pub fn encode(&self) -> Vec<u8> {
        let chain = json!({ "chain": self.chain });
        let cert = if self.legacy {
            chain.to_string()
        } else {
            // Same keys as gophertunnel's MarshalJSON (key order is not significant).
            let mut m = Map::new();
            m.insert("Certificate".into(), Value::String(chain.to_string()));
            m.insert(
                "AuthenticationType".into(),
                Value::from(self.authentication_type),
            );
            m.insert("Token".into(), Value::String(self.token.clone()));
            Value::Object(m).to_string()
        };
        let mut out = Vec::with_capacity(cert.len() + self.client_data_jwt.len() + 8);
        out.extend_from_slice(&(cert.len() as i32).to_le_bytes());
        out.extend_from_slice(cert.as_bytes());
        out.extend_from_slice(&(self.client_data_jwt.len() as i32).to_le_bytes());
        out.extend_from_slice(self.client_data_jwt.as_bytes());
        out
    }

    pub fn decode(data: &[u8]) -> Result<ConnectionRequest, Error> {
        let mut r = crate::codec::Reader::new(data);
        let n = r.i32().map_err(|e| Error(e.to_string()))?;
        if n <= 0 {
            return err(format!("invalid chain length {n}"));
        }
        let cert = r.take(n as usize).map_err(|e| Error(e.to_string()))?;
        let n = r.i32().map_err(|e| Error(e.to_string()))?;
        if n < 0 {
            return err(format!("invalid client data length {n}"));
        }
        let raw = r.take(n as usize).map_err(|e| Error(e.to_string()))?;
        if !r.is_empty() {
            return err(format!("{} unread bytes", r.remaining()));
        }
        let v: Map<String, Value> =
            serde_json::from_slice(cert).map_err(|e| Error(format!("certificate json: {e}")))?;
        let strings = |v: Option<&Value>| -> Vec<String> {
            v.and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|s| s.as_str().unwrap_or("").to_string())
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut req = ConnectionRequest {
            client_data_jwt: String::from_utf8_lossy(raw).into_owned(),
            ..Default::default()
        };
        match v.get("Certificate") {
            Some(Value::String(s)) if !s.is_empty() => {
                let inner: Map<String, Value> = serde_json::from_str(s)
                    .map_err(|e| Error(format!("certificate string json: {e}")))?;
                req.chain = strings(inner.get("chain"));
            }
            Some(Value::Object(inner)) => req.chain = strings(inner.get("chain")),
            _ => {
                req.chain = strings(v.get("chain"));
                req.legacy = !v.contains_key("Token") && !v.contains_key("AuthenticationType");
            }
        }
        req.authentication_type = v
            .get("AuthenticationType")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u8;
        req.token = v
            .get("Token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(req)
    }
}

/// How the client's identity was presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentitySource {
    /// Multiplayer token (not yet verified against the JWKS).
    Token,
    /// Legacy chain; `mojang_rooted` when the chain verified up to Mojang's key.
    LegacyChain { mojang_rooted: bool },
}

/// What a connecting client sent, parsed. The client data signature has been checked against the
/// client key; the identity claims are *not* trusted until [`TokenVerifier::verify`] (token) or
/// `mojang_rooted` (legacy) says so.
#[derive(Debug, Clone)]
pub struct ParsedRequest {
    pub request: ConnectionRequest,
    pub source: IdentitySource,
    /// Claimed identity.
    pub identity: IdentityData,
    /// The client's P-384 key (ECDH peer key for the client leg).
    pub client_key: VerifyingKey,
    pub client_data: ClientData,
    /// Client data claims exactly as sent.
    pub client_data_raw: Map<String, Value>,
}

/// Parse a connection request from a connecting client (listener side).
pub fn parse_request(data: &[u8]) -> Result<ParsedRequest, Error> {
    parse_request_at(data, jwt::now_unix())
}

/// [`parse_request`] at a given unix time (for tests).
pub fn parse_request_at(data: &[u8], now: i64) -> Result<ParsedRequest, Error> {
    let request = ConnectionRequest::decode(data)?;
    if request.authentication_type == 1 {
        return err("guest authentication is not supported");
    }
    let (source, identity, client_key) = if !request.token.is_empty() {
        let tok = Jws::parse(&request.token)?;
        let cpk = tok
            .claim_str("cpk")
            .ok_or_else(|| Error("token has no cpk".into()))?;
        let key = jwt::parse_public_key_b64(cpk)?;
        (
            IdentitySource::Token,
            IdentityData::from_token_claims(&tok.claims),
            key,
        )
    } else {
        let root = jwt::parse_public_key_b64(MOJANG_PUBLIC_KEY)?;
        let (identity, key, rooted) = verify_legacy_chain(&request.chain, &root, now)?;
        (
            IdentitySource::LegacyChain {
                mojang_rooted: rooted,
            },
            identity,
            key,
        )
    };
    let cd = Jws::parse(&request.client_data_jwt)?;
    cd.verify_es384(&client_key)
        .map_err(|e| Error(format!("client data: {}", e.0)))?;
    let client_data = ClientData::from_claims(&cd.claims)?;
    Ok(ParsedRequest {
        request,
        source,
        identity,
        client_key,
        client_data,
        client_data_raw: cd.claims,
    })
}

/// Verify a legacy chain (gophertunnel `parseLegacyChain`). Each link is verified with the key
/// from the previous link's `identityPublicKey` (the first with its own `x5u`). Returns the
/// identity from the last link, the final key (client key) and whether the chain is rooted at
/// `root` (Mojang's key for Xbox-authenticated chains).
pub fn verify_legacy_chain(
    chain: &[String],
    root: &VerifyingKey,
    now: i64,
) -> Result<(IdentityData, VerifyingKey, bool), Error> {
    let first = chain
        .first()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error("empty chain".into()))?;
    let jws = Jws::parse(first)?;
    let mut key = jwt::parse_public_key_b64(
        jws.x5u()
            .ok_or_else(|| Error("chain[0] has no x5u".into()))?,
    )?;
    if chain.len() != 1 && chain.len() != 3 {
        return err(format!("unexpected chain length {}", chain.len()));
    }
    let mut rooted = false;
    let mut last = Map::new();
    for (i, link) in chain.iter().enumerate() {
        let jws = Jws::parse(link)?;
        jws.verify_es384(&key)
            .map_err(|e| Error(format!("chain[{i}]: {}", e.0)))?;
        jws.check_time(now, TIME_LEEWAY)
            .map_err(|e| Error(format!("chain[{i}]: {}", e.0)))?;
        if i > 0 && chain.len() == 3 && jws.claim_str("iss") != Some("Mojang") {
            return err(format!("chain[{i}]: issuer is not Mojang"));
        }
        if let Some(next) = jws.claim_str("identityPublicKey") {
            let next = jwt::parse_public_key_b64(next)?;
            if i == 0 && chain.len() == 3 {
                rooted = next == *root;
            }
            key = next;
        }
        last = jws.claims;
    }
    let identity: IdentityData = serde_json::from_value(
        last.get("extraData")
            .cloned()
            .ok_or_else(|| Error("chain has no extraData".into()))?,
    )
    .map_err(|e| Error(format!("extraData: {e}")))?;
    if chain.len() == 3 && rooted != !identity.xuid.is_empty() {
        return err("identity data must have an XUID exactly when rooted at Mojang");
    }
    Ok((identity, key, rooted))
}

// ---------------------------------------------------------------------------------------------
// Encoding (dialer side)
// ---------------------------------------------------------------------------------------------

/// Standard exp/nbf claims (±6 h, as gophertunnel).
fn time_claims(now: i64) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("exp".into(), Value::from(now + 6 * 3600));
    m.insert("nbf".into(), Value::from(now - 6 * 3600));
    m
}

fn sign_client_data(key: &KeyPair, client_data: &Map<String, Value>) -> String {
    jwt::sign_es384(key, &Value::Object(client_data.clone()), &[])
}

/// Token-form request for an online login (gophertunnel `login.Encode` with `legacy = false`).
///
/// `minecraft_chain` is the Xbox/Minecraft chain (the `chain` array returned by
/// `multiplayer.minecraft.net/authentication`) when the auth layer provides it; the proxy then
/// prepends its self-signed link exactly as gophertunnel does. Without it the certificate chain is
/// `[""]` (the only chain-less shape gophertunnel produces).
pub fn encode_token_request(
    key: &KeyPair,
    token: &str,
    minecraft_chain: Option<&[String]>,
    client_data: &Map<String, Value>,
) -> Vec<u8> {
    encode_token_request_at(key, token, minecraft_chain, client_data, jwt::now_unix())
}

pub fn encode_token_request_at(
    key: &KeyPair,
    token: &str,
    minecraft_chain: Option<&[String]>,
    client_data: &Map<String, Value>,
    now: i64,
) -> Vec<u8> {
    let chain = match minecraft_chain {
        Some(c) if !c.is_empty() => {
            let x5u = Jws::parse(&c[0])
                .ok()
                .and_then(|j| j.x5u().map(str::to_string))
                .unwrap_or_default();
            let mut claims = time_claims(now);
            claims.insert("identityPublicKey".into(), Value::String(x5u));
            claims.insert("certificateAuthority".into(), Value::Bool(true));
            let mut v = vec![jwt::sign_es384(key, &Value::Object(claims), &[])];
            v.extend_from_slice(c);
            v
        }
        _ => vec![String::new()],
    };
    ConnectionRequest {
        chain,
        authentication_type: 0,
        token: token.to_string(),
        legacy: false,
        client_data_jwt: sign_client_data(key, client_data),
    }
    .encode()
}

/// Self-signed request for offline-mode servers (gophertunnel `login.EncodeOffline`).
/// `legacy = true` produces the pre-1.26.10 single-link chain with `extraData`; `false` produces a
/// self-signed multiplayer token with a `[""]` chain and `AuthenticationType` 2.
pub fn encode_offline_request(
    key: &KeyPair,
    identity: &IdentityData,
    client_data: &Map<String, Value>,
    legacy: bool,
) -> Vec<u8> {
    encode_offline_request_at(key, identity, client_data, legacy, jwt::now_unix())
}

pub fn encode_offline_request_at(
    key: &KeyPair,
    identity: &IdentityData,
    client_data: &Map<String, Value>,
    legacy: bool,
    now: i64,
) -> Vec<u8> {
    let key_b64 = key.public_b64();
    let mut claims = time_claims(now);
    let mut req = ConnectionRequest {
        authentication_type: 2,
        client_data_jwt: sign_client_data(key, client_data),
        ..Default::default()
    };
    if legacy {
        claims.insert(
            "extraData".into(),
            serde_json::to_value(identity).unwrap_or(Value::Null),
        );
        claims.insert("identityPublicKey".into(), Value::String(key_b64));
        req.chain = vec![jwt::sign_es384(key, &Value::Object(claims), &[])];
        req.legacy = true;
    } else {
        claims.insert("aud".into(), Value::String(MULTIPLAYER_AUDIENCE.into()));
        // Key order of gophertunnel's tokenClaims: ipt, mid, tid, cpk, xid, xname, leguuid.
        claims.insert("ipt".into(), Value::String(String::new()));
        claims.insert("mid".into(), Value::String(identity.playfab_id.clone()));
        claims.insert(
            "tid".into(),
            Value::String(identity.playfab_title_id.clone()),
        );
        claims.insert("cpk".into(), Value::String(key_b64));
        claims.insert("xid".into(), Value::String(identity.xuid.clone()));
        claims.insert("xname".into(), Value::String(identity.display_name.clone()));
        if !identity.identity.is_empty() {
            claims.insert("leguuid".into(), Value::String(identity.identity.clone()));
        }
        req.chain = vec![String::new()];
        req.token = jwt::sign_es384(key, &Value::Object(claims), &[]);
    }
    req.encode()
}

/// How the proxy authenticates upstream.
#[derive(Debug, Clone)]
pub enum UpstreamAuth {
    /// Online: a multiplayer token minted for the proxy's session key, the proxy account's
    /// identity, and optionally the Minecraft chain.
    Token {
        token: String,
        identity: IdentityData,
        minecraft_chain: Option<Vec<String>>,
    },
    /// Offline-mode server: self-signed.
    Offline {
        identity: IdentityData,
        legacy: bool,
    },
}

impl UpstreamAuth {
    pub fn identity(&self) -> &IdentityData {
        match self {
            UpstreamAuth::Token { identity, .. } | UpstreamAuth::Offline { identity, .. } => {
                identity
            }
        }
    }
}

/// Options for building the upstream login.
#[derive(Debug, Clone, Default)]
pub struct UpstreamOptions {
    /// Upstream address as dialed, `host:port` (becomes `ServerAddress`).
    pub server_address: String,
    /// Force `DeviceOS` (gophertunnel forces Android, 1, for chain logins). `None` keeps the
    /// client's value.
    pub device_os: Option<i64>,
    /// Force `GameVersion` (gophertunnel `setAndroidData` sets it to the protocol's version
    /// alongside `DeviceOS`). `None` keeps the client's value.
    pub game_version: Option<String>,
}

/// Rewrite the identity-bound fields of the connecting client's client data for the upstream
/// login (see the module docs for the list and rationale). `client_xuid` is the connecting
/// client's XUID (empty if unknown/offline).
pub fn upstream_client_data(
    client_raw: &Map<String, Value>,
    client_xuid: &str,
    proxy: &IdentityData,
    opts: &UpstreamOptions,
) -> Map<String, Value> {
    let mut m = client_raw.clone();
    m.insert(
        "ServerAddress".into(),
        Value::String(opts.server_address.clone()),
    );
    m.insert(
        "ThirdPartyName".into(),
        Value::String(proxy.display_name.clone()),
    );
    if !proxy.playfab_id.is_empty() {
        m.insert("PlayFabId".into(), Value::String(proxy.playfab_id.clone()));
    }
    // PlayFab ids are issued as uppercase hex; gophertunnel lowercases them (dial.go) and its
    // `ClientData.Validate` rejects anything that is not lowercase hex.
    if let Some(Value::String(id)) = m.get_mut("PlayFabId") {
        *id = id.to_ascii_lowercase();
    }
    let same_account = !proxy.xuid.is_empty() && proxy.xuid == client_xuid;
    if !same_account {
        for k in ["PlatformOnlineId", "PlatformOfflineId"] {
            if m.contains_key(k) {
                m.insert(k.into(), Value::String(String::new()));
            }
        }
        m.remove("PlatformUserId");
    }
    if let Some(os) = opts.device_os {
        m.insert("DeviceOS".into(), Value::from(os));
    }
    if let Some(v) = &opts.game_version {
        m.insert("GameVersion".into(), Value::String(v.clone()));
    }
    // The client data JWT must not carry anything that binds to the client's key.
    m.remove("exp");
    m.remove("nbf");
    m
}

/// Build the upstream connection request from the connecting client's parsed login: reuse its
/// client data with identity-bound fields replaced, signed with the proxy's session key.
pub fn build_upstream_request(
    client: &ParsedRequest,
    key: &KeyPair,
    auth: &UpstreamAuth,
    opts: &UpstreamOptions,
) -> Vec<u8> {
    let data = upstream_client_data(
        &client.client_data_raw,
        &client.identity.xuid,
        auth.identity(),
        opts,
    );
    match auth {
        UpstreamAuth::Token {
            token,
            minecraft_chain,
            ..
        } => encode_token_request(key, token, minecraft_chain.as_deref(), &data),
        UpstreamAuth::Offline { identity, legacy } => {
            encode_offline_request(key, identity, &data, *legacy)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Token verification (listener side)
// ---------------------------------------------------------------------------------------------

/// One JSON Web Key we can verify with.
#[derive(Debug, Clone, PartialEq)]
pub enum Jwk {
    Rsa { kid: String, n: Vec<u8>, e: Vec<u8> },
    Ec384 { kid: String, key: VerifyingKey },
}

impl Jwk {
    pub fn kid(&self) -> &str {
        match self {
            Jwk::Rsa { kid, .. } | Jwk::Ec384 { kid, .. } => kid,
        }
    }
}

/// A JSON Web Key Set.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Jwks {
    pub keys: Vec<Jwk>,
}

impl Jwks {
    /// Parse a JWKS document. Keys of unsupported types are skipped.
    pub fn parse(json: &str) -> Result<Jwks, Error> {
        let v: Value = serde_json::from_str(json).map_err(|e| Error(format!("jwks json: {e}")))?;
        let mut keys = Vec::new();
        for k in v
            .get("keys")
            .and_then(Value::as_array)
            .ok_or_else(|| Error("jwks has no keys".into()))?
        {
            let s = |f: &str| k.get(f).and_then(Value::as_str).unwrap_or("");
            let kid = s("kid").to_string();
            match s("kty") {
                "RSA" => {
                    let (Ok(n), Ok(e)) = (jwt::b64url_decode(s("n")), jwt::b64url_decode(s("e")))
                    else {
                        continue;
                    };
                    keys.push(Jwk::Rsa { kid, n, e });
                }
                "EC" if s("crv") == "P-384" => {
                    let (Ok(x), Ok(y)) = (jwt::b64url_decode(s("x")), jwt::b64url_decode(s("y")))
                    else {
                        continue;
                    };
                    if x.len() != 48 || y.len() != 48 {
                        continue;
                    }
                    let mut sec1 = vec![4u8];
                    sec1.extend_from_slice(&x);
                    sec1.extend_from_slice(&y);
                    if let Ok(key) = VerifyingKey::from_sec1_bytes(&sec1) {
                        keys.push(Jwk::Ec384 { kid, key });
                    }
                }
                _ => {}
            }
        }
        Ok(Jwks { keys })
    }

    fn knows(&self, kid: &str) -> bool {
        self.keys.iter().any(|k| k.kid() == kid)
    }

    /// Verify a JWS signature with the matching key (by `kid` when present).
    pub fn verify(&self, jws: &Jws) -> Result<(), Error> {
        let kid = jws.kid();
        for k in &self.keys {
            if kid.is_some_and(|kid| kid != k.kid()) {
                continue;
            }
            let ok = match (k, jws.alg()) {
                (Jwk::Rsa { n, e, .. }, "RS256") => jws.verify_rs256(n, e).is_ok(),
                (Jwk::Ec384 { key, .. }, "ES384") => jws.verify_es384(key).is_ok(),
                _ => false,
            };
            if ok {
                return Ok(());
            }
        }
        err("token signature does not match any JWKS key")
    }
}

/// `result.serviceEnvironments.auth.prod.issuer` from a discovery response.
pub fn discovery_issuer(json: &str) -> Result<String, Error> {
    let v: Value = serde_json::from_str(json).map_err(|e| Error(format!("discovery json: {e}")))?;
    v.pointer("/result/serviceEnvironments/auth/prod/issuer")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| Error("discovery has no auth issuer".into()))
}

/// `jwks_uri` from an OpenID configuration document.
pub fn openid_jwks_uri(json: &str) -> Result<String, Error> {
    let v: Value = serde_json::from_str(json).map_err(|e| Error(format!("openid json: {e}")))?;
    v.get("jwks_uri")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| Error("openid configuration has no jwks_uri".into()))
}

/// Verify a multiplayer token against a key set: signature, issuer, audience and validity
/// window. Returns the trusted identity and the bound client key (`cpk`).
pub fn verify_token(
    token: &str,
    jwks: &Jwks,
    issuer: &str,
    now: i64,
) -> Result<(IdentityData, VerifyingKey), Error> {
    let jws = Jws::parse(token)?;
    jwks.verify(&jws)?;
    let norm = |s: &str| s.trim_end_matches('/').to_string();
    if norm(jws.claim_str("iss").unwrap_or("")) != norm(issuer) {
        return err(format!(
            "token issuer {:?} is not {issuer:?}",
            jws.claim_str("iss")
        ));
    }
    let aud_ok = match jws.claims.get("aud") {
        Some(Value::String(s)) => s == MULTIPLAYER_AUDIENCE,
        Some(Value::Array(a)) => a.iter().any(|v| v.as_str() == Some(MULTIPLAYER_AUDIENCE)),
        _ => false,
    };
    if !aud_ok {
        return err("token audience is not the multiplayer audience");
    }
    if jws.claims.get("exp").is_none() {
        return err("token has no exp");
    }
    jws.check_time(now, TIME_LEEWAY)?;
    let key = jwt::parse_public_key_b64(
        jws.claim_str("cpk")
            .ok_or_else(|| Error("token has no cpk".into()))?,
    )?;
    let identity = IdentityData::from_token_claims(&jws.claims);
    if identity.xuid.is_empty() {
        return err("token has no XUID");
    }
    Ok((identity, key))
}

/// Async JWKS fetch, injected so tests stay offline. The session layer supplies one built on the
/// `http` crate (discovery -> openid configuration -> jwks).
pub type JwksFetcher =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Jwks, String>> + Send>> + Send + Sync>;

/// Caching verifier for client tokens. Keys are fetched on first use and refetched when a token
/// names an unknown `kid` and the cache is older than `refresh`.
pub struct TokenVerifier {
    issuer: String,
    fetch: JwksFetcher,
    refresh: Duration,
    cache: tokio::sync::Mutex<Option<(Jwks, Instant)>>,
}

impl TokenVerifier {
    pub fn new(issuer: impl Into<String>, fetch: JwksFetcher) -> TokenVerifier {
        TokenVerifier {
            issuer: issuer.into(),
            fetch,
            refresh: Duration::from_secs(30 * 60),
            cache: tokio::sync::Mutex::new(None),
        }
    }

    async fn keys_for(&self, kid: Option<&str>) -> Result<Jwks, Error> {
        let mut g = self.cache.lock().await;
        let stale = match &*g {
            None => true,
            Some((jwks, at)) => kid.is_some_and(|k| !jwks.knows(k)) && at.elapsed() >= self.refresh,
        };
        if stale {
            let jwks = (self.fetch)()
                .await
                .map_err(|e| Error(format!("fetch jwks: {e}")))?;
            *g = Some((jwks, Instant::now()));
        }
        Ok(g.as_ref().map(|(j, _)| j.clone()).unwrap_or_default())
    }

    /// Verify the identity of a parsed request. Token logins are checked against the JWKS and
    /// the token's `cpk` must be the key that signed the client data. Legacy logins are trusted
    /// only when rooted at Mojang's key.
    pub async fn verify(&self, parsed: &ParsedRequest) -> Result<IdentityData, Error> {
        self.verify_at(parsed, jwt::now_unix()).await
    }

    pub async fn verify_at(&self, parsed: &ParsedRequest, now: i64) -> Result<IdentityData, Error> {
        match parsed.source {
            IdentitySource::Token => {
                let kid = Jws::parse(&parsed.request.token)?.kid().map(str::to_string);
                let jwks = self.keys_for(kid.as_deref()).await?;
                let (identity, key) =
                    verify_token(&parsed.request.token, &jwks, &self.issuer, now)?;
                if key != parsed.client_key {
                    return err("token cpk does not match the client key");
                }
                Ok(identity)
            }
            IdentitySource::LegacyChain { mojang_rooted } => {
                if mojang_rooted && !parsed.identity.xuid.is_empty() {
                    Ok(parsed.identity.clone())
                } else {
                    err("client is not authenticated with Xbox Live")
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// MD5 (for the XUID-derived UUID only; not used for security)
// ---------------------------------------------------------------------------------------------

fn md5(input: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32)
        .collect();
    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..].copy_from_slice(&d0.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_790_000_000;

    fn sample_client_data() -> Map<String, Value> {
        // Shaped like a real Windows client's claims (values shortened).
        let v: Value = serde_json::from_str(r##"{
            "AnimatedImageData": [{"AnimationExpression": 0, "Frames": 1.0, "Image": "AAAA", "ImageHeight": 1, "ImageWidth": 1, "Type": 1}],
            "ArmSize": "wide",
            "CapeData": "",
            "CapeId": "",
            "CapeImageHeight": 0,
            "CapeImageWidth": 0,
            "CapeOnClassicSkin": false,
            "ClientRandomId": -3543537211234554321,
            "CompatibleWithClientSideChunkGen": true,
            "CurrentInputMode": 1,
            "DefaultInputMode": 1,
            "DeviceId": "a4f365bb1e04459bbe4cb3cbf9d546e0",
            "DeviceModel": "Micro-Star International Co., Ltd. MS-7C02",
            "DeviceOS": 7,
            "GameVersion": "1.26.60",
            "GraphicsMode": 1,
            "GuiScale": -1,
            "IsEditorMode": false,
            "IsPartyLeader": false,
            "LanguageCode": "en_US",
            "MaxViewDistance": 96,
            "MemoryTier": 5,
            "OverrideSkin": false,
            "PartyId": "",
            "PersonaPieces": [{"IsDefault": true, "PackId": "c18e65aa-7b21-4637-9b63-8ad63622ef01", "PieceId": "8f96d1f8-e9bb-40d2-acc8-eb79746c5d7c", "PieceType": "persona_body", "ProductId": ""}],
            "PersonaSkin": true,
            "PieceTintColors": [{"Colors": ["#0", "#0", "#0", "#0"], "PieceType": "persona_eyes"}],
            "PlatformOfflineId": "",
            "PlatformOnlineId": "12345678901234567",
            "PlatformType": 0,
            "PlayFabId": "1a2b3c4d5e6f7a8b",
            "PremiumSkin": false,
            "ProfileHash": "abc",
            "SelfSignedId": "6f8a9e2b-5f68-4b0f-a5b1-1f0f6d0b2c3d",
            "ServerAddress": "127.0.0.1:19132",
            "SkinAnimationData": "",
            "SkinColor": "#ffb37b62",
            "SkinData": "AAAAAA==",
            "SkinGeometryData": "e30=",
            "SkinGeometryDataEngineVersion": "MS4xNC4w",
            "SkinId": "skin-id",
            "SkinImageHeight": 1,
            "SkinImageWidth": 1,
            "SkinResourcePatch": "e30=",
            "ThirdPartyName": "RealPlayer",
            "TrustedSkin": true,
            "UIProfile": 0,
            "FutureField": {"nested": [1, 2, 3]}
        }"##).unwrap();
        v.as_object().unwrap().clone()
    }

    fn proxy_identity() -> IdentityData {
        IdentityData {
            xuid: "2535400000000001".into(),
            identity: String::new(),
            display_name: "ProxyAcct".into(),
            title_id: String::new(),
            playfab_title_id: "20CA2".into(),
            playfab_id: "ffeeddccbbaa9988".into(),
        }
    }

    /// Fake Minecraft-services signer: an ES384 JWKS key.
    fn service_jwks(service: &KeyPair) -> Jwks {
        let der = service.public_der();
        let (x, y) = der[der.len() - 96..].split_at(48);
        let doc = json!({"keys": [
            {"kty": "RSA", "kid": "other", "n": "AQAB", "e": "AQAB"},
            {"kty": "EC", "crv": "P-384", "kid": "svc1",
             "x": jwt::b64url(x), "y": jwt::b64url(y)}
        ]});
        Jwks::parse(&doc.to_string()).unwrap()
    }

    const ISSUER: &str = "https://authorization.franchise.minecraft-services.net";

    fn service_token(service: &KeyPair, client: &KeyPair, now: i64) -> String {
        let claims = json!({
            "ipt": "PlayFab", "mid": "1a2b3c4d5e6f7a8b", "tid": "20CA2",
            "cpk": client.public_b64(), "xid": "2535412345678901", "xname": "RealPlayer",
            "iss": ISSUER, "aud": MULTIPLAYER_AUDIENCE, "exp": now + 3600, "nbf": now - 60, "iat": now
        });
        jwt::sign_es384(service, &claims, &[("kid", Value::String("svc1".into()))])
    }

    #[test]
    fn md5_known() {
        assert_eq!(
            md5(b"")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "d41d8cd98f00b204e9800998ecf8427e"
        );
        assert_eq!(
            md5(b"The quick brown fox jumps over the lazy dog")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
        let u = IdentityData::uuid_from_xuid("2535412345678901");
        assert_eq!(u.get_version_num(), 3);
    }

    #[test]
    fn offline_legacy_round_trip() {
        let key = KeyPair::generate();
        let id = IdentityData {
            xuid: String::new(),
            identity: "0b3b6e2e-9a7c-4a8e-9a37-0d3a5c1f8e11".into(),
            display_name: "Steve".into(),
            ..Default::default()
        };
        let cd = sample_client_data();
        let bytes = encode_offline_request_at(&key, &id, &cd, true, NOW);
        let req = ConnectionRequest::decode(&bytes).unwrap();
        assert!(req.legacy);
        assert_eq!(req.chain.len(), 1);
        assert_eq!(req.encode(), bytes);
        let p = parse_request_at(&bytes, NOW).unwrap();
        assert_eq!(
            p.source,
            IdentitySource::LegacyChain {
                mojang_rooted: false
            }
        );
        assert_eq!(p.identity.display_name, "Steve");
        assert_eq!(p.identity.identity, id.identity);
        assert_eq!(p.client_key, key.verifying());
        assert_eq!(p.client_data_raw, cd);
        // Expired chain is rejected.
        assert!(parse_request_at(&bytes, NOW + 7 * 3600).is_err());
    }

    #[test]
    fn offline_token_round_trip() {
        let key = KeyPair::generate();
        let id = IdentityData {
            xuid: String::new(),
            identity: "0b3b6e2e-9a7c-4a8e-9a37-0d3a5c1f8e11".into(),
            display_name: "Alex".into(),
            ..Default::default()
        };
        let bytes = encode_offline_request_at(&key, &id, &sample_client_data(), false, NOW);
        let req = ConnectionRequest::decode(&bytes).unwrap();
        assert!(!req.legacy);
        assert_eq!(req.authentication_type, 2);
        assert_eq!(req.chain, vec![String::new()]);
        assert_eq!(req.encode(), bytes);
        let p = parse_request_at(&bytes, NOW).unwrap();
        assert_eq!(p.source, IdentitySource::Token);
        assert_eq!(p.identity.display_name, "Alex");
        assert_eq!(p.identity.identity, id.identity);
        assert_eq!(p.client_key, key.verifying());
    }

    #[test]
    fn real_shaped_client_request_and_verification() {
        let service = KeyPair::generate();
        let client = KeyPair::generate();
        let token = service_token(&service, &client, NOW);
        // A three-link legacy chain alongside the token, as real clients send.
        let fake_chain = vec![jwt::sign_es384(
            &client,
            &json!({"identityPublicKey": client.public_b64(), "certificateAuthority": true, "exp": NOW + 10, "nbf": NOW - 10}),
            &[],
        )];
        let bytes = encode_token_request_at(
            &client,
            &token,
            Some(&fake_chain),
            &sample_client_data(),
            NOW,
        );
        let p = parse_request_at(&bytes, NOW).unwrap();
        assert_eq!(p.source, IdentitySource::Token);
        assert_eq!(p.request.chain.len(), 2);
        assert_eq!(p.identity.xuid, "2535412345678901");
        assert_eq!(p.identity.playfab_id, "1a2b3c4d5e6f7a8b");
        assert_eq!(
            p.identity.identity,
            IdentityData::uuid_from_xuid("2535412345678901").to_string()
        );
        assert_eq!(p.client_data.device_os, 7);
        assert_eq!(p.client_data.language_code, "en_US");
        assert_eq!(p.client_data.persona_pieces[0].piece_type, "persona_body");
        assert_eq!(p.client_data.piece_tint_colours[0].colours.len(), 4);
        assert!(p.client_data.extra.contains_key("FutureField"));
        assert!(p.client_data.extra.contains_key("IsEditorMode"));
        // Typed round trip keeps unknown keys.
        let back = ClientData::from_claims(&p.client_data.to_claims()).unwrap();
        assert_eq!(back, p.client_data);

        // Verification with injected JWKS.
        let jwks = service_jwks(&service);
        let fetches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let f2 = fetches.clone();
        let jwks2 = jwks.clone();
        let fetcher: JwksFetcher = Arc::new(move || {
            f2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let j = jwks2.clone();
            Box::pin(async move { Ok(j) })
        });
        let v = TokenVerifier::new(format!("{ISSUER}/"), fetcher);
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let id = rt.block_on(v.verify_at(&p, NOW)).unwrap();
        assert_eq!(id.xuid, "2535412345678901");
        assert_eq!(id.display_name, "RealPlayer");
        rt.block_on(v.verify_at(&p, NOW)).unwrap();
        assert_eq!(fetches.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Expired.
        assert!(rt.block_on(v.verify_at(&p, NOW + 7200)).is_err());
        // Wrong issuer.
        assert!(verify_token(&token, &jwks, "https://evil.example", NOW).is_err());
        // Signed by someone else.
        let forged = service_token(&KeyPair::generate(), &client, NOW);
        assert!(verify_token(&forged, &jwks, ISSUER, NOW).is_err());
        // Token bound to another key but client data signed by the client: parse fails because
        // the client data signature does not match the cpk.
        let other = KeyPair::generate();
        let mismatched = encode_token_request_at(
            &client,
            &service_token(&service, &other, NOW),
            None,
            &sample_client_data(),
            NOW,
        );
        assert!(parse_request_at(&mismatched, NOW).is_err());
    }

    #[test]
    fn legacy_chain_rooted_at_test_root() {
        let root = KeyPair::generate();
        let inter = KeyPair::generate();
        let client = KeyPair::generate();
        let link0 = jwt::sign_es384(
            &client,
            &json!({"identityPublicKey": root.public_b64(), "certificateAuthority": true, "exp": NOW + 10, "nbf": NOW - 10}),
            &[],
        );
        let link1 = jwt::sign_es384(
            &root,
            &json!({"identityPublicKey": inter.public_b64(), "iss": "Mojang", "exp": NOW + 10, "nbf": NOW - 10}),
            &[],
        );
        let link2 = jwt::sign_es384(
            &inter,
            &json!({"identityPublicKey": client.public_b64(), "iss": "Mojang", "exp": NOW + 10, "nbf": NOW - 10,
                    "extraData": {"XUID": "2535412345678901", "identity": "0b3b6e2e-9a7c-4a8e-9a37-0d3a5c1f8e11", "displayName": "RealPlayer", "titleId": "896928775"}}),
            &[],
        );
        let chain = vec![link0, link1, link2];
        let (id, key, rooted) = verify_legacy_chain(&chain, &root.verifying(), NOW).unwrap();
        assert!(rooted);
        assert_eq!(id.title_id, "896928775");
        assert_eq!(key, client.verifying());
        // Same chain against Mojang's real key: not rooted, so the XUID claim is rejected.
        let mojang = jwt::parse_public_key_b64(MOJANG_PUBLIC_KEY).unwrap();
        assert!(verify_legacy_chain(&chain, &mojang, NOW).is_err());
        // Broken link.
        let mut bad = chain.clone();
        bad.swap(1, 2);
        assert!(verify_legacy_chain(&bad, &root.verifying(), NOW).is_err());
    }

    #[test]
    fn upstream_login_rewrites_only_identity_fields() {
        let client = KeyPair::generate();
        let service = KeyPair::generate();
        let token = service_token(&service, &client, NOW);
        let bytes = encode_token_request_at(&client, &token, None, &sample_client_data(), NOW);
        let parsed = parse_request_at(&bytes, NOW).unwrap();

        let proxy_key = KeyPair::generate();
        let proxy_token = service_token(&service, &proxy_key, NOW);
        let auth = UpstreamAuth::Token {
            token: proxy_token.clone(),
            identity: proxy_identity(),
            minecraft_chain: None,
        };
        let opts = UpstreamOptions {
            server_address: "realm.example.net:19132".into(),
            device_os: None,
            game_version: None,
        };
        let up = build_upstream_request(&parsed, &proxy_key, &auth, &opts);
        let p2 = parse_request_at(&up, NOW).unwrap();
        assert_eq!(p2.request.token, proxy_token);
        assert_eq!(p2.client_key, proxy_key.verifying());
        let mut a = parsed.client_data_raw.clone();
        let b = p2.client_data_raw.clone();
        assert_eq!(b["ServerAddress"], "realm.example.net:19132");
        assert_eq!(b["ThirdPartyName"], "ProxyAcct");
        assert_eq!(b["PlayFabId"], "ffeeddccbbaa9988");
        assert_eq!(b["PlatformOnlineId"], "");
        for k in [
            "ServerAddress",
            "ThirdPartyName",
            "PlayFabId",
            "PlatformOnlineId",
        ] {
            a.remove(k);
        }
        let mut b2 = b.clone();
        for k in [
            "ServerAddress",
            "ThirdPartyName",
            "PlayFabId",
            "PlatformOnlineId",
        ] {
            b2.remove(k);
        }
        assert_eq!(a, b2, "all other fields forwarded unchanged");

        // Same account keeps platform ids.
        let mut same = proxy_identity();
        same.xuid = "2535412345678901".into();
        let m = upstream_client_data(&parsed.client_data_raw, &parsed.identity.xuid, &same, &opts);
        assert_eq!(m["PlatformOnlineId"], "12345678901234567");

        // Offline upstream.
        let off = UpstreamAuth::Offline {
            identity: IdentityData {
                display_name: "Steve".into(),
                identity: "0b3b6e2e-9a7c-4a8e-9a37-0d3a5c1f8e11".into(),
                ..Default::default()
            },
            legacy: true,
        };
        let up = build_upstream_request(&parsed, &proxy_key, &off, &opts);
        let p3 = parse_request_at(&up, jwt::now_unix()).unwrap();
        assert_eq!(p3.identity.display_name, "Steve");
        assert_eq!(p3.client_data_raw["ThirdPartyName"], "Steve");
    }

    #[test]
    fn upstream_login_lowercases_playfab_and_forces_android_version() {
        let client = KeyPair::generate();
        let service = KeyPair::generate();
        let token = service_token(&service, &client, NOW);
        let bytes = encode_token_request_at(&client, &token, None, &sample_client_data(), NOW);
        let parsed = parse_request_at(&bytes, NOW).unwrap();
        let proxy_key = KeyPair::generate();
        let mut id = proxy_identity();
        id.playfab_id = "FFEEDDCCBBAA9988".into();
        let auth = UpstreamAuth::Token {
            token: service_token(&service, &proxy_key, NOW),
            identity: id,
            minecraft_chain: None,
        };
        let opts = UpstreamOptions {
            server_address: "example.net:19132".into(),
            device_os: Some(1),
            game_version: Some(crate::protocol::GAME_VERSION.into()),
        };
        let up = build_upstream_request(&parsed, &proxy_key, &auth, &opts);
        let p = parse_request_at(&up, NOW).unwrap();
        assert_eq!(p.client_data_raw["PlayFabId"], "ffeeddccbbaa9988");
        assert_eq!(p.client_data_raw["DeviceOS"], 1);
        assert_eq!(
            p.client_data_raw["GameVersion"],
            crate::protocol::GAME_VERSION
        );

        // Without a proxy PlayFab id the client's is kept, still lowercased; no forcing.
        let mut raw = parsed.client_data_raw.clone();
        raw.insert("PlayFabId".into(), Value::String("ABCDEF0123456789".into()));
        raw.insert("GameVersion".into(), Value::String("1.26.61".into()));
        let mut nopf = proxy_identity();
        nopf.playfab_id.clear();
        let m = upstream_client_data(
            &raw,
            "",
            &nopf,
            &UpstreamOptions {
                server_address: "x:1".into(),
                device_os: None,
                game_version: None,
            },
        );
        assert_eq!(m["PlayFabId"], "abcdef0123456789");
        assert_eq!(m["GameVersion"], "1.26.61");
        assert_eq!(m["DeviceOS"], 7);
    }

    #[test]
    fn malformed_requests() {
        assert!(ConnectionRequest::decode(&[]).is_err());
        assert!(ConnectionRequest::decode(&[0, 0, 0, 0]).is_err());
        assert!(ConnectionRequest::decode(&[5, 0, 0, 0, b'{', b'}']).is_err());
        let key = KeyPair::generate();
        let bytes = encode_offline_request_at(
            &key,
            &IdentityData::default(),
            &sample_client_data(),
            true,
            NOW,
        );
        for cut in 0..bytes.len() {
            assert!(parse_request_at(&bytes[..cut], NOW).is_err());
        }
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(ConnectionRequest::decode(&extra).is_err());
    }

    #[test]
    fn discovery_helpers() {
        let d = json!({"result": {"serviceEnvironments": {"auth": {"prod": {"issuer": ISSUER, "serviceUri": "https://x"}}}}});
        assert_eq!(discovery_issuer(&d.to_string()).unwrap(), ISSUER);
        assert_eq!(
            openid_jwks_uri(r#"{"jwks_uri":"https://k/jwks"}"#).unwrap(),
            "https://k/jwks"
        );
        assert!(discovery_url("1.26.60").ends_with("/builds/1.26.60"));
    }
}
