use super::testing::{Canned, TestServer};
use super::*;

#[test]
fn url_parsing() {
    let u = Url::parse("https://Login.Live.com/oauth20_token.srf?a=b#frag").unwrap();
    assert_eq!(u.scheme, "https");
    assert_eq!(u.host, "login.live.com");
    assert_eq!(u.port, 443);
    assert_eq!(u.path, "/oauth20_token.srf?a=b");
    assert_eq!(u.path_only(), "/oauth20_token.srf");
    assert_eq!(u.query(), Some("a=b"));
    assert_eq!(u.authority(), "login.live.com");

    let u = Url::parse("http://127.0.0.1:8080").unwrap();
    assert_eq!(
        (u.host.as_str(), u.port, u.path.as_str()),
        ("127.0.0.1", 8080, "/")
    );
    assert_eq!(u.authority(), "127.0.0.1:8080");
    assert_eq!(u.to_string(), "http://127.0.0.1:8080/");

    let u = Url::parse("http://[::1]:9/x").unwrap();
    assert_eq!((u.host.as_str(), u.port), ("::1", 9));
    assert_eq!(u.authority(), "[::1]:9");

    let u = Url::parse("https://example.com?q=1").unwrap();
    assert_eq!(u.path, "/?q=1");

    assert!(Url::parse("ftp://x").is_err());
    assert!(Url::parse("example.com/x").is_err());
    assert!(Url::parse("http://:80/").is_err());
    assert!(Url::parse("http://h:99999/").is_err());
    assert!(Url::parse("http://user@h/").is_err());
    assert!(Url::parse("http://h/a b").is_err());
}

#[test]
fn url_join() {
    let base = Url::parse("https://a.example/dir/page?x=1").unwrap();
    assert_eq!(
        base.join("https://b.example/z").unwrap().to_string(),
        "https://b.example/z"
    );
    assert_eq!(
        base.join("//c.example/y").unwrap().to_string(),
        "https://c.example/y"
    );
    assert_eq!(
        base.join("/abs").unwrap().to_string(),
        "https://a.example/abs"
    );
    assert_eq!(
        base.join("rel?q").unwrap().to_string(),
        "https://a.example/dir/rel?q"
    );
    assert_eq!(
        base.join("?only").unwrap().to_string(),
        "https://a.example/dir/page?only"
    );
}

#[test]
fn urlencode_form() {
    assert_eq!(urlencode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
    assert_eq!(
        urlencode("service::user.auth.xboxlive.com::MBI_SSL"),
        "service%3A%3Auser.auth.xboxlive.com%3A%3AMBI_SSL"
    );
}

#[test]
fn request_encoding() {
    let url = Url::parse("http://h:81/p?q=1").unwrap();
    let req = Request::post("http://h:81/p?q=1")
        .header("X-A", "1\r\nInjected: yes")
        .json(&serde_json::json!({"k": "v"}));
    let text = String::from_utf8(encode_request(&req, &url)).unwrap();
    assert!(text.starts_with("POST /p?q=1 HTTP/1.1\r\nHost: h:81\r\n"));
    assert!(text.contains("\r\nX-A: 1Injected: yes\r\n"));
    assert!(text.contains("\r\nContent-Type: application/json\r\n"));
    assert!(text.contains("\r\nContent-Length: 9\r\n"));
    assert!(text.contains("\r\nConnection: close\r\n\r\n{\"k\":\"v\"}"));
    assert!(text.contains("\r\nUser-Agent: mcbridge/"));

    let get = Request::get("http://h/").header("user-agent", "custom");
    let text = String::from_utf8(encode_request(&get, &Url::parse("http://h/").unwrap())).unwrap();
    assert!(!text.contains("Content-Length"));
    assert!(!text.contains("mcbridge/"));
    assert!(text.contains("user-agent: custom"));
}

#[tokio::test]
async fn get_with_content_length_and_headers() {
    let srv = TestServer::start().await;
    srv.route(
        "GET",
        "/hello",
        Canned::new(200, "hi there")
            .header("X-Multi", "a")
            .header("x-multi", "b"),
    );
    let resp = Client::new()
        .send(Request::get(srv.url("/hello?x=1")).header("Authorization", "secret"))
        .await
        .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.text(), "hi there");
    assert_eq!(resp.headers["x-multi"], vec!["a", "b"]);
    assert_eq!(resp.header("X-MULTI"), Some("a"));
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].target, "/hello?x=1");
    assert_eq!(reqs[0].header("authorization"), Some("secret"));
    assert_eq!(reqs[0].header("connection"), Some("close"));
    assert_eq!(
        reqs[0].header("host"),
        Some(srv.addr().to_string().as_str())
    );
}

#[tokio::test]
async fn post_json_body_roundtrip() {
    let srv = TestServer::start().await;
    srv.route(
        "POST",
        "/j",
        Canned::json(201, &serde_json::json!({"ok": true})),
    );
    let resp = Client::new()
        .send_ok(Request::post(srv.url("/j")).json(&serde_json::json!({"a": [1, 2]})))
        .await
        .unwrap();
    assert_eq!(resp.status, 201);
    let v: serde_json::Value = resp.json().unwrap();
    assert_eq!(v["ok"], true);
    let r = &srv.requests()[0];
    assert_eq!(r.json(), serde_json::json!({"a": [1, 2]}));
    assert_eq!(r.header("content-type"), Some("application/json"));
}

#[tokio::test]
async fn chunked_body_with_extensions_and_trailers() {
    let srv = TestServer::start().await;
    srv.route(
        "GET",
        "/c",
        Canned::raw(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
             5;ext=1\r\nhello\r\n7\r\n, world\r\n0\r\nX-Trailer: t\r\n\r\n",
        ),
    );
    let resp = Client::new()
        .send(Request::get(srv.url("/c")))
        .await
        .unwrap();
    assert_eq!(resp.text(), "hello, world");
}

#[tokio::test]
async fn body_until_close_without_length() {
    let srv = TestServer::start().await;
    srv.route(
        "GET",
        "/eof",
        Canned::raw("HTTP/1.1 200 OK\r\nX: y\r\n\r\nall of it"),
    );
    let resp = Client::new()
        .send(Request::get(srv.url("/eof")))
        .await
        .unwrap();
    assert_eq!(resp.text(), "all of it");
}

#[tokio::test]
async fn interim_100_continue_is_skipped() {
    let srv = TestServer::start().await;
    srv.route(
        "GET",
        "/i",
        Canned::raw(
            "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 202 Accepted\r\nContent-Length: 2\r\n\r\nok",
        ),
    );
    let resp = Client::new()
        .send(Request::get(srv.url("/i")))
        .await
        .unwrap();
    assert_eq!((resp.status, resp.text().as_str()), (202, "ok"));
}

#[tokio::test]
async fn truncated_body_is_an_error() {
    let srv = TestServer::start().await;
    srv.route(
        "GET",
        "/t",
        Canned::raw("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort"),
    );
    let err = Client::new()
        .send(Request::get(srv.url("/t")))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
}

#[tokio::test]
async fn send_ok_maps_status_errors() {
    let srv = TestServer::start().await;
    srv.route("GET", "/nope", Canned::new(403, "forbidden!"));
    let err = Client::new()
        .send_ok(Request::get(srv.url("/nope")))
        .await
        .unwrap_err();
    assert_eq!(
        err,
        Error::Status {
            status: 403,
            body: "forbidden!".into()
        }
    );
    // `send` itself does not fail on non-2xx.
    let resp = Client::new()
        .send(Request::get(srv.url("/missing")))
        .await
        .unwrap();
    assert_eq!(resp.status, 404);
}

#[tokio::test]
async fn redirect_303_becomes_get_without_body() {
    let srv = TestServer::start().await;
    srv.route(
        "POST",
        "/start",
        Canned::new(303, "").header("Location", "/next"),
    );
    srv.route("GET", "/next", Canned::new(200, "done"));
    let resp = Client::new()
        .send(Request::post(srv.url("/start")).json(&serde_json::json!({"x": 1})))
        .await
        .unwrap();
    assert_eq!(resp.text(), "done");
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1].method, "GET");
    assert!(reqs[1].body.is_empty());
    assert_eq!(reqs[1].header("content-type"), None);
    assert_eq!(reqs[1].header("content-length"), None);
}

#[tokio::test]
async fn redirect_307_and_308_keep_method_and_body() {
    let srv = TestServer::start().await;
    srv.route("PUT", "/a", Canned::new(307, "").header("Location", "b"));
    srv.route(
        "PUT",
        "/b",
        Canned::new(308, "").header("Location", srv.url("/c").as_str()),
    );
    srv.route("PUT", "/c", Canned::new(200, "ok"));
    let mut req = Request::post(srv.url("/a")).body(b"payload".to_vec());
    req.method = "PUT".into();
    let resp = Client::new().send(req).await.unwrap();
    assert_eq!(resp.status, 200);
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 3);
    for r in &reqs {
        assert_eq!(r.method, "PUT");
        assert_eq!(r.body, b"payload");
    }
}

#[tokio::test]
async fn redirect_301_302_post_becomes_get() {
    let srv = TestServer::start().await;
    srv.route("POST", "/a", Canned::new(301, "").header("Location", "/b"));
    srv.route("GET", "/b", Canned::new(302, "").header("Location", "/c"));
    srv.route("GET", "/c", Canned::new(200, "ok"));
    Client::new()
        .send(Request::post(srv.url("/a")).body(b"x".to_vec()))
        .await
        .unwrap();
    let methods: Vec<_> = srv.requests().into_iter().map(|r| r.method).collect();
    assert_eq!(methods, ["POST", "GET", "GET"]);
}

#[tokio::test]
async fn redirect_limit() {
    let srv = TestServer::start().await;
    srv.route(
        "GET",
        "/loop",
        Canned::new(302, "").header("Location", "/loop"),
    );
    let err = Client::new()
        .send(Request::get(srv.url("/loop")))
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Protocol(ref s) if s.contains("redirects")),
        "{err:?}"
    );
    // Original request plus five redirects.
    assert_eq!(srv.requests().len(), MAX_REDIRECTS + 1);
}

#[tokio::test]
async fn redirect_to_other_host_drops_credentials() {
    let a = TestServer::start().await;
    let b = TestServer::start().await;
    // Same IP, different port: treat "localhost" as another host name.
    let target = format!("http://localhost:{}/x", b.addr().port());
    a.route(
        "GET",
        "/r",
        Canned::new(302, "").header("Location", &target),
    );
    b.route("GET", "/x", Canned::new(200, "ok"));
    Client::new()
        .send(
            Request::get(a.url("/r"))
                .header("Authorization", "secret")
                .header("Cookie", "sid=1")
                .header("X-Keep", "1"),
        )
        .await
        .unwrap();
    let r = &b.requests()[0];
    assert_eq!(r.header("authorization"), None);
    assert_eq!(r.header("cookie"), None);
    assert_eq!(r.header("x-keep"), Some("1"));
}

#[tokio::test]
async fn per_request_timeout() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // Accept and never answer.
    let _hold = tokio::spawn(async move {
        let mut conns = Vec::new();
        while let Ok((c, _)) = listener.accept().await {
            conns.push(c);
        }
    });
    let start = std::time::Instant::now();
    let err = Client::new()
        .send(Request::get(format!("http://{addr}/")).timeout(Duration::from_millis(200)))
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Io(ref s) if s.contains("timed out")),
        "{err:?}"
    );
    assert!(start.elapsed() < Duration::from_secs(5));

    let err = Client::new()
        .with_timeout(Duration::from_millis(100))
        .send(Request::get(format!("http://{addr}/")))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Io(_)));
}

#[tokio::test]
async fn connection_refused_is_io_error() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let err = Client::new()
        .send(Request::get(format!("http://{addr}/")))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Io(_)), "{err:?}");
}

/// Live TLS check: `cargo test -p mcbridge-http -- --ignored`.
#[tokio::test]
#[ignore]
async fn live_tls_example_com() {
    let resp = Client::new()
        .send_ok(Request::get("https://example.com/"))
        .await
        .unwrap();
    assert!(resp.text().contains("Example Domain"));
}

#[tokio::test]
async fn max_body_per_request() {
    let srv = TestServer::start().await;
    srv.route("GET", "/big", Canned::new(200, vec![7u8; 100]));
    let client = Client::new();
    let resp = client
        .send(Request::get(srv.url("/big")).max_body(100))
        .await
        .unwrap();
    assert_eq!(resp.body.len(), 100);
    let err = client
        .send(Request::get(srv.url("/big")).max_body(99))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("too large"), "{err}");
}
