//! Minimal MCP server over stdio (JSON-RPC 2.0, newline-delimited). Implemented by the mcp agent.
//!
//! Supports `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`,
//! `logging/setLevel` and outbound `notifications/message`. Unknown methods get a JSON-RPC
//! "method not found" error. Requests are handled concurrently; `tools/call` may run for a long
//! time (long polls, builds) without blocking other requests.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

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
}

/// Handle for sending notifications (e.g. log messages) to the client from anywhere.
#[derive(Clone)]
pub struct Notifier {
    _private: (),
}

impl Notifier {
    /// Send a `notifications/message` with the given level (`debug`, `info`, `warning`, `error`).
    pub fn log(&self, _level: &str, _logger: &str, _data: Value) {}
}

/// Serve MCP on stdin/stdout until stdin closes. Returns the notifier for the duration via `on_ready`.
pub async fn serve_stdio(
    _info: ServerInfo,
    _handler: Arc<dyn Handler>,
    _on_ready: Option<Box<dyn FnOnce(Notifier) + Send>>,
) -> std::io::Result<()> {
    Err(std::io::Error::other("mcp server not implemented yet"))
}
