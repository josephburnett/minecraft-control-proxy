//! MCP tool definitions and execution against a set of [`Backend`]s. Implemented by the core agent.
//!
//! This module is independent of the `mcp` crate's transport: it exposes tool descriptors as
//! JSON schema values and an async `call` that returns JSON content, so the binary can adapt it
//! to the MCP server with a thin shim.

use crate::{Backend, Error};
use serde_json::Value;
use std::sync::Arc;

/// Descriptor of one tool for `tools/list`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// The tool layer over all configured backends.
pub struct Tools {
    backends: Vec<Arc<dyn Backend>>,
}

impl Tools {
    pub fn new(backends: Vec<Arc<dyn Backend>>) -> Tools {
        Tools { backends }
    }

    pub fn backends(&self) -> &[Arc<dyn Backend>] {
        &self.backends
    }

    /// All tool descriptors.
    pub fn specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    /// Execute a tool. Returns JSON to render as the tool result text.
    pub async fn call(&self, name: &str, _args: Value) -> Result<Value, Error> {
        Err(Error::Unsupported(format!(
            "tool {name} not implemented yet"
        )))
    }
}
