//! Minimal MCP server over stdio (JSON-RPC 2.0, newline-delimited).
//!
//! The server is *dual-era* in the sense of the MCP specification:
//!
//! - **Legacy** clients (protocol `2025-11-25` and earlier, which includes Claude Code today) open with
//!   `initialize`. The server negotiates a version from [`LEGACY_PROTOCOL_VERSIONS`] (answering with the
//!   newest one for versions it does not know) and serves the session.
//! - **Modern** clients (protocol `2026-07-28`) carry `io.modelcontextprotocol/protocolVersion` and
//!   `io.modelcontextprotocol/clientCapabilities` in every request's `_meta`. Such requests are validated
//!   and answered statelessly with `resultType` and `serverInfo` in the result. `server/discover` is
//!   supported. Unknown versions get `UnsupportedProtocolVersionError` (-32022).
//!
//! Supported methods: `initialize`, `server/discover`, `ping`, `tools/list`, `tools/call`,
//! `logging/setLevel`; notifications `notifications/initialized` and `notifications/cancelled`
//! (which aborts the in-flight request). Outbound: `notifications/message`. Unknown methods get -32601.
//!
//! Every request runs on its own task, so a long `tools/call` never blocks `ping` or other calls. All
//! output goes through a single writer task, one JSON message per line. Panics in the handler are caught
//! and reported (as an `isError` tool result for `tools/call`, as -32603 otherwise).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::any::Any;
use std::collections::HashMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The newest protocol revision this server implements (stateless, per-request `_meta`).
pub const LATEST_PROTOCOL_VERSION: &str = "2026-07-28";
/// Modern (per-request metadata) revisions, newest first.
pub const MODERN_PROTOCOL_VERSIONS: &[&str] = &["2026-07-28"];
/// Legacy (`initialize` handshake) revisions, newest first. The first is the fallback answer to an
/// `initialize` that requests a version the server does not know.
pub const LEGACY_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// JSON-RPC / MCP error codes used by the server.
pub mod error_code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
}

const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_LOG_LEVEL: &str = "io.modelcontextprotocol/logLevel";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Content {
    Text { text: String },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolResult {
    pub content: Vec<Content>,
    #[serde(
        rename = "isError",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub is_error: bool,
}

impl ToolResult {
    pub fn text(s: impl Into<String>) -> ToolResult {
        ToolResult {
            content: vec![Content::Text { text: s.into() }],
            is_error: false,
        }
    }
    pub fn error(s: impl Into<String>) -> ToolResult {
        ToolResult {
            content: vec![Content::Text { text: s.into() }],
            is_error: true,
        }
    }
}

/// Application hook for tool listing and invocation.
pub trait Handler: Send + Sync {
    fn list_tools(&self) -> Vec<Tool>;
    fn call_tool<'a>(&'a self, name: &'a str, arguments: Value) -> BoxFuture<'a, ToolResult>;

    /// Like [`Handler::call_tool`], with a per-request context for request-scoped log messages.
    /// The server always calls this; the default forwards to `call_tool`.
    fn call_tool_with_context<'a>(
        &'a self,
        name: &'a str,
        arguments: Value,
        ctx: CallContext,
    ) -> BoxFuture<'a, ToolResult> {
        let _ = ctx;
        self.call_tool(name, arguments)
    }
}

// ---------------------------------------------------------------------------------------------
// Log levels and notifier
// ---------------------------------------------------------------------------------------------

/// RFC 5424 levels as used by MCP, lowest severity first.
pub const LOG_LEVELS: &[&str] = &[
    "debug",
    "info",
    "notice",
    "warning",
    "error",
    "critical",
    "alert",
    "emergency",
];

const LEVEL_OFF: u8 = u8::MAX;
const LEVEL_DEFAULT: u8 = 1; // info

/// Exact MCP level name to rank.
fn level_rank(level: &str) -> Option<u8> {
    LOG_LEVELS.iter().position(|l| *l == level).map(|i| i as u8)
}

/// Lenient mapping for levels passed by application code (`warn`, `trace`, ...).
fn level_rank_lenient(level: &str) -> u8 {
    match level {
        "trace" => 0,
        "warn" => 3,
        "fatal" => 5,
        other => level_rank(other).unwrap_or(LEVEL_DEFAULT),
    }
}

fn level_name(rank: u8) -> &'static str {
    LOG_LEVELS[(rank as usize).min(LOG_LEVELS.len() - 1)]
}

/// Handle for sending notifications (e.g. log messages) to the client from anywhere.
///
/// Session-wide log messages are only sent to legacy clients after `initialize` (default threshold
/// `info`, changed by `logging/setLevel`). Modern clients receive log messages only for requests that
/// asked for them, through [`CallContext::log`].
#[derive(Clone)]
pub struct Notifier {
    tx: Option<mpsc::UnboundedSender<String>>,
    level: Arc<AtomicU8>,
}

impl Notifier {
    /// A notifier that is not connected to any server; every call is a no-op. Useful in tests.
    pub fn disconnected() -> Notifier {
        Notifier {
            tx: None,
            level: Arc::new(AtomicU8::new(LEVEL_OFF)),
        }
    }

    /// Send a `notifications/message` with the given level (`debug`, `info`, `notice`, `warning`,
    /// `error`, `critical`, `alert`, `emergency`), if the client's level lets it through.
    pub fn log(&self, level: &str, logger: &str, data: Value) {
        let rank = level_rank_lenient(level);
        if rank >= self.level.load(Ordering::Relaxed) {
            self.send_log(rank, logger, data);
        }
    }

    /// Whether a message at `level` would currently be sent.
    pub fn enabled(&self, level: &str) -> bool {
        self.tx.is_some() && level_rank_lenient(level) >= self.level.load(Ordering::Relaxed)
    }

    fn send_log(&self, rank: u8, logger: &str, data: Value) {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": "notifications/message",
            "params": { "level": level_name(rank), "logger": logger, "data": data },
        });
        self.send(&msg);
    }

    fn send(&self, msg: &Value) {
        if let Some(tx) = &self.tx {
            // A closed channel means the server has shut down; drop the message.
            let _ = tx.send(msg.to_string());
        }
    }
}

/// Per-request context passed to [`Handler::call_tool_with_context`].
#[derive(Clone)]
pub struct CallContext {
    notifier: Notifier,
    /// Request-scoped level from a modern request's `_meta`; `None` for legacy requests.
    request_level: Option<u8>,
    modern: bool,
}

impl CallContext {
    /// Send a log message associated with this request. For modern requests it is sent only when the
    /// request carried `io.modelcontextprotocol/logLevel` and `level` is at or above it; for legacy
    /// requests the session level applies (as for [`Notifier::log`]).
    pub fn log(&self, level: &str, logger: &str, data: Value) {
        let rank = level_rank_lenient(level);
        let threshold = if self.modern {
            self.request_level.unwrap_or(LEVEL_OFF)
        } else {
            self.notifier.level.load(Ordering::Relaxed)
        };
        if rank >= threshold {
            self.notifier.send_log(rank, logger, data);
        }
    }

    /// The session-wide notifier.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// Whether the request came from a modern (per-request `_meta`) client.
    pub fn is_modern(&self) -> bool {
        self.modern
    }
}

// ---------------------------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------------------------

/// Serve MCP on stdin/stdout until stdin closes. Returns the notifier for the duration via `on_ready`.
pub async fn serve_stdio(
    info: ServerInfo,
    handler: Arc<dyn Handler>,
    on_ready: Option<Box<dyn FnOnce(Notifier) + Send>>,
) -> std::io::Result<()> {
    serve(
        tokio::io::stdin(),
        tokio::io::stdout(),
        info,
        handler,
        on_ready,
    )
    .await
}

struct Shared {
    info: ServerInfo,
    handler: Arc<dyn Handler>,
    notifier: Notifier,
    inflight: Mutex<HashMap<String, AbortHandle>>,
}

/// Serve MCP over any byte stream pair until `reader` reaches EOF. In-flight requests are aborted at
/// EOF and queued output is flushed before returning.
pub async fn serve<R, W>(
    reader: R,
    writer: W,
    info: ServerInfo,
    handler: Arc<dyn Handler>,
    on_ready: Option<Box<dyn FnOnce(Notifier) + Send>>,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, rx) = mpsc::unbounded_channel::<String>();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let writer_task = tokio::spawn(write_loop(writer, rx, stop_rx));

    let notifier = Notifier {
        tx: Some(tx),
        level: Arc::new(AtomicU8::new(LEVEL_OFF)),
    };
    let shared = Arc::new(Shared {
        info,
        handler,
        notifier: notifier.clone(),
        inflight: Mutex::new(HashMap::new()),
    });
    if let Some(f) = on_ready {
        f(notifier);
    }

    let result = read_loop(reader, &shared).await;

    let handles: Vec<AbortHandle> = shared
        .inflight
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, h)| h)
        .collect();
    for h in handles {
        h.abort();
    }
    let _ = stop_tx.send(());
    match writer_task.await {
        Ok(Err(e)) => log::debug!("mcp writer ended with error: {e}"),
        Err(e) => log::warn!("mcp writer task failed: {e}"),
        Ok(Ok(())) => {}
    }
    result
}

async fn write_loop<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut rx: mpsc::UnboundedReceiver<String>,
    mut stop: oneshot::Receiver<()>,
) -> std::io::Result<()> {
    async fn put<W: AsyncWrite + Unpin>(w: &mut W, line: String) -> std::io::Result<()> {
        let mut buf = line.into_bytes();
        buf.push(b'\n');
        w.write_all(&buf).await?;
        w.flush().await
    }
    loop {
        tokio::select! {
            biased;
            line = rx.recv() => match line {
                Some(line) => put(&mut writer, line).await?,
                None => break,
            },
            _ = &mut stop => {
                while let Ok(line) = rx.try_recv() {
                    put(&mut writer, line).await?;
                }
                break;
            }
        }
    }
    writer.flush().await?;
    let _ = writer.shutdown().await;
    Ok(())
}

async fn read_loop<R: AsyncRead + Unpin>(reader: R, shared: &Arc<Shared>) -> std::io::Result<()> {
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf).await? == 0 {
            return Ok(());
        }
        if buf.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let msg: Value = match serde_json::from_slice(&buf) {
            Ok(v) => v,
            Err(e) => {
                send_error(
                    shared,
                    Value::Null,
                    error_code::PARSE_ERROR,
                    format!("Parse error: {e}"),
                    None,
                );
                continue;
            }
        };
        handle_message(shared, msg);
    }
}

fn handle_message(shared: &Arc<Shared>, msg: Value) {
    let Value::Object(mut obj) = msg else {
        send_error(
            shared,
            Value::Null,
            error_code::INVALID_REQUEST,
            "Invalid Request: expected a JSON object",
            None,
        );
        return;
    };
    let id = obj.remove("id");
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        let id = id.filter(valid_id).unwrap_or(Value::Null);
        send_error(
            shared,
            id,
            error_code::INVALID_REQUEST,
            "Invalid Request: jsonrpc must be \"2.0\"",
            None,
        );
        return;
    }
    let method = match obj.remove("method") {
        Some(Value::String(m)) => m,
        Some(_) => {
            let id = id.filter(valid_id).unwrap_or(Value::Null);
            send_error(
                shared,
                id,
                error_code::INVALID_REQUEST,
                "Invalid Request: method must be a string",
                None,
            );
            return;
        }
        None => {
            if obj.contains_key("result") || obj.contains_key("error") {
                // A response from the client; the server never sends requests, so ignore it.
                log::debug!("mcp: ignoring unexpected response from client");
            } else {
                let id = id.filter(valid_id).unwrap_or(Value::Null);
                send_error(
                    shared,
                    id,
                    error_code::INVALID_REQUEST,
                    "Invalid Request: missing method",
                    None,
                );
            }
            return;
        }
    };
    let params = obj.remove("params");
    match id {
        None => handle_notification(shared, &method, params),
        Some(id) if valid_id(&id) => spawn_request(shared, id, method, params),
        Some(_) => send_error(
            shared,
            Value::Null,
            error_code::INVALID_REQUEST,
            "Invalid Request: id must be a string or integer",
            None,
        ),
    }
}

fn valid_id(id: &Value) -> bool {
    id.is_string() || id.is_i64() || id.is_u64()
}

fn id_key(id: &Value) -> String {
    id.to_string()
}

fn handle_notification(shared: &Arc<Shared>, method: &str, params: Option<Value>) {
    match method {
        "notifications/initialized" => log::debug!("mcp: client initialized"),
        "notifications/cancelled" => {
            let Some(request_id) = params.as_ref().and_then(|p| p.get("requestId")) else {
                return;
            };
            let key = id_key(request_id);
            let handle = shared
                .inflight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            if let Some(h) = handle {
                log::debug!("mcp: cancelling request {key}");
                h.abort();
            }
        }
        other => log::debug!("mcp: ignoring notification {other}"),
    }
}

fn spawn_request(shared: &Arc<Shared>, id: Value, method: String, params: Option<Value>) {
    let key = id_key(&id);
    let task_shared = shared.clone();
    let task_key = key.clone();
    let cancellable = method != "initialize";
    // Hold the lock across spawn so the task's own removal cannot run before the insert.
    let mut inflight = shared.inflight.lock().unwrap_or_else(|e| e.into_inner());
    let task = tokio::spawn(async move {
        let outcome = CatchUnwind::new(process(&task_shared, &method, params)).await;
        let response = match outcome {
            Ok(Ok(result)) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Ok(Err(e)) => e.into_response(id),
            Err(panic) => RpcError::new(
                error_code::INTERNAL_ERROR,
                format!(
                    "Internal error: handler panicked: {}",
                    panic_message(&*panic)
                ),
            )
            .into_response(id),
        };
        let removed = task_shared
            .inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&task_key);
        // If the entry is gone the request was cancelled (or EOF hit); send nothing more for it.
        if removed.is_some() || !cancellable {
            task_shared.notifier.send(&response);
        }
    });
    if cancellable {
        inflight.insert(key, task.abort_handle());
    }
}

#[derive(Debug)]
struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> RpcError {
        RpcError {
            code,
            message: message.into(),
            data: None,
        }
    }
    fn invalid_params(message: impl Into<String>) -> RpcError {
        RpcError::new(error_code::INVALID_PARAMS, message)
    }
    fn into_response(self, id: Value) -> Value {
        error_response(id, self.code, self.message, self.data)
    }
}

fn error_response(id: Value, code: i64, message: impl Into<String>, data: Option<Value>) -> Value {
    let mut error = json!({ "code": code, "message": message.into() });
    if let Some(d) = data {
        error["data"] = d;
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": error })
}

fn send_error(
    shared: &Shared,
    id: Value,
    code: i64,
    message: impl Into<String>,
    data: Option<Value>,
) {
    shared
        .notifier
        .send(&error_response(id, code, message, data));
}

/// Request era derived from `_meta`.
struct Era {
    modern: bool,
    log_level: Option<u8>,
}

fn classify(params: &Map<String, Value>) -> Result<Era, RpcError> {
    let meta = match params.get("_meta") {
        None | Some(Value::Null) => {
            return Ok(Era {
                modern: false,
                log_level: None,
            });
        }
        Some(Value::Object(m)) => m,
        Some(_) => return Err(RpcError::invalid_params("_meta must be an object")),
    };
    let Some(version) = meta.get(META_PROTOCOL_VERSION) else {
        return Ok(Era {
            modern: false,
            log_level: None,
        });
    };
    let Some(version) = version.as_str() else {
        return Err(RpcError::invalid_params(format!(
            "{META_PROTOCOL_VERSION} must be a string"
        )));
    };
    if LEGACY_PROTOCOL_VERSIONS.contains(&version) {
        return Ok(Era {
            modern: false,
            log_level: None,
        });
    }
    if !MODERN_PROTOCOL_VERSIONS.contains(&version) {
        let supported: Vec<&str> = MODERN_PROTOCOL_VERSIONS
            .iter()
            .chain(LEGACY_PROTOCOL_VERSIONS)
            .copied()
            .collect();
        return Err(RpcError {
            code: error_code::UNSUPPORTED_PROTOCOL_VERSION,
            message: "Unsupported protocol version".into(),
            data: Some(json!({ "supported": supported, "requested": version })),
        });
    }
    if !meta
        .get(META_CLIENT_CAPABILITIES)
        .is_some_and(Value::is_object)
    {
        return Err(RpcError::invalid_params(format!(
            "missing required _meta field {META_CLIENT_CAPABILITIES}"
        )));
    }
    let log_level = match meta.get(META_LOG_LEVEL) {
        None => None,
        Some(v) => match v.as_str().and_then(level_rank) {
            Some(r) => Some(r),
            None => {
                return Err(RpcError::invalid_params(format!(
                    "invalid {META_LOG_LEVEL}: {v}"
                )));
            }
        },
    };
    Ok(Era {
        modern: true,
        log_level,
    })
}

fn capabilities() -> Value {
    json!({ "tools": { "listChanged": false }, "logging": {} })
}

async fn process(shared: &Shared, method: &str, params: Option<Value>) -> Result<Value, RpcError> {
    let params = match params {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m,
        Some(_) => return Err(RpcError::invalid_params("params must be an object")),
    };
    let era = if method == "initialize" {
        Era {
            modern: false,
            log_level: None,
        }
    } else {
        classify(&params)?
    };
    let server_info = json!({ "name": shared.info.name, "version": shared.info.version });

    let mut result = match method {
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(Value::as_str);
            let version = requested
                .filter(|v| LEGACY_PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(LEGACY_PROTOCOL_VERSIONS[0]);
            let _ = shared.notifier.level.compare_exchange(
                LEVEL_OFF,
                LEVEL_DEFAULT,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
            let mut r = json!({
                "protocolVersion": version,
                "capabilities": capabilities(),
                "serverInfo": server_info,
            });
            if let Some(instr) = &shared.info.instructions {
                r["instructions"] = json!(instr);
            }
            r
        }
        "server/discover" => {
            let mut r = json!({
                "supportedVersions": MODERN_PROTOCOL_VERSIONS,
                "capabilities": capabilities(),
            });
            if let Some(instr) = &shared.info.instructions {
                r["instructions"] = json!(instr);
            }
            r
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": shared.handler.list_tools() }),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError::invalid_params("tools/call requires a string \"name\""))?
                .to_string();
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => Value::Object(Map::new()),
                Some(v @ Value::Object(_)) => v.clone(),
                Some(_) => {
                    return Err(RpcError::invalid_params(
                        "tools/call \"arguments\" must be an object",
                    ));
                }
            };
            if !shared.handler.list_tools().iter().any(|t| t.name == name) {
                return Err(RpcError::invalid_params(format!("Unknown tool: {name}")));
            }
            let ctx = CallContext {
                notifier: shared.notifier.clone(),
                request_level: era.log_level,
                modern: era.modern,
            };
            let fut = shared.handler.call_tool_with_context(&name, arguments, ctx);
            let tool_result = match CatchUnwind::new(fut).await {
                Ok(r) => r,
                Err(panic) => {
                    log::error!("mcp: tool {name} panicked: {}", panic_message(&*panic));
                    ToolResult::error(format!(
                        "internal error: tool {name} panicked: {}",
                        panic_message(&*panic)
                    ))
                }
            };
            serde_json::to_value(tool_result).map_err(|e| {
                RpcError::new(error_code::INTERNAL_ERROR, format!("serialize result: {e}"))
            })?
        }
        "logging/setLevel" => {
            let rank = params
                .get("level")
                .and_then(Value::as_str)
                .and_then(level_rank)
                .ok_or_else(|| {
                    RpcError::invalid_params("logging/setLevel requires a valid \"level\"")
                })?;
            shared.notifier.level.store(rank, Ordering::Relaxed);
            json!({})
        }
        other => {
            return Err(RpcError::new(
                error_code::METHOD_NOT_FOUND,
                format!("Method not found: {other}"),
            ));
        }
    };

    if era.modern || method == "server/discover" {
        let obj = result.as_object_mut().expect("results are objects");
        obj.insert("resultType".into(), json!("complete"));
        let meta = obj.entry("_meta").or_insert_with(|| json!({}));
        if let Value::Object(m) = meta {
            m.insert(META_SERVER_INFO.into(), server_info);
        }
    }
    Ok(result)
}

// ---------------------------------------------------------------------------------------------
// Panic capture without the `futures` crate
// ---------------------------------------------------------------------------------------------

struct CatchUnwind<F> {
    inner: Pin<Box<F>>,
}

impl<F: Future> CatchUnwind<F> {
    fn new(f: F) -> Self {
        CatchUnwind { inner: Box::pin(f) }
    }
}

impl<F: Future> Future for CatchUnwind<F> {
    type Output = Result<F::Output, Box<dyn Any + Send>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let inner = self.inner.as_mut();
        match std::panic::catch_unwind(AssertUnwindSafe(|| inner.poll(cx))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(v)) => Poll::Ready(Ok(v)),
            Err(panic) => Poll::Ready(Err(panic)),
        }
    }
}

fn panic_message(panic: &(dyn Any + Send)) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

#[cfg(test)]
mod tests;
