//! Flow tests against a local scripted HTTP server. Each test encodes the exact requests we
//! expect (path, headers, body) and replays recorded-shape JSON responses.

use std::sync::{Arc, Mutex};

use std::sync::atomic::{AtomicUsize, Ordering};

use http::testing::{Canned, TestServer};
use serde_json::{Value, json};

use crate::util::{format_rfc3339, now_unix};
use crate::*;

const UHS: &str = "1234567890123456789";

fn temp_cache() -> CacheDir {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    CacheDir(std::env::temp_dir().join(format!("mcbridge-auth-test-{}-{n}", std::process::id())))
}

fn test_config(srv: &TestServer) -> Config {
    Config {
        realm_join_deadline: std::time::Duration::from_secs(10),
        live_device_code_url: srv.url("/live/oauth20_connect.srf"),
        live_token_url: srv.url("/live/oauth20_token.srf"),
        xbl_user_authenticate_url: srv.url("/xbl/user/authenticate"),
        xsts_authorize_url: srv.url("/xsts/xsts/authorize"),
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

fn write_live_cache(cache: &CacheDir, expires_in: i64) {
    let file = json!({
        "live": {
            "client_id": live::JAVA_CLIENT_ID,
            "access_token": "cached-access",
            "refresh_token": "cached-refresh",
            "expires_at": now_unix() + expires_in,
        }
    });
    crate::util::write_cache(&cache.file(), &file).unwrap();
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
    let t = live::obtain(&cfg, live::JAVA_CLIENT_ID, None, Some(&prompt))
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
            ("client_id".to_string(), "00000000402b5328".to_string()),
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
            ("client_id".to_string(), "00000000402b5328".to_string()),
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
    let err = live::obtain(&cfg, live::JAVA_CLIENT_ID, None, Some(&prompt))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Denied(_)), "{err:?}");
}

#[tokio::test]
async fn no_cache_and_no_prompt_requires_interaction() {
    let srv = TestServer::start().await;
    let cache = temp_cache();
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
        client_id: live::JAVA_CLIENT_ID.into(),
        access_token: "old".into(),
        refresh_token: "r1".into(),
        expires_at: now_unix() - 10,
    };
    let t = live::obtain(&cfg, live::JAVA_CLIENT_ID, Some(old), None)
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
            ("client_id".into(), live::JAVA_CLIENT_ID.into()),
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
        client_id: live::JAVA_CLIENT_ID.into(),
        access_token: "old".into(),
        refresh_token: "r1".into(),
        expires_at: 0,
    };
    let err = live::obtain(&cfg, live::JAVA_CLIENT_ID, Some(old), None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InteractionRequired { .. }), "{err:?}");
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
    write_live_cache(&cache, 3600);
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
    write_live_cache(&cache, 3600);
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

    // The code can also come in the X-Err header.
    let srv = TestServer::start().await;
    srv.route(
        "POST",
        "/xbl/user/authenticate",
        Canned::new(401, "").header("X-Err", "2148916233"),
    );
    let err = java::Account::login_with(&cache, None, test_config(&srv))
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Denied(ref s) if s.contains("no Xbox Live profile")),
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
    write_live_cache(&cache, 3600);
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
fn upstream_parse() {
    assert_eq!(
        Upstream::parse("1.2.3.4:25570", 1).unwrap(),
        Upstream {
            host: "1.2.3.4".into(),
            port: 25570
        }
    );
    assert_eq!(Upstream::parse("host.example", 25565).unwrap().port, 25565);
    assert_eq!(
        Upstream::parse("[2001:db8::1]:25571", 1).unwrap(),
        Upstream {
            host: "2001:db8::1".into(),
            port: 25571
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
    assert!(Upstream::parse(":25565", 1).is_err());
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
    assert_eq!(t.not_after, now_unix() + 3600);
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

/// `MCBRIDGE_LIVE_AUTH=1 cargo test -p mcbridge-auth live_java -- --ignored --nocapture`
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
