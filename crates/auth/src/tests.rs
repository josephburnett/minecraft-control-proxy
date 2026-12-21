//! Flow tests against a local scripted HTTP server. Each test encodes the exact requests we
//! expect (path, headers, body) and replays recorded-shape JSON responses.

use std::sync::{Arc, Mutex};

use http::testing::{Canned, Recorded, TestServer};
use p256::ecdsa::signature::Verifier as _;
use serde_json::{Value, json};

use crate::util::{format_rfc3339, now_unix, random_uuid};
use crate::xbox::{SignaturePolicy, TitleData};
use crate::*;

const UHS: &str = "1234567890123456789";
const XUID: &str = "2535405290000000";
const GAMERTAG: &str = "Bridge Tester";

fn temp_cache() -> CacheDir {
    CacheDir(std::env::temp_dir().join(format!("mcbridge-auth-test-{}", random_uuid().unwrap())))
}

fn test_config(srv: &TestServer) -> Config {
    Config {
        realm_join_deadline: std::time::Duration::from_secs(10),
        live_device_code_url: srv.url("/live/oauth20_connect.srf"),
        live_token_url: srv.url("/live/oauth20_token.srf"),
        xbl_user_authenticate_url: srv.url("/xbl/user/authenticate"),
        device_authenticate_url: srv.url("/device/device/authenticate"),
        sisu_authorize_url: srv.url("/sisu/authorize"),
        xsts_authorize_url: srv.url("/xsts/xsts/authorize"),
        nsal_default_url: srv.url("/nsal/titles/default/endpoints?type=1"),
        nsal_current_url: srv.url("/nsal/titles/current/endpoints"),
        discovery_base: srv.url("/discovery"),
        playfab_base: Some(srv.url("/playfab")),
        minecraft_chain_url: srv.url("/mp/authentication"),
        bedrock_realms_fallback: srv.url("/realms-fallback"),
        minecraft_services_base: srv.url("/mcs"),
        session_server_base: srv.url("/session"),
        java_realms_base: srv.url("/pcrealms"),
        ..Config::default()
    }
}

fn future(secs: i64) -> String {
    format_rfc3339(now_unix() + secs)
}

/// Xbox token wire object.
fn xas(token: &str, claims: Value) -> Value {
    json!({
        "IssueInstant": future(0),
        "NotAfter": future(3600),
        "Token": token,
        "DisplayClaims": claims,
    })
}

fn write_live_cache(cache: &CacheDir, edition: &str, expires_in: i64) {
    let file = json!({
        "live": {
            "client_id": if edition == "java" { live::JAVA_CLIENT_ID } else { live::BEDROCK_CLIENT_ID },
            "access_token": "cached-access",
            "refresh_token": "cached-refresh",
            "expires_at": now_unix() + expires_in,
        }
    });
    crate::util::write_cache(&cache.file(edition), &file).unwrap();
}

/// Verify an Xbox `Signature` header against the request it was sent with.
fn verify_signature(r: &Recorded, jwk: &Value, policy: &SignaturePolicy) {
    use base64::Engine as _;
    let sig = base64::engine::general_purpose::STANDARD
        .decode(r.header("signature").expect("Signature header"))
        .unwrap();
    assert_eq!(sig.len(), 4 + 8 + 64);
    assert_eq!(
        u32::from_be_bytes(sig[..4].try_into().unwrap()),
        policy.version
    );
    let filetime = u64::from_be_bytes(sig[4..12].try_into().unwrap());
    let now_ft = (now_unix() as u64) * 10_000_000 + 116_444_736_000_000_000;
    assert!(
        filetime.abs_diff(now_ft) < 600 * 10_000_000,
        "timestamp is near now"
    );
    let header = |n: &str| r.header(n).map(str::to_owned);
    let input = policy.signing_input(&r.method, &r.target, &header, &r.body, filetime);
    let mut sec1 = vec![4u8];
    sec1.extend(jwt::b64url_decode(jwk["x"].as_str().unwrap()).unwrap());
    sec1.extend(jwt::b64url_decode(jwk["y"].as_str().unwrap()).unwrap());
    let vk = p256::ecdsa::VerifyingKey::from_sec1_bytes(&sec1).unwrap();
    let s = p256::ecdsa::Signature::from_slice(&sig[12..]).unwrap();
    vk.verify(&input, &s)
        .expect("Xbox request signature verifies");
}

type Seen = Arc<Mutex<Vec<(String, String)>>>;

fn recorded_prompt() -> (Prompt, Seen) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let p: Prompt =
        Box::new(move |uri: &str, code: &str| s.lock().unwrap().push((uri.into(), code.into())));
    (p, seen)
}

// ---- Live -------------------------------------------------------------------------------

#[tokio::test]
async fn live_device_code_flow() {
    let srv = TestServer::start().await;
    let cfg = test_config(&srv);
    srv.route(
        "POST",
        "/live/oauth20_connect.srf",
        Canned::json(
            200,
            &json!({"user_code": "ABCD-EFGH", "device_code": "dev-123", "verification_uri": "https://www.microsoft.com/link",
                    "expires_in": 900, "interval": 0}),
        ),
    );
    srv.route(
        "POST",
        "/live/oauth20_token.srf",
        Canned::json(400, &json!({"error": "authorization_pending"})),
    );
    srv.route(
        "POST",
        "/live/oauth20_token.srf",
        Canned::json(200, &json!({"token_type": "bearer", "expires_in": 86400, "scope": live::SCOPE,
                                  "access_token": "EwA-access", "refresh_token": "M.C-refresh", "user_id": "u"})),
    );
    let (prompt, seen) = recorded_prompt();
    let t = live::obtain(&cfg, live::BEDROCK_CLIENT_ID, None, Some(&prompt))
        .await
        .unwrap();
    assert_eq!(t.access_token, "EwA-access");
    assert_eq!(t.refresh_token, "M.C-refresh");
    assert!(t.valid());
    assert_eq!(
        *seen.lock().unwrap(),
        [(
            "https://www.microsoft.com/link".to_string(),
            "ABCD-EFGH".to_string()
        )]
    );

    let start = &srv.requests_to("POST", "/live/oauth20_connect.srf")[0];
    assert_eq!(
        start.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(
        start.form(),
        [
            ("client_id".to_string(), "0000000048183522".to_string()),
            (
                "scope".into(),
                "service::user.auth.xboxlive.com::MBI_SSL".into()
            ),
            ("response_type".into(), "device_code".into()),
        ]
    );
    let polls = srv.requests_to("POST", "/live/oauth20_token.srf");
    assert_eq!(polls.len(), 2);
    assert_eq!(
        polls[0].form(),
        [
            ("client_id".to_string(), "0000000048183522".to_string()),
            ("device_code".into(), "dev-123".into()),
            (
                "grant_type".into(),
                "urn:ietf:params:oauth:grant-type:device_code".into()
            ),
        ]
    );
}

#[tokio::test]
async fn live_declined() {
    let srv = TestServer::start().await;
    let cfg = test_config(&srv);
    srv.route(
        "POST",
        "/live/oauth20_connect.srf",
        Canned::json(200, &json!({"user_code": "X", "device_code": "d", "verification_uri": "https://u", "expires_in": 60, "interval": 0})),
    );
    srv.route(
        "POST",
        "/live/oauth20_token.srf",
        Canned::json(400, &json!({"error": "authorization_declined"})),
    );
    let (prompt, _) = recorded_prompt();
    let err = live::obtain(&cfg, live::BEDROCK_CLIENT_ID, None, Some(&prompt))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Denied(_)), "{err:?}");
}

#[tokio::test]
async fn no_cache_and_no_prompt_requires_interaction() {
    let srv = TestServer::start().await;
    let cache = temp_cache();
    let err = bedrock::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InteractionRequired { .. }), "{err:?}");
    let err = java::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InteractionRequired { .. }), "{err:?}");
    assert!(
        srv.requests().is_empty(),
        "no network traffic without a token"
    );
}

#[tokio::test]
async fn expired_token_is_refreshed() {
    let srv = TestServer::start().await;
    let cfg = test_config(&srv);
    srv.route(
        "POST",
        "/live/oauth20_token.srf",
        Canned::json(200, &json!({"access_token": "fresh", "expires_in": "3600"})),
    );
    let old = live::LiveToken {
        client_id: live::BEDROCK_CLIENT_ID.into(),
        access_token: "old".into(),
        refresh_token: "r1".into(),
        expires_at: now_unix() - 10,
    };
    let t = live::obtain(&cfg, live::BEDROCK_CLIENT_ID, Some(old), None)
        .await
        .unwrap();
    assert_eq!(t.access_token, "fresh");
    assert_eq!(t.refresh_token, "r1", "refresh token kept when not rotated");
    let r = &srv.requests()[0];
    assert_eq!(r.header("user-agent"), Some(live::XAL_USER_AGENT));
    assert_eq!(
        r.form(),
        [
            ("grant_type".to_string(), "refresh_token".to_string()),
            ("refresh_token".into(), "r1".into()),
            ("scope".into(), live::SCOPE.into()),
            ("client_id".into(), live::BEDROCK_CLIENT_ID.into()),
        ]
    );
}

#[tokio::test]
async fn revoked_refresh_token_requires_interaction() {
    let srv = TestServer::start().await;
    let cfg = test_config(&srv);
    srv.route(
        "POST",
        "/live/oauth20_token.srf",
        Canned::json(
            400,
            &json!({"error": "invalid_grant", "error_description": "expired"}),
        ),
    );
    let old = live::LiveToken {
        client_id: live::BEDROCK_CLIENT_ID.into(),
        access_token: "old".into(),
        refresh_token: "r1".into(),
        expires_at: 0,
    };
    let err = live::obtain(&cfg, live::BEDROCK_CLIENT_ID, Some(old), None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InteractionRequired { .. }), "{err:?}");
}

// ---- Bedrock ------------------------------------------------------------------------------

fn bedrock_routes(srv: &TestServer) {
    srv.route(
        "POST",
        "/device/device/authenticate",
        Canned::json(
            200,
            &xas(
                "device-token",
                json!({"xdi": {"did": "F700000000000001", "dcs": "0"}}),
            ),
        ),
    );
    srv.route(
        "GET",
        "/nsal/titles/default/endpoints",
        Canned::json(
            200,
            &json!({
                "EndPoints": [
                    {"Protocol": "https", "Host": "*.xboxlive.com", "HostType": "wildcard", "RelyingParty": "http://xboxlive.com", "TokenType": "JWT", "SignaturePolicyIndex": 0},
                    {"Protocol": "http", "Host": "127.0.0.1", "HostType": "fqdn", "Path": "/sisu/authorize", "RelyingParty": "http://sisu.xboxlive.com/", "TokenType": "JWT", "SignaturePolicyIndex": 1},
                ],
                "SignaturePolicies": [
                    {"Version": 1, "SupportedAlgorithms": ["ES256"], "MaxBodyBytes": 8192},
                    {"Version": 1, "SupportedAlgorithms": ["ES256"], "MaxBodyBytes": 2147483647},
                ],
            }),
        ),
    );
    srv.route(
        "POST",
        "/sisu/authorize",
        Canned::json(
            200,
            &json!({
                "DeviceToken": "device-token",
                "TitleToken": xas("title-token", json!({"xti": {"tid": "1739947436"}})),
                "UserToken": xas("user-token", json!({"xui": [{"uhs": UHS}]})),
                "AuthorizationToken": xas("auth-token", json!({"xui": [{"gtg": GAMERTAG, "xid": XUID, "uhs": UHS, "agg": "Adult", "prv": "185 254"}]})),
                "WebPage": "https://sisu.xboxlive.com/client/v33/default/view/index.html",
                "Sandbox": "RETAIL",
                "UseModernGamertag": true,
                "Flow": "",
            }),
        ),
    );
    srv.route(
        "GET",
        "/nsal/titles/current/endpoints",
        Canned::json(
            200,
            &json!({
                "EndPoints": [
                    {"Protocol": "http", "Host": "127.0.0.1", "HostType": "fqdn", "Path": "/playfab/Client/LoginWithXbox", "RelyingParty": "https://b980a380.minecraft.playfabapi.com/", "TokenType": "JWT"},
                    {"Protocol": "http", "Host": "127.0.0.1", "HostType": "fqdn", "Path": "/mp/authentication", "RelyingParty": "https://multiplayer.minecraft.net/", "TokenType": "JWT"},
                ],
                "SignaturePolicies": [],
            }),
        ),
    );
    srv.route(
        "POST",
        "/xsts/xsts/authorize",
        Canned::json(200, &xas("xsts-token", json!({"xui": [{"uhs": UHS}]}))),
    );
    srv.route(
        "GET",
        "/discovery/api/v1.0/discovery/MinecraftPE/builds/1.26.60",
        Canned::json(
            200,
            &json!({"result": {"serviceEnvironments": {
                "auth": {"prod": {"serviceUri": srv.url("/franchise"), "issuer": srv.url("/franchise"), "playfabTitleId": "20CA2", "eduPlayFabTitleId": "6955F"}},
                "realms_frontend_bedrock_legacy": {"prod": {"serviceUri": srv.url("/realms")}},
            }, "supportedEnvironments": {"1.26.60": ["prod"]}}}),
        ),
    );
    srv.route(
        "POST",
        "/playfab/Client/LoginWithXbox",
        Canned::json(
            200,
            &json!({"code": 200, "status": "OK", "data": {
                "SessionTicket": "PLAYFAB-TICKET", "PlayFabId": "ABCDEF0123456789", "NewlyCreated": false,
                "LastLoginTime": "2026-10-31T12:00:00Z",
                "EntityToken": {"EntityToken": "entity", "TokenExpiration": future(86400), "Entity": {"Id": "E1", "Type": "title_player_account"}},
            }}),
        ),
    );
    srv.route(
        "POST",
        "/franchise/api/v1.0/session/start",
        Canned::json(
            200,
            &json!({"result": {
                "authorizationHeader": "MCToken eyJhbGciOiJSUzI1NiJ9.eyJwbWlkIjoiMDAwMDAwMDAtMDAwMC0wMDAwLTAwMDAtMDAwMDAwMDAwMDA3In0.sig",
                "validUntil": future(3600),
                "treatments": ["mc-sunsetting_1"],
                "configurations": {"minecraft": {"id": "Minecraft", "parameters": {}}},
                "treatmentContext": "",
            }}),
        ),
    );
}

fn multiplayer_token_for(cpk: &str) -> String {
    let claims = json!({
        "ipt": "PlayFab", "mid": "ABCDEF0123456789", "tid": "20CA2", "cpk": cpk,
        "xid": XUID, "xname": GAMERTAG, "iss": "https://authorization.franchise.minecraft-services.net",
        "aud": "api://auth-minecraft-services/multiplayer", "exp": now_unix() + 3600, "nbf": now_unix() - 60, "iat": now_unix(),
    });
    format!(
        "{}.{}.sig",
        jwt::b64url_encode(br#"{"alg":"RS256","kid":"k1","typ":"JWT"}"#),
        jwt::b64url_encode(claims.to_string().as_bytes())
    )
}

#[tokio::test]
async fn bedrock_login_identity_and_multiplayer_token() {
    let srv = TestServer::start().await;
    let cache = temp_cache();
    write_live_cache(&cache, "bedrock", 3600);
    bedrock_routes(&srv);
    let session_key = jwt::generate_p384().unwrap();
    let spki = jwt::p384_spki_der(session_key.verifying_key());
    let cpk = jwt::b64_encode(&spki);
    let token = multiplayer_token_for(&cpk);
    srv.route(
        "POST",
        "/franchise/api/v1.0/multiplayer/session/start",
        Canned::json(200, &json!({"result": {"issuedAt": future(0), "signedToken": token, "validUntil": future(3600)}})),
    );

    let account = bedrock::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap();
    assert_eq!(
        account.identity(),
        &bedrock::Identity {
            xuid: XUID.into(),
            display_name: GAMERTAG.into(),
            identity: identity_from_xuid(XUID),
        }
    );

    // Device token request: signed with the auth policy, Android device, JWK proof key.
    let dev = &srv.requests_to("POST", "/device/device/authenticate")[0];
    assert_eq!(dev.header("x-xbl-contract-version"), Some("1"));
    assert_eq!(
        dev.header("user-agent"),
        Some("XAL Android 2025.04.20250326.000")
    );
    assert_eq!(dev.header("content-type"), Some("application/json"));
    let body = dev.json();
    assert_eq!(body["RelyingParty"], "http://auth.xboxlive.com");
    assert_eq!(body["TokenType"], "JWT");
    let props = &body["Properties"];
    assert_eq!(props["AuthMethod"], "ProofOfPossession");
    assert_eq!(props["DeviceType"], "Android");
    assert_eq!(props["Version"], "13");
    let id = props["Id"].as_str().unwrap();
    assert!(
        id.starts_with('{')
            && id.ends_with('}')
            && uuid::Uuid::parse_str(&id[1..id.len() - 1]).is_ok()
    );
    let jwk = props["ProofKey"].clone();
    assert_eq!(jwk["kty"], "EC");
    assert_eq!(jwk["crv"], "P-256");
    assert_eq!(jwk["alg"], "ES256");
    assert_eq!(jwk["use"], "sig");
    assert_eq!(
        jwt::b64url_decode(jwk["x"].as_str().unwrap())
            .unwrap()
            .len(),
        32
    );
    verify_signature(dev, &jwk, &SignaturePolicy::default());

    // NSAL default is public: no Authorization, no Signature.
    let nsal = &srv.requests_to("GET", "/nsal/titles/default/endpoints")[0];
    assert_eq!(nsal.query(), Some("type=1"));
    assert_eq!(nsal.header("x-xbl-contract-version"), Some("1"));
    assert_eq!(nsal.header("authorization"), None);

    // SISU authorize: exact body, signed with NSAL policy #1.
    let sisu = &srv.requests_to("POST", "/sisu/authorize")[0];
    assert_eq!(
        sisu.json(),
        json!({
            "AccessToken": "t=cached-access",
            "AppId": "0000000048183522",
            "DeviceToken": "device-token",
            "Sandbox": "RETAIL",
            "UseModernGamertag": true,
            "SiteName": "user.auth.xboxlive.com",
            "RelyingParty": "http://xboxlive.com",
            "ProofKey": jwk,
        })
    );
    assert_eq!(sisu.header("user-agent"), Some(live::XAL_USER_AGENT));
    verify_signature(
        sisu,
        &jwk,
        &SignaturePolicy {
            version: 1,
            max_body_bytes: 2147483647,
            extra_headers: vec![],
        },
    );

    // The cache now holds the device proof key and token, mode 0600.
    let cached: Value =
        serde_json::from_slice(&std::fs::read(cache.file("bedrock")).unwrap()).unwrap();
    assert_eq!(cached["device"]["token"]["token"], "device-token");
    assert!(cached["device"]["proof_key"].as_str().is_some());
    assert!(uuid::Uuid::parse_str(cached["minecraft_device_id"].as_str().unwrap()).is_ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(cache.file("bedrock"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Multiplayer token for the session key (SEC1 input is accepted and converted to SPKI).
    let got = account
        .multiplayer_token(&session_key.verifying_key().to_sec1_bytes())
        .await
        .unwrap();
    assert_eq!(got, token);
    let claims = bedrock::parse_multiplayer_token(&got).unwrap();
    assert_eq!(claims.xuid, XUID);
    assert_eq!(claims.display_name, GAMERTAG);
    assert_eq!(claims.client_public_key, cpk);
    assert_eq!(claims.identity, account.identity().identity);
    assert_eq!(claims.audience, "api://auth-minecraft-services/multiplayer");

    // NSAL current: authenticated with the xboxlive.com token and signed.
    let cur = &srv.requests_to("GET", "/nsal/titles/current/endpoints")[0];
    assert_eq!(
        cur.header("authorization"),
        Some(format!("XBL3.0 x={UHS};auth-token").as_str())
    );
    verify_signature(cur, &jwk, &SignaturePolicy::default());

    // XSTS for the PlayFab relying party resolved through NSAL, signed.
    let xsts = srv.requests_to("POST", "/xsts/xsts/authorize");
    assert_eq!(xsts.len(), 1);
    assert_eq!(
        xsts[0].json(),
        json!({
            "RelyingParty": "https://b980a380.minecraft.playfabapi.com/",
            "TokenType": "JWT",
            "Properties": {"SandboxId": "RETAIL", "DeviceToken": "device-token", "TitleToken": "title-token", "UserTokens": ["user-token"]},
        })
    );
    assert_eq!(xsts[0].header("x-xbl-contract-version"), Some("1"));
    verify_signature(&xsts[0], &jwk, &SignaturePolicy::default());

    // Discovery.
    let disc = &srv.requests_to(
        "GET",
        "/discovery/api/v1.0/discovery/MinecraftPE/builds/1.26.60",
    )[0];
    assert_eq!(disc.header("user-agent"), Some("libhttpclient/1.0.0.0"));
    assert_eq!(disc.header("content-type"), Some("application/json"));

    // PlayFab.
    let pf = &srv.requests_to("POST", "/playfab/Client/LoginWithXbox")[0];
    assert_eq!(
        pf.json(),
        json!({"TitleId": "20CA2", "CreateAccount": true, "XboxToken": format!("XBL3.0 x={UHS};xsts-token")})
    );
    assert_eq!(pf.header("authorization"), None);

    // minecraft-services session start.
    let ss = &srv.requests_to("POST", "/franchise/api/v1.0/session/start")[0];
    assert_eq!(ss.header("user-agent"), Some("libhttpclient/1.0.0.0"));
    assert_eq!(ss.header("accept"), Some("application/json"));
    let session_id = ss.header("session-id").unwrap().to_string();
    assert!(uuid::Uuid::parse_str(&session_id).is_ok());
    assert_eq!(
        ss.json(),
        json!({
            "device": {
                "applicationType": "MinecraftPE",
                "capabilities": [],
                "gameVersion": "1.26.60",
                "id": cached["minecraft_device_id"],
                "memory": "17179869184",
                "hardwareMemoryTier": 5,
                "networkProtocolVersion": 2225,
                "platform": "Windows10",
                "playFabTitleId": "20CA2",
                "storePlatform": "uwp.store",
                "type": "Windows10",
            },
            "user": {"language": "en", "languageCode": "en-US", "regionCode": "US", "token": "PLAYFAB-TICKET", "tokenType": "PlayFab"},
        })
    );

    // Multiplayer session start.
    let mp = &srv.requests_to("POST", "/franchise/api/v1.0/multiplayer/session/start")[0];
    assert_eq!(mp.json(), json!({"publicKey": cpk}));
    assert!(
        mp.header("authorization")
            .unwrap()
            .starts_with("MCToken eyJ")
    );
    assert_eq!(mp.header("session-id"), Some(session_id.as_str()));

    // A second token for another key reuses PlayFab and the service token.
    let k2 = jwt::generate_p384().unwrap();
    account
        .multiplayer_token(&jwt::p384_spki_der(k2.verifying_key()))
        .await
        .unwrap();
    assert_eq!(
        srv.requests_to("POST", "/playfab/Client/LoginWithXbox")
            .len(),
        1
    );
    assert_eq!(
        srv.requests_to("POST", "/franchise/api/v1.0/session/start")
            .len(),
        1
    );
    let mps = srv.requests_to("POST", "/franchise/api/v1.0/multiplayer/session/start");
    assert_eq!(mps.len(), 2);
    assert_eq!(
        mps[1].json()["publicKey"],
        jwt::b64_encode(&jwt::p384_spki_der(k2.verifying_key()))
    );

    // Services token and discovery lookups for the NetherNet signaling layer.
    assert!(
        account
            .services_token()
            .await
            .unwrap()
            .starts_with("MCToken ")
    );
    assert_eq!(
        account
            .discovery_service_uri("realms_frontend_bedrock_legacy")
            .await
            .unwrap(),
        Some(srv.url("/realms"))
    );
    assert_eq!(account.discovery_service_uri("nope").await.unwrap(), None);
    assert_eq!(
        srv.requests_to("POST", "/franchise/api/v1.0/session/start")
            .len(),
        1
    );
    let hdr = account.services_token().await.unwrap();
    account.reject_services_token(&hdr).await;
    account.services_token().await.unwrap();
    assert_eq!(
        srv.requests_to("POST", "/franchise/api/v1.0/session/start")
            .len(),
        2
    );

    // A restart reuses the cached device (no new device token request).
    let again = bedrock::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap();
    assert_eq!(again.identity().xuid, XUID);
    assert_eq!(
        srv.requests_to("POST", "/device/device/authenticate").len(),
        1
    );
    let sisus = srv.requests_to("POST", "/sisu/authorize");
    assert_eq!(sisus.len(), 2);
    assert_eq!(
        sisus[1].json()["ProofKey"],
        jwk,
        "same proof key after restart"
    );
}

#[tokio::test]
async fn bedrock_legacy_chain() {
    let srv = TestServer::start().await;
    let cache = temp_cache();
    write_live_cache(&cache, "bedrock", 3600);
    bedrock_routes(&srv);
    srv.route(
        "POST",
        "/mp/authentication",
        Canned::json(200, &json!({"chain": ["a.b.c", "d.e.f"]})),
    );
    let account = bedrock::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap();
    let key = jwt::generate_p384().unwrap();
    let spki = jwt::p384_spki_der(key.verifying_key());
    let chain = account.minecraft_chain(&spki).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&chain).unwrap()["chain"][1],
        "d.e.f"
    );
    let r = &srv.requests_to("POST", "/mp/authentication")[0];
    assert_eq!(
        r.json(),
        json!({"identityPublicKey": jwt::b64_encode(&spki)})
    );
    assert_eq!(r.header("user-agent"), Some("MCPE/Android"));
    assert_eq!(r.header("client-version"), Some("1.26.60"));
    assert_eq!(
        r.header("authorization"),
        Some(format!("XBL3.0 x={UHS};xsts-token").as_str())
    );
    assert_eq!(r.header("signature"), None);
    assert_eq!(
        srv.requests_to("POST", "/xsts/xsts/authorize")[0].json()["RelyingParty"],
        "https://multiplayer.minecraft.net/"
    );
}

#[tokio::test]
async fn bedrock_realm_by_invite_with_503_retry() {
    let srv = TestServer::start().await;
    let cache = temp_cache();
    write_live_cache(&cache, "bedrock", 3600);
    bedrock_routes(&srv);
    srv.route(
        "GET",
        "/realms/worlds/v1/link/AbCdEf123",
        Canned::json(200, &json!({"id": 4242, "name": "Our Realm", "owner": "", "ownerUUID": "2535400000000001", "state": "OPEN"})),
    );
    srv.route(
        "POST",
        "/realms/worlds/4242/join",
        Canned::new(503, "Retry again later").header("Retry-After", "0"),
    );
    srv.route(
        "POST",
        "/realms/worlds/4242/join",
        Canned::json(200, &json!({"address": "20.30.40.50:19132", "networkProtocol": "DEFAULT", "pendingUpdate": false,
                                  "sessionRegionData": {"regionName": "WestEurope", "serviceQuality": 1}})),
    );
    srv.route(
        "GET",
        "/realms/worlds",
        Canned::json(200, &json!({"servers": [
            {"id": 4242, "name": "Our Realm", "owner": "", "ownerUUID": "2535400000000001", "state": "OPEN"},
            {"id": 7, "name": "Closed one", "owner": "", "ownerUUID": "2535400000000002", "state": "CLOSED"},
        ]})),
    );
    let account = bedrock::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap();
    let up = account.realm_address("AbCdEf123").await.unwrap();
    assert_eq!(
        up,
        Upstream {
            host: "20.30.40.50".into(),
            port: 19132
        }
    );

    let link = &srv.requests_to("GET", "/realms/worlds/v1/link/AbCdEf123")[0];
    assert_eq!(
        link.header("authorization"),
        Some(format!("XBL3.0 x={UHS};xsts-token").as_str())
    );
    assert_eq!(link.header("client-version"), Some("1.26.60"));
    assert_eq!(link.header("x-clientplatform"), Some("Android"));
    assert_eq!(link.header("x-networkprotocolversion"), Some("2225"));
    assert_eq!(link.header("user-agent"), Some("libhttpclient/1.0.0.0"));
    let joins = srv.requests_to("POST", "/realms/worlds/4242/join");
    assert_eq!(joins.len(), 2);
    assert_eq!(
        joins[1].json(),
        json!({"joinIntention": "VANILLA", "pingRegions": []})
    );
    assert_eq!(joins[1].header("content-type"), Some("application/json"));
    // Realms uses its own relying party; XSTS is requested once and cached.
    let xsts = srv.requests_to("POST", "/xsts/xsts/authorize");
    assert_eq!(xsts.len(), 1);
    assert_eq!(
        xsts[0].json()["RelyingParty"],
        "https://pocket.realms.minecraft.net/"
    );

    let list = account.realms_list().await.unwrap();
    assert_eq!(
        list,
        [
            RealmInfo {
                id: 4242,
                name: "Our Realm".into(),
                owner: "2535400000000001".into(),
                state: "OPEN".into()
            },
            RealmInfo {
                id: 7,
                name: "Closed one".into(),
                owner: "2535400000000002".into(),
                state: "CLOSED".into()
            },
        ]
    );

    assert!(account.realm_address("bad code!").await.is_err());
}

#[tokio::test]
async fn bedrock_realm_nethernet_and_errors() {
    let srv = TestServer::start().await;
    let cache = temp_cache();
    write_live_cache(&cache, "bedrock", 3600);
    bedrock_routes(&srv);
    srv.route(
        "GET",
        "/realms/worlds/v1/link/NN",
        Canned::json(200, &json!({"id": 5})),
    );
    srv.route(
        "POST",
        "/realms/worlds/5/join",
        Canned::json(200, &json!({"address": "e7032735-bd67-45b0-810e-c6760ec87b91", "networkProtocol": "NETHERNET_JSONRPC"})),
    );
    srv.route(
        "GET",
        "/realms/worlds/v1/link/FORBID",
        Canned::json(200, &json!({"id": 6})),
    );
    srv.route(
        "POST",
        "/realms/worlds/6/join",
        Canned::new(403, "not a member"),
    );
    let account = bedrock::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap();
    let err = account.realm_address("NN").await.unwrap_err();
    assert!(
        matches!(err, Error::Protocol(ref s) if s.contains("NETHERNET_JSONRPC")),
        "{err:?}"
    );
    assert_eq!(
        account.realm_join("NN").await.unwrap(),
        bedrock::RealmEndpoint::NetherNet {
            network_id: "e7032735-bd67-45b0-810e-c6760ec87b91".into(),
            protocol: "NETHERNET_JSONRPC".into(),
        }
    );
    assert!(matches!(
        account.realm_join_id(5).await.unwrap(),
        bedrock::RealmEndpoint::NetherNet { .. }
    ));
    let err = account.realm_address("FORBID").await.unwrap_err();
    assert!(matches!(err, Error::Denied(_)), "{err:?}");
    let err = account.realm_address("MISSING").await.unwrap_err();
    assert!(
        matches!(err, Error::Protocol(ref s) if s.contains("not found")),
        "{err:?}"
    );
}

#[tokio::test]
async fn bedrock_realms_client_version_negotiation() {
    let srv = TestServer::start().await;
    let cache = temp_cache();
    write_live_cache(&cache, "bedrock", 3600);
    bedrock_routes(&srv);
    srv.route(
        "GET",
        "/realms/worlds",
        Canned::json(
            400,
            &json!({"errorCode": 400, "reason": "unknown_client_version"}),
        ),
    );
    srv.route(
        "GET",
        "/realms/worlds",
        Canned::json(200, &json!({"servers": []})),
    );
    srv.route(
        "GET",
        "/realms/mco/client/compatible",
        Canned::new(200, "OUTDATED"),
    );
    srv.route(
        "GET",
        "/realms/mco/client/compatible",
        Canned::new(200, "COMPATIBLE"),
    );
    let account = bedrock::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap();
    assert!(account.realms_list().await.unwrap().is_empty());
    let compat = srv.requests_to("GET", "/realms/mco/client/compatible");
    let versions: Vec<_> = compat
        .iter()
        .map(|r| r.header("client-version").unwrap().to_string())
        .collect();
    assert_eq!(versions, ["1.26.59", "1.26.58"]);
    let worlds = srv.requests_to("GET", "/realms/worlds");
    assert_eq!(
        worlds.last().unwrap().header("client-version"),
        Some("1.26.58")
    );
    // The accepted version sticks.
    account.realms_list().await.unwrap();
    assert_eq!(
        srv.requests_to("GET", "/realms/worlds")
            .last()
            .unwrap()
            .header("client-version"),
        Some("1.26.58")
    );
}

#[tokio::test]
async fn sisu_error_codes_are_explained() {
    let srv = TestServer::start().await;
    let cache = temp_cache();
    write_live_cache(&cache, "bedrock", 3600);
    bedrock_routes(&srv);
    // Replace SISU with an account-creation-required failure.
    let srv2 = TestServer::start().await;
    bedrock_routes(&srv2);
    srv2.route(
        "POST",
        "/sisu/authorize",
        Canned::new(401, "").header("X-Err", "2148916233"),
    );
    let mut cfg = test_config(&srv);
    cfg.sisu_authorize_url = srv2.url("/sisu-fail/authorize");
    srv2.route(
        "POST",
        "/sisu-fail/authorize",
        Canned::new(401, "").header("X-Err", "2148916233"),
    );
    let err = bedrock::Account::login_with(&cache, None, cfg)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Denied(ref s) if s.contains("no Xbox Live profile")),
        "{err:?}"
    );
}

// ---- Java ---------------------------------------------------------------------------------

fn java_routes(srv: &TestServer) {
    srv.route(
        "POST",
        "/xbl/user/authenticate",
        Canned::json(200, &xas("xbl-user-token", json!({"xui": [{"uhs": UHS}]}))),
    );
    srv.route(
        "POST",
        "/xsts/xsts/authorize",
        Canned::json(200, &xas("mc-xsts", json!({"xui": [{"uhs": UHS}]}))),
    );
    srv.route(
        "POST",
        "/mcs/authentication/login_with_xbox",
        Canned::json(200, &json!({"username": "a1b2c3", "roles": [], "access_token": "mc-access", "token_type": "Bearer", "expires_in": 86400})),
    );
    srv.route(
        "GET",
        "/mcs/minecraft/profile",
        Canned::json(200, &json!({"id": "069a79f444e94726a5befca90e38aaf5", "name": "Notch", "skins": [], "capes": []})),
    );
}

#[tokio::test]
async fn java_login_session_and_realms() {
    let srv = TestServer::start().await;
    let cache = temp_cache();
    write_live_cache(&cache, "java", 3600);
    java_routes(&srv);
    let account = java::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap();
    assert_eq!(
        account.profile(),
        &java::Profile {
            id: "069a79f444e94726a5befca90e38aaf5".into(),
            name: "Notch".into()
        }
    );
    assert_eq!(account.access_token(), "mc-access");

    let user = &srv.requests_to("POST", "/xbl/user/authenticate")[0];
    assert_eq!(
        user.json(),
        json!({"RelyingParty": "http://auth.xboxlive.com", "TokenType": "JWT",
               "Properties": {"AuthMethod": "RPS", "SiteName": "user.auth.xboxlive.com", "RpsTicket": "t=cached-access"}})
    );
    assert_eq!(user.header("x-xbl-contract-version"), Some("1"));
    let xsts = &srv.requests_to("POST", "/xsts/xsts/authorize")[0];
    assert_eq!(
        xsts.json(),
        json!({"RelyingParty": "rp://api.minecraftservices.com/", "TokenType": "JWT",
               "Properties": {"SandboxId": "RETAIL", "UserTokens": ["xbl-user-token"]}})
    );
    let lwx = &srv.requests_to("POST", "/mcs/authentication/login_with_xbox")[0];
    assert_eq!(
        lwx.json(),
        json!({"identityToken": format!("XBL3.0 x={UHS};mc-xsts")})
    );
    let prof = &srv.requests_to("GET", "/mcs/minecraft/profile")[0];
    assert_eq!(prof.header("authorization"), Some("Bearer mc-access"));

    // Session join.
    srv.route(
        "POST",
        "/session/session/minecraft/join",
        Canned::new(204, ""),
    );
    account.session_join("-4fc1d8a3e2b0").await.unwrap();
    let join = &srv.requests_to("POST", "/session/session/minecraft/join")[0];
    assert_eq!(
        join.json(),
        json!({"accessToken": "mc-access", "selectedProfile": "069a79f444e94726a5befca90e38aaf5", "serverId": "-4fc1d8a3e2b0"})
    );

    // Realms.
    let cookie = "sid=token:mc-access:069a79f444e94726a5befca90e38aaf5; user=Notch; version=26.3";
    srv.route(
        "GET",
        "/pcrealms/worlds",
        Canned::json(200, &json!({"servers": [{"id": 1234567, "remoteSubscriptionId": "x", "owner": "Notch", "ownerUUID": "069a79f444e94726a5befca90e38aaf5",
                                               "name": "Java Realm", "motd": "hi", "state": "OPEN", "worldType": "NORMAL"}]})),
    );
    srv.route(
        "GET",
        "/pcrealms/worlds/v1/1234567/join/pc",
        Canned::new(503, "Retry again later").header("Retry-After", "0"),
    );
    srv.route(
        "GET",
        "/pcrealms/worlds/v1/1234567/join/pc",
        Canned::json(
            200,
            &json!({"address": "java.realms.example:25599", "pendingUpdate": false}),
        ),
    );
    let list = account.realms_list().await.unwrap();
    assert_eq!(
        list,
        [RealmInfo {
            id: 1234567,
            name: "Java Realm".into(),
            owner: "Notch".into(),
            state: "OPEN".into()
        }]
    );
    let up = account.realm_address(1234567).await.unwrap();
    assert_eq!(
        up,
        Upstream {
            host: "java.realms.example".into(),
            port: 25599
        }
    );
    for r in srv
        .requests()
        .iter()
        .filter(|r| r.path().starts_with("/pcrealms/"))
    {
        assert_eq!(r.header("cookie"), Some(cookie));
    }
    assert_eq!(
        srv.requests_to("GET", "/pcrealms/worlds/v1/1234567/join/pc")
            .len(),
        2
    );

    // Restart: the cached Minecraft token is reused without any network call.
    let before = srv.requests().len();
    let again = java::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap();
    assert_eq!(again.profile().name, "Notch");
    assert_eq!(srv.requests().len(), before);
}

#[tokio::test]
async fn java_errors() {
    let srv = TestServer::start().await;
    let cache = temp_cache();
    write_live_cache(&cache, "java", 3600);
    srv.route(
        "POST",
        "/xbl/user/authenticate",
        Canned::json(200, &xas("u", json!({"xui": [{"uhs": UHS}]}))),
    );
    srv.route(
        "POST",
        "/xsts/xsts/authorize",
        Canned::json(401, &json!({"Identity": "0", "XErr": 2148916238u64, "Message": "", "Redirect": "https://start.ui.xboxlive.com/AddChildToFamily"})),
    );
    let err = java::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Denied(ref s) if s.contains("child account")),
        "{err:?}"
    );

    let srv = TestServer::start().await;
    java_routes(&srv);
    srv.route(
        "GET",
        "/mcs/minecraft/profile",
        Canned::json(404, &json!({"error": "NOT_FOUND"})),
    );
    // java_routes queued a 200 first; consume the queue order by using a fresh server instead.
    let srv2 = TestServer::start().await;
    srv2.route(
        "POST",
        "/xbl/user/authenticate",
        Canned::json(200, &xas("u", json!({"xui": [{"uhs": UHS}]}))),
    );
    srv2.route(
        "POST",
        "/xsts/xsts/authorize",
        Canned::json(200, &xas("x", json!({"xui": [{"uhs": UHS}]}))),
    );
    srv2.route(
        "POST",
        "/mcs/authentication/login_with_xbox",
        Canned::json(200, &json!({"access_token": "a", "expires_in": 86400})),
    );
    srv2.route(
        "GET",
        "/mcs/minecraft/profile",
        Canned::json(404, &json!({"error": "NOT_FOUND"})),
    );
    let cache = temp_cache();
    write_live_cache(&cache, "java", 3600);
    let err = java::Account::login_with(&cache, None, test_config(&srv2))
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Denied(ref s) if s.contains("does not own")),
        "{err:?}"
    );
}

#[tokio::test]
async fn java_has_joined() {
    let srv = TestServer::start().await;
    srv.route(
        "GET",
        "/session/session/minecraft/hasJoined",
        Canned::json(200, &json!({"id": "069a79f444e94726a5befca90e38aaf5", "name": "Notch",
                                  "properties": [{"name": "textures", "value": "e30=", "signature": "sig"}]})),
    );
    let cfg = test_config(&srv);
    let p = java::has_joined_with(&cfg, "Notch", "-4fc1d8a3e2b0")
        .await
        .unwrap();
    assert_eq!(p.name, "Notch");
    let r = &srv.requests()[0];
    assert_eq!(r.query(), Some("username=Notch&serverId=-4fc1d8a3e2b0"));

    let srv = TestServer::start().await;
    srv.route(
        "GET",
        "/session/session/minecraft/hasJoined",
        Canned::new(204, ""),
    );
    let err = java::has_joined_with(&test_config(&srv), "Some One", "abc")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Denied(_)));
    assert_eq!(
        srv.requests()[0].query(),
        Some("username=Some%20One&serverId=abc")
    );
}

// ---- Pieces -------------------------------------------------------------------------------

#[test]
fn nsal_matching() {
    let t: TitleData = serde_json::from_value(json!({
        "EndPoints": [
            {"Protocol": "https", "Host": "*.xboxlive.com", "HostType": "wildcard", "RelyingParty": "http://xboxlive.com", "SignaturePolicyIndex": 0},
            {"Protocol": "https", "Host": "sisu.xboxlive.com", "HostType": "fqdn", "RelyingParty": "http://sisu.xboxlive.com/", "SignaturePolicyIndex": 1},
            {"Protocol": "https", "Host": "*.ui.xboxlive.com", "HostType": "wildcard"},
            {"Protocol": "https", "Host": "*.playfabapi.com", "HostType": "wildcard", "RelyingParty": "https://b980a380.minecraft.playfabapi.com/"},
            {"Protocol": "https", "Host": "*.gssv-play-prod.xboxlive.com", "HostType": "wildcard", "Path": "/v5/sessions/cloud", "RelyingParty": "http://connect.gssv.xboxlive.com/", "SignaturePolicyIndex": 0},
            {"Protocol": "https", "Host": "port.example", "HostType": "fqdn", "Port": 8443, "RelyingParty": "rp://port/"},
        ],
        "SignaturePolicies": [
            {"Version": 1, "SupportedAlgorithms": ["ES256"], "MaxBodyBytes": 8192},
            {"Version": 1, "SupportedAlgorithms": ["ES256"], "MaxBodyBytes": 2147483647},
        ],
    }))
    .unwrap();
    let (rp, p) = t.resolve("https://sisu.xboxlive.com/authorize").unwrap();
    assert_eq!(
        (rp.as_str(), p.max_body_bytes),
        ("http://sisu.xboxlive.com/", 2147483647)
    );
    let (rp, p) = t.resolve("https://profile.xboxlive.com/users/me").unwrap();
    assert_eq!(
        (rp.as_str(), p.max_body_bytes),
        ("http://xboxlive.com", 8192)
    );
    // An endpoint without a relying party never matches; the earlier wildcard stays.
    assert_eq!(
        t.resolve("https://a.ui.xboxlive.com/").unwrap().0,
        "http://xboxlive.com"
    );
    let (rp, p) = t
        .resolve("https://20ca2.playfabapi.com/Client/LoginWithXbox")
        .unwrap();
    assert_eq!(rp, "https://b980a380.minecraft.playfabapi.com/");
    assert_eq!(
        p,
        SignaturePolicy::default(),
        "no index means the auth policy"
    );
    assert_eq!(
        t.resolve("https://x.gssv-play-prod.xboxlive.com/v5/sessions/cloud")
            .unwrap()
            .0,
        "http://connect.gssv.xboxlive.com/"
    );
    assert_eq!(
        t.resolve("https://x.gssv-play-prod.xboxlive.com/other")
            .unwrap()
            .0,
        "http://xboxlive.com"
    );
    assert!(
        t.resolve("http://profile.xboxlive.com/").is_none(),
        "scheme must match"
    );
    assert!(t.resolve("https://port.example/").is_none());
    assert_eq!(
        t.resolve("https://port.example:8443/").unwrap().0,
        "rp://port/"
    );
    assert!(t.resolve("https://example.com/").is_none());
}

#[test]
fn signature_layout() {
    let policy = SignaturePolicy {
        version: 1,
        max_body_bytes: 4,
        extra_headers: vec!["X-Extra".into()],
    };
    let header = |n: &str| match n {
        "Authorization" => Some("XBL3.0 x=1;t".to_string()),
        _ => None,
    };
    let input = policy.signing_input("POST", "/p?q=1", &header, b"bodybytes", 0x0102030405060708);
    let mut want = vec![0, 0, 0, 1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 0];
    want.extend_from_slice(b"POST\0/p?q=1\0XBL3.0 x=1;t\0\0body\0");
    assert_eq!(input, want);

    // The header value is version || filetime || r || s and verifies with the public key.
    let key = xbox::ProofKey::generate().unwrap();
    let req =
        http::Request::post("https://xsts.auth.xboxlive.com/xsts/authorize").body(b"{}".to_vec());
    let sig = SignaturePolicy::default()
        .sign(&req, &key, 133_000_000_000_000_000)
        .unwrap();
    use base64::Engine as _;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(sig)
        .unwrap();
    assert_eq!(&raw[..4], &[0, 0, 0, 1]);
    assert_eq!(&raw[4..12], &133_000_000_000_000_000u64.to_be_bytes());
    let input = SignaturePolicy::default().signing_input(
        "POST",
        "/xsts/authorize",
        &|_| None,
        b"{}",
        133_000_000_000_000_000,
    );
    let s = p256::ecdsa::Signature::from_slice(&raw[12..]).unwrap();
    key.0.verifying_key().verify(&input, &s).unwrap();
    // Cache round trip of the proof key.
    let back = xbox::ProofKey::from_cache(&key.to_cache()).unwrap();
    assert_eq!(back.jwk(), key.jwk());
}

#[test]
fn upstream_parse() {
    assert_eq!(
        Upstream::parse("1.2.3.4:19132", 1).unwrap(),
        Upstream {
            host: "1.2.3.4".into(),
            port: 19132
        }
    );
    assert_eq!(Upstream::parse("host.example", 25565).unwrap().port, 25565);
    assert_eq!(
        Upstream::parse("[2001:db8::1]:19133", 1).unwrap(),
        Upstream {
            host: "2001:db8::1".into(),
            port: 19133
        }
    );
    assert_eq!(
        Upstream::parse("2001:db8::1", 7).unwrap(),
        Upstream {
            host: "2001:db8::1".into(),
            port: 7
        }
    );
    assert!(Upstream::parse("", 1).is_err());
    assert!(Upstream::parse("h:notaport", 1).is_err());
    assert!(Upstream::parse(":19132", 1).is_err());
}

#[test]
fn xbl3_header_format() {
    assert_eq!(xbox::xbl3_header("uhs", "token"), "XBL3.0 x=uhs;token");
    let t = xbox::XasToken::from_wire(&xas(
        "tok",
        json!({"xui": [{"uhs": "h", "xid": "1", "gtg": "G"}]}),
    ))
    .unwrap();
    assert_eq!(t.header().unwrap(), "XBL3.0 x=h;tok");
    assert_eq!((t.xuid(), t.gamertag()), (Some("1"), Some("G")));
    assert!(t.valid());
}

// ---- Live services (manual) ------------------------------------------------------------------

fn live_enabled() -> Option<CacheDir> {
    if std::env::var("MCBRIDGE_LIVE_AUTH").ok().as_deref() != Some("1") {
        eprintln!("skipping: set MCBRIDGE_LIVE_AUTH=1 to run against the real services");
        return None;
    }
    let dir = std::env::var("MCBRIDGE_AUTH_CACHE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.auth"));
    Some(CacheDir(dir))
}

fn stderr_prompt() -> Prompt {
    Box::new(|uri: &str, code: &str| eprintln!("\n>>> Sign in at {uri} with code {code}\n"))
}

/// `MCBRIDGE_LIVE_AUTH=1 cargo test -p mcbridge-auth live_bedrock -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn live_bedrock() {
    let Some(cache) = live_enabled() else { return };
    let account = bedrock::Account::login(&cache, Some(stderr_prompt()))
        .await
        .unwrap();
    eprintln!("identity: {:?}", account.identity());
    let key = jwt::generate_p384().unwrap();
    let spki = jwt::p384_spki_der(key.verifying_key());
    let token = account.multiplayer_token(&spki).await.unwrap();
    let claims = bedrock::parse_multiplayer_token(&token).unwrap();
    eprintln!("multiplayer token claims: {claims:?}");
    assert_eq!(claims.xuid, account.identity().xuid);
    assert_eq!(claims.client_public_key, jwt::b64_encode(&spki));
    let chain = account.minecraft_chain(&spki).await.unwrap();
    let chain: Value = serde_json::from_str(&chain).unwrap();
    let last = chain["chain"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .as_str()
        .unwrap();
    let extra: Value = jwt::decode_claims(last).unwrap();
    eprintln!("legacy chain extraData: {}", extra["extraData"]);
    assert_eq!(
        extra["extraData"]["identity"],
        account.identity().identity,
        "identity UUID matches the chain"
    );
    for r in account.realms_list().await.unwrap() {
        eprintln!("realm: {r:?}");
    }
}

/// `MCBRIDGE_LIVE_AUTH=1 cargo test -p mcbridge-auth live_java -- --ignored --nocapture`
/// Checks whether the Bedrock Live client id yields a usable `login_with_xbox` token.
#[tokio::test]
#[ignore]
async fn live_java() {
    let Some(cache) = live_enabled() else { return };
    let account = java::Account::login(&cache, Some(stderr_prompt()))
        .await
        .unwrap();
    eprintln!("profile: {:?}", account.profile());
    for r in account.realms_list().await.unwrap() {
        eprintln!("realm: {r:?}");
    }
}
