//! Adapter from `mccore::tools::Tools` to the MCP server's `Handler`.

use mccore::tools::Tools;
use mcp::{BoxFuture, Handler, Tool, ToolResult};
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;

pub struct ToolsHandler {
    tools: Arc<Tools>,
}

impl ToolsHandler {
    pub fn new(tools: Arc<Tools>) -> ToolsHandler {
        ToolsHandler { tools }
    }
}

impl Handler for ToolsHandler {
    fn list_tools(&self) -> Vec<Tool> {
        self.tools
            .specs()
            .into_iter()
            .map(|s| Tool {
                name: s.name,
                description: s.description,
                input_schema: s.input_schema,
            })
            .collect()
    }

    fn call_tool<'a>(&'a self, name: &'a str, arguments: Value) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let started = Instant::now();
            log::debug!("tool {name} called with {arguments}");
            match self.tools.call(name, arguments).await {
                Ok(v) => {
                    log::info!("tool {name} ok in {} ms", started.elapsed().as_millis());
                    let text = serde_json::to_string_pretty(&v).unwrap_or_else(|e| e.to_string());
                    ToolResult::text(text)
                }
                Err(e) => {
                    log::warn!(
                        "tool {name} failed in {} ms: {e}",
                        started.elapsed().as_millis()
                    );
                    ToolResult::error(e.to_string())
                }
            }
        })
    }
}

/// Server instructions shown to the model at `initialize`.
pub const INSTRUCTIONS: &str = "\
mcbridge sits between a Minecraft game client and its server and lets you observe the game and act \
as the player. Each configured proxy has a name; pass it as `target` only when several proxies run.

Start with `status` to see whether a game client is connected (status `connected`), who the player \
is, and where they are. Notes such as `auth_required` mean the proxy cannot sign in upstream until \
someone runs `mcbridge auth <edition>` in a terminal. `unsupported_version` means the game client \
is newer than the proxy's data: the player can play, but observation and the acting tools are off \
until mcbridge is updated (`make add-version`); tell the user rather than retrying.

- `run_commands`: run commands as the player, in order, with per-command output.
- `build`: build boxes, hollow boxes, spheres, cylinders, lines and explicit block lists with the \
fewest /fill and /setblock commands. Use `dry_run` to preview and `verify` to check the result. \
Its command feedback is kept out of the player's chat (Java).
- `structure_save`, `structure_list`, `structure_paste`: save a region of loaded blocks as a \
Sponge `.schem` file, list saved and downloaded ones, and paste one rotated or mirrored at a \
position (the minimum corner of the result). Save a site before building on it to be able to undo \
(paste it back with `skip_air` false). Java only.
- `place_blocks`: real client block placement for detail work where commands are not allowed.
- `blocks`: query loaded chunks (at, region, find, surface, heightmap). Survey a building site with \
one `heightmap` (with `ground` to see through trees) rather than many `surface` calls.
- `teleport`: /tp with confirmation from the stream.
- `players`, `entities`, `inventory`: live state. `chat`: send a message.
- `events`: read the event log; pass the returned `next` as `after` and use `wait_ms` to long-poll.

Commands need the player to have permission on the server (operator or cheats enabled).";

#[cfg(test)]
mod tests {
    use super::*;
    use mccore::testing::MockBackend;
    use mccore::{Backend, CommandResult, Edition, Error, Status};
    use mcp::Content;
    use serde_json::json;

    fn handler() -> (Arc<MockBackend>, ToolsHandler) {
        let b = Arc::new(MockBackend::new("main", Edition::Java).with_status(Status::Connected));
        let tools = Tools::new(vec![b.clone() as Arc<dyn Backend>]);
        (b, ToolsHandler::new(Arc::new(tools)))
    }

    fn text(r: &ToolResult) -> &str {
        match &r.content[0] {
            Content::Text { text } => text,
        }
    }

    #[test]
    fn lists_all_tools() {
        let (_, h) = handler();
        let tools = h.list_tools();
        assert!(tools.iter().any(|t| t.name == "build"));
        assert!(tools.iter().any(|t| t.name == "structure_paste"));
        assert!(tools.iter().any(|t| t.name == "build"));
        let v = serde_json::to_value(&tools[0]).unwrap();
        assert_eq!(v["inputSchema"]["type"], "object");
    }

    #[test]
    fn results_are_pretty_json_and_errors_flagged() {
        crate::test_block_on(async {
            let (b, h) = handler();
            let r = h.call_tool("status", json!({})).await;
            assert!(!r.is_error);
            assert!(text(&r).contains("\n  {"), "{}", text(&r));
            let v: Value = serde_json::from_str(text(&r)).unwrap();
            assert_eq!(v[0]["name"], "main");

            let r = h.call_tool("nope", json!({})).await;
            assert!(r.is_error);
            assert!(text(&r).contains("unknown tool"));

            b.push_command_result(Err(Error::NotConnected));
            let r = h
                .call_tool("teleport", json!({"x": 0, "y": 0, "z": 0}))
                .await;
            assert!(r.is_error);
            assert_eq!(text(&r), "not connected");

            b.push_command_result(Ok(CommandResult {
                command: "say hi".into(),
                success: Some(true),
                output: vec![],
                elapsed_ms: 1,
                withheld: 0,
            }));
            let r = h
                .call_tool("run_commands", json!({"commands": ["say hi"]}))
                .await;
            assert!(!r.is_error);
            assert_eq!(b.commands().last().map(String::as_str), Some("say hi"));
        })
    }
}
