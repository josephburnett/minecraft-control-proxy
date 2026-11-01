use super::*;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

struct TestHandler {
    release_slow: Arc<Notify>,
}

impl Handler for TestHandler {
    fn list_tools(&self) -> Vec<Tool> {
        ["echo", "fail", "slow", "panic", "log"]
            .iter()
            .map(|n| Tool {
                name: n.to_string(),
                description: format!("{n} tool"),
                input_schema: json!({ "type": "object" }),
            })
            .collect()
    }

    fn call_tool<'a>(&'a self, _name: &'a str, _arguments: Value) -> BoxFuture<'a, ToolResult> {
        unreachable!("server calls call_tool_with_context")
    }

    fn call_tool_with_context<'a>(
        &'a self,
        name: &'a str,
        arguments: Value,
        ctx: CallContext,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            match name {
                "echo" => ToolResult::text(arguments["text"].as_str().unwrap_or("").to_string()),
                "fail" => ToolResult::error("it failed"),
                "slow" => {
                    self.release_slow.notified().await;
                    ToolResult::text("slow done")
                }
                "panic" => panic!("boom"),
                "log" => {
                    ctx.log("debug", "test", json!("dbg"));
                    ctx.log("warning", "test", json!("warn"));
                    ToolResult::text("logged")
                }
                _ => ToolResult::error("unknown"),
            }
        })
    }
}

struct Harness {
    to_server: DuplexStream,
    from_server: Lines<BufReader<DuplexStream>>,
    server: JoinHandle<std::io::Result<()>>,
    notifier: Arc<Mutex<Option<Notifier>>>,
    release_slow: Arc<Notify>,
}

impl Harness {
    fn start() -> Harness {
        let (to_server, server_in) = tokio::io::duplex(1 << 16);
        let (server_out, from_server) = tokio::io::duplex(1 << 16);
        let release_slow = Arc::new(Notify::new());
        let handler = Arc::new(TestHandler {
            release_slow: release_slow.clone(),
        });
        let notifier = Arc::new(Mutex::new(None));
        let slot = notifier.clone();
        let info = ServerInfo {
            name: "test-server".into(),
            version: "1.2.3".into(),
            instructions: Some("use the tools".into()),
        };
        let server = tokio::spawn(serve(
            server_in,
            server_out,
            info,
            handler,
            Some(Box::new(move |n| *slot.lock().unwrap() = Some(n))),
        ));
        Harness {
            to_server,
            from_server: BufReader::new(from_server).lines(),
            server,
            notifier,
            release_slow,
        }
    }

    async fn send_raw(&mut self, line: &str) {
        self.to_server.write_all(line.as_bytes()).await.unwrap();
        self.to_server.write_all(b"\n").await.unwrap();
    }

    async fn send(&mut self, v: Value) {
        self.send_raw(&v.to_string()).await;
    }

    async fn request(&mut self, id: i64, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
    }

    async fn recv(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(5), self.from_server.next_line())
            .await
            .expect("timed out waiting for server output")
            .unwrap()
            .expect("server closed output");
        serde_json::from_str(&line).expect("server wrote invalid JSON")
    }

    async fn call(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.request(id, method, params).await;
        let v = self.recv().await;
        assert_eq!(v["id"], json!(id), "unexpected message {v}");
        v
    }

    async fn initialize(&mut self, version: &str) -> Value {
        let r = self
            .call(
                1,
                "initialize",
                json!({
                    "protocolVersion": version,
                    "capabilities": {},
                    "clientInfo": { "name": "test", "version": "0" },
                }),
            )
            .await;
        self.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        r
    }

    async fn notifier(&self) -> Notifier {
        for _ in 0..500 {
            if let Some(n) = self.notifier.lock().unwrap().clone() {
                return n;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("on_ready not called");
    }

    async fn assert_silent(&mut self) {
        let r =
            tokio::time::timeout(Duration::from_millis(100), self.from_server.next_line()).await;
        assert!(r.is_err(), "expected no output, got {r:?}");
    }
}

fn modern_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": { "name": "modern", "version": "1" },
    })
}

#[tokio::test]
async fn initialize_handshake() {
    let mut h = Harness::start();
    let r = h.initialize("2025-06-18").await;
    assert_eq!(r["jsonrpc"], "2.0");
    let res = &r["result"];
    assert_eq!(res["protocolVersion"], "2025-06-18");
    assert_eq!(res["capabilities"]["tools"]["listChanged"], false);
    assert!(res["capabilities"]["logging"].is_object());
    assert_eq!(
        res["serverInfo"],
        json!({ "name": "test-server", "version": "1.2.3" })
    );
    assert_eq!(res["instructions"], "use the tools");
    assert!(res.get("resultType").is_none());
    // The initialized notification gets no reply; ping works.
    let p = h.call(2, "ping", json!({})).await;
    assert_eq!(p["result"], json!({}));
}

#[tokio::test]
async fn initialize_negotiates_versions() {
    for (asked, answered) in [
        ("2025-11-25", "2025-11-25"),
        ("2025-03-26", "2025-03-26"),
        ("2099-01-01", "2025-11-25"),
        ("2026-07-28", "2025-11-25"),
    ] {
        let mut h = Harness::start();
        let r = h.initialize(asked).await;
        assert_eq!(r["result"]["protocolVersion"], answered, "asked {asked}");
    }
}

#[tokio::test]
async fn tools_list() {
    let mut h = Harness::start();
    h.initialize("2025-06-18").await;
    let r = h.call(2, "tools/list", json!({})).await;
    let tools = r["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 5);
    assert_eq!(tools[0]["name"], "echo");
    assert_eq!(tools[0]["description"], "echo tool");
    assert_eq!(tools[0]["inputSchema"], json!({ "type": "object" }));
    // params may be omitted entirely
    h.send(json!({ "jsonrpc": "2.0", "id": "s", "method": "tools/list" }))
        .await;
    let r = h.recv().await;
    assert_eq!(r["id"], "s");
    assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 5);
}

#[tokio::test]
async fn tools_call_success_and_is_error() {
    let mut h = Harness::start();
    h.initialize("2025-06-18").await;
    let r = h
        .call(
            2,
            "tools/call",
            json!({ "name": "echo", "arguments": { "text": "hi" } }),
        )
        .await;
    assert_eq!(
        r["result"],
        json!({ "content": [{ "type": "text", "text": "hi" }] })
    );

    let r = h
        .call(3, "tools/call", json!({ "name": "fail", "arguments": {} }))
        .await;
    assert_eq!(r["result"]["isError"], true);
    assert_eq!(r["result"]["content"][0]["text"], "it failed");

    // Missing arguments default to {}.
    let r = h.call(4, "tools/call", json!({ "name": "echo" })).await;
    assert_eq!(r["result"]["content"][0]["text"], "");
}

#[tokio::test]
async fn tool_panic_becomes_is_error_and_server_survives() {
    let mut h = Harness::start();
    h.initialize("2025-06-18").await;
    let r = h.call(2, "tools/call", json!({ "name": "panic" })).await;
    assert_eq!(r["result"]["isError"], true);
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("boom")
    );
    let r = h.call(3, "ping", json!({})).await;
    assert_eq!(r["result"], json!({}));
}

#[tokio::test]
async fn invalid_params() {
    let mut h = Harness::start();
    h.initialize("2025-06-18").await;
    for (id, params) in [
        (2, json!({})),
        (3, json!({ "name": 5 })),
        (4, json!({ "name": "echo", "arguments": [1] })),
        (5, json!({ "name": "nope" })),
        (6, json!([1, 2])),
    ] {
        let r = h.call(id, "tools/call", params).await;
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
    let r = h
        .call(7, "logging/setLevel", json!({ "level": "loud" }))
        .await;
    assert_eq!(r["error"]["code"], -32602);
}

#[tokio::test]
async fn unknown_method() {
    let mut h = Harness::start();
    h.initialize("2025-06-18").await;
    let r = h.call(2, "resources/list", json!({})).await;
    assert_eq!(r["error"]["code"], -32601);
    // Unknown notifications are ignored silently.
    h.send(json!({ "jsonrpc": "2.0", "method": "notifications/whatever" }))
        .await;
    h.assert_silent().await;
}

#[tokio::test]
async fn parse_and_invalid_request_errors() {
    let mut h = Harness::start();
    h.send_raw("{not json").await;
    let r = h.recv().await;
    assert_eq!(r["error"]["code"], -32700);
    assert_eq!(r["id"], Value::Null);

    h.send_raw("[1,2]").await;
    let r = h.recv().await;
    assert_eq!(r["error"]["code"], -32600);
    assert_eq!(r["id"], Value::Null);

    h.send(json!({ "jsonrpc": "1.0", "id": 9, "method": "ping" }))
        .await;
    let r = h.recv().await;
    assert_eq!(r["error"]["code"], -32600);
    assert_eq!(r["id"], 9);

    // Blank lines are ignored, and the server still works afterwards.
    h.send_raw("").await;
    let r = h.call(10, "ping", json!({})).await;
    assert_eq!(r["result"], json!({}));
}

#[tokio::test]
async fn slow_call_does_not_block_fast_calls() {
    let mut h = Harness::start();
    h.initialize("2025-06-18").await;
    h.request(2, "tools/call", json!({ "name": "slow" })).await;
    let r = h
        .call(
            3,
            "tools/call",
            json!({ "name": "echo", "arguments": { "text": "fast" } }),
        )
        .await;
    assert_eq!(r["result"]["content"][0]["text"], "fast");
    let r = h.call(4, "ping", json!({})).await;
    assert_eq!(r["result"], json!({}));
    h.release_slow.notify_one();
    let r = h.recv().await;
    assert_eq!(r["id"], 2);
    assert_eq!(r["result"]["content"][0]["text"], "slow done");
}

#[tokio::test]
async fn cancelled_request_gets_no_response() {
    let mut h = Harness::start();
    h.initialize("2025-06-18").await;
    h.request(2, "tools/call", json!({ "name": "slow" })).await;
    h.send(json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": 2, "reason": "test" },
    }))
    .await;
    // Give the cancellation a moment, then release; no response for id 2 must appear.
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.release_slow.notify_one();
    let r = h.call(3, "ping", json!({})).await;
    assert_eq!(r["result"], json!({}));
    h.assert_silent().await;
}

#[tokio::test]
async fn logging_emission_and_filtering() {
    let mut h = Harness::start();
    let n = h.notifier().await;
    // Nothing goes out before initialize.
    n.log("error", "app", json!("too early"));
    h.assert_silent().await;

    h.initialize("2025-06-18").await;
    // Default level is info.
    n.log("debug", "app", json!("hidden"));
    n.log("info", "app", json!({ "msg": "shown" }));
    let m = h.recv().await;
    assert_eq!(m["method"], "notifications/message");
    assert!(m.get("id").is_none());
    assert_eq!(
        m["params"],
        json!({ "level": "info", "logger": "app", "data": { "msg": "shown" } })
    );

    let r = h
        .call(2, "logging/setLevel", json!({ "level": "error" }))
        .await;
    assert_eq!(r["result"], json!({}));
    n.log("warning", "app", json!("hidden"));
    n.log("warn", "app", json!("hidden"));
    n.log("error", "app", json!("shown"));
    let m = h.recv().await;
    assert_eq!(m["params"]["level"], "error");
    assert_eq!(m["params"]["data"], "shown");
    assert!(!n.enabled("warning"));
    assert!(n.enabled("critical"));

    let r = h
        .call(3, "logging/setLevel", json!({ "level": "debug" }))
        .await;
    assert!(r["result"].is_object());
    // Request-scoped logging from a legacy tool call follows the session level.
    h.request(4, "tools/call", json!({ "name": "log" })).await;
    assert_eq!(h.recv().await["params"]["data"], "dbg");
    assert_eq!(h.recv().await["params"]["data"], "warn");
    assert_eq!(h.recv().await["id"], 4);
}

#[tokio::test]
async fn modern_requests() {
    let mut h = Harness::start();
    // server/discover without initialize.
    let r = h
        .call(1, "server/discover", json!({ "_meta": modern_meta() }))
        .await;
    let res = &r["result"];
    assert_eq!(res["resultType"], "complete");
    assert_eq!(res["supportedVersions"], json!(["2026-07-28"]));
    assert!(res["capabilities"]["tools"].is_object());
    assert_eq!(res["instructions"], "use the tools");
    assert_eq!(
        res["_meta"]["io.modelcontextprotocol/serverInfo"],
        json!({ "name": "test-server", "version": "1.2.3" })
    );

    let r = h
        .call(
            2,
            "tools/call",
            json!({ "name": "echo", "arguments": { "text": "m" }, "_meta": modern_meta() }),
        )
        .await;
    assert_eq!(r["result"]["resultType"], "complete");
    assert_eq!(r["result"]["content"][0]["text"], "m");

    let r = h
        .call(3, "tools/list", json!({ "_meta": modern_meta() }))
        .await;
    assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 5);
    assert_eq!(r["result"]["resultType"], "complete");

    // Unsupported version.
    let mut meta = modern_meta();
    meta["io.modelcontextprotocol/protocolVersion"] = json!("1900-01-01");
    let r = h.call(4, "ping", json!({ "_meta": meta })).await;
    assert_eq!(r["error"]["code"], -32022);
    assert_eq!(r["error"]["data"]["requested"], "1900-01-01");
    assert_eq!(r["error"]["data"]["supported"][0], "2026-07-28");

    // Missing clientCapabilities.
    let r = h
        .call(
            5,
            "ping",
            json!({ "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28" } }),
        )
        .await;
    assert_eq!(r["error"]["code"], -32602);

    // Invalid log level.
    let mut meta = modern_meta();
    meta["io.modelcontextprotocol/logLevel"] = json!("chatty");
    let r = h.call(6, "ping", json!({ "_meta": meta })).await;
    assert_eq!(r["error"]["code"], -32602);
}

#[tokio::test]
async fn modern_logging_is_request_scoped() {
    let mut h = Harness::start();
    // Without logLevel: no log messages, and the session notifier stays silent (no initialize).
    let r = h
        .call(
            1,
            "tools/call",
            json!({ "name": "log", "_meta": modern_meta() }),
        )
        .await;
    assert_eq!(r["result"]["content"][0]["text"], "logged");
    h.notifier().await.log("emergency", "app", json!("x"));
    h.assert_silent().await;

    let mut meta = modern_meta();
    meta["io.modelcontextprotocol/logLevel"] = json!("info");
    h.request(2, "tools/call", json!({ "name": "log", "_meta": meta }))
        .await;
    let m = h.recv().await;
    assert_eq!(m["method"], "notifications/message");
    assert_eq!(m["params"]["level"], "warning");
    assert_eq!(h.recv().await["id"], 2);
}

#[tokio::test]
async fn eof_shuts_down_with_requests_in_flight() {
    let mut h = Harness::start();
    h.initialize("2025-06-18").await;
    h.request(2, "tools/call", json!({ "name": "slow" })).await;
    let r = h.call(3, "ping", json!({})).await;
    assert_eq!(r["id"], 3);
    let notifier = h.notifier().await;
    drop(h.to_server);
    let res = tokio::time::timeout(Duration::from_secs(5), h.server)
        .await
        .expect("server did not stop at EOF")
        .unwrap();
    assert!(res.is_ok());
    // Output is closed and the aborted slow call wrote nothing.
    assert!(h.from_server.next_line().await.unwrap().is_none());
    // Logging after shutdown is a harmless no-op.
    notifier.log("error", "app", json!("late"));
}

#[test]
fn disconnected_notifier_is_noop() {
    let n = Notifier::disconnected();
    n.log("error", "x", json!(1));
    assert!(!n.enabled("emergency"));
}
