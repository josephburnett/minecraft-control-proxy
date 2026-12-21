//! MCP tool definitions and execution against a set of [`Backend`]s.
//!
//! This module is independent of the `mcp` crate's transport: it exposes tool descriptors as
//! JSON schema values and an async `call` that returns JSON content, so the binary can adapt it
//! to the MCP server with a thin shim.

use crate::build::{self, Shape};
use crate::structures::{self, Store};
use crate::transform::{Mirror, Transform};
use crate::{Backend, BlockPos, BlockState, Dimension, Edition, Error, Event, Status, Vec3};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Descriptor of one tool for `tools/list`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// Largest region volume `blocks` returns.
pub const MAX_REGION_VOLUME: i64 = 65536;
/// Largest `find` radius.
pub const MAX_FIND_RADIUS: i32 = 64;
/// Largest side of a `heightmap` rectangle.
pub const MAX_HEIGHTMAP_SIDE: i64 = 128;
/// Positions sampled by `build` with `verify`.
pub const VERIFY_SAMPLES: usize = 200;
/// Pause before verification so block updates triggered by the last commands arrive.
const VERIFY_SETTLE: Duration = Duration::from_millis(300);
/// Details listed per category (failures, mismatches) before truncating.
const MAX_LISTED: usize = 20;

/// The tool layer over all configured backends.
pub struct Tools {
    backends: Vec<Arc<dyn Backend>>,
    notes: Mutex<HashMap<String, Map<String, Value>>>,
    store: Store,
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T, Error> {
    let args = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(args).map_err(|e| Error::Invalid(format!("arguments: {e}")))
}

fn to_value<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn status_name(s: Status) -> String {
    to_value(&s).as_str().unwrap_or("unknown").to_string()
}

fn parse_dimension(s: &str) -> Dimension {
    match s.trim().trim_start_matches("minecraft:") {
        "overworld" => Dimension::Overworld,
        "nether" | "the_nether" => Dimension::Nether,
        "end" | "the_end" => Dimension::End,
        other => Dimension::Other(other.to_string()),
    }
}

fn block_value(b: &Option<BlockState>) -> Value {
    match b {
        Some(b) => Value::String(b.to_string()),
        None => Value::Null,
    }
}

/// Whether the world block satisfies the expected block: same name (any air counts as air) and
/// every property the expectation names has the expected value.
fn block_matches(expected: &BlockState, actual: &BlockState) -> bool {
    if expected.is_air() || actual.is_air() {
        return expected.is_air() && actual.is_air();
    }
    expected.name == actual.name
        && expected.properties.iter().all(|(k, v)| {
            actual
                .properties
                .get(k)
                .is_some_and(|a| a.trim_matches('"') == v.trim_matches('"'))
        })
}

/// Format a coordinate without a trailing `.0`.
fn num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

// ---- argument structs ------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetArgs {
    #[serde(default)]
    target: Option<String>,
}

fn default_true() -> bool {
    true
}
fn default_timeout() -> u64 {
    3000
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunCommandsArgs {
    #[serde(default)]
    target: Option<String>,
    commands: Vec<String>,
    #[serde(default = "default_true")]
    stop_on_error: bool,
    #[serde(default)]
    delay_ms: u64,
    #[serde(default = "default_timeout")]
    timeout_ms: u64,
    #[serde(default)]
    quiet: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuildArgs {
    #[serde(default)]
    target: Option<String>,
    shapes: Vec<Shape>,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    verify: bool,
    #[serde(default)]
    delay_ms: u64,
    #[serde(default = "default_timeout")]
    timeout_ms: u64,
    #[serde(default)]
    stop_on_error: bool,
    #[serde(default)]
    edition: Option<Edition>,
    #[serde(default = "default_true")]
    quiet: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StructureSaveArgs {
    #[serde(default)]
    target: Option<String>,
    name: String,
    from: BlockPos,
    to: BlockPos,
    #[serde(default)]
    dimension: Option<String>,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StructurePasteArgs {
    #[serde(default)]
    target: Option<String>,
    name: String,
    position: BlockPos,
    #[serde(default)]
    rotate: u32,
    #[serde(default)]
    mirror: Mirror,
    #[serde(default = "default_true")]
    skip_air: bool,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    verify: bool,
    #[serde(default)]
    delay_ms: u64,
    #[serde(default = "default_timeout")]
    timeout_ms: u64,
    #[serde(default)]
    stop_on_error: bool,
    #[serde(default = "default_true")]
    quiet: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceItem {
    pos: BlockPos,
    block: String,
}

fn default_place_delay() -> u64 {
    50
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceBlocksArgs {
    #[serde(default)]
    target: Option<String>,
    blocks: Vec<PlaceItem>,
    #[serde(default = "default_place_delay")]
    delay_ms: u64,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
enum BlocksQuery {
    At,
    Region,
    Find,
    Surface,
    Heightmap,
}

/// A corner whose `y` is optional (heightmap rectangles have none).
#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct Corner {
    x: i32,
    #[serde(default)]
    y: Option<i32>,
    z: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BlocksArgs {
    #[serde(default)]
    target: Option<String>,
    query: BlocksQuery,
    #[serde(default)]
    dimension: Option<String>,
    #[serde(default)]
    pos: Option<BlockPos>,
    #[serde(default)]
    from: Option<Corner>,
    #[serde(default)]
    to: Option<Corner>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    center: Option<BlockPos>,
    #[serde(default)]
    radius: Option<i32>,
    #[serde(default)]
    max: Option<usize>,
    #[serde(default)]
    x: Option<i32>,
    #[serde(default)]
    z: Option<i32>,
    #[serde(default)]
    ground: bool,
}

fn default_tp_wait() -> u64 {
    2000
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TeleportArgs {
    #[serde(default)]
    target: Option<String>,
    x: f64,
    y: f64,
    z: f64,
    #[serde(default)]
    yaw: Option<f32>,
    #[serde(default)]
    pitch: Option<f32>,
    #[serde(default = "default_tp_wait")]
    wait_ms: u64,
}

fn default_entity_radius() -> f64 {
    64.0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntitiesArgs {
    #[serde(default)]
    target: Option<String>,
    #[serde(default = "default_entity_radius")]
    radius: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatArgs {
    #[serde(default)]
    target: Option<String>,
    message: String,
}

fn default_events_max() -> usize {
    100
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventsArgs {
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    after: u64,
    #[serde(default = "default_events_max")]
    max: usize,
    #[serde(default)]
    wait_ms: u64,
}

// ---- schemas ---------------------------------------------------------------------------------

fn pos_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "x": {"type": "integer"},
            "y": {"type": "integer"},
            "z": {"type": "integer"}
        },
        "required": ["x", "y", "z"]
    })
}

fn corner_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "x": {"type": "integer"},
            "y": {"type": "integer", "description": "Required for region."},
            "z": {"type": "integer"}
        },
        "required": ["x", "z"]
    })
}

fn target_schema() -> Value {
    json!({
        "type": "string",
        "description": "Proxy name from the config. Omit when only one proxy runs, or to use the single connected one."
    })
}

fn object(mut properties: Map<String, Value>, required: &[&str]) -> Value {
    properties.insert("target".into(), target_schema());
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn props(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

const BLOCK_DESC: &str = "Block state, e.g. \"stone\", \"minecraft:oak_planks\" or \"oak_stairs[facing=north,half=top]\". Use the state property names of the target edition; the tool renders the syntax.";

fn shape_schema() -> Value {
    json!({
        "type": "object",
        "description": "One shape. `shape` selects the kind and which other fields apply. Coordinates are absolute block positions; later shapes overwrite earlier ones.",
        "properties": {
            "shape": {
                "type": "string",
                "enum": ["box", "hollow_box", "sphere", "cylinder", "line", "blocks"],
                "description": "box: solid box (from, to, block). hollow_box: walls/floor/ceiling of block, interior untouched unless inner is given (from, to, block, inner?). sphere: (center, radius, block, hollow?). cylinder: vertical, from base.y up height blocks (base, radius, height, block, hollow? = open tube). line: (from, to, block). blocks: explicit list (blocks)."
            },
            "from": pos_schema("First corner (box, hollow_box) or start (line), inclusive."),
            "to": pos_schema("Opposite corner (box, hollow_box) or end (line), inclusive."),
            "center": pos_schema("Sphere center."),
            "base": pos_schema("Cylinder bottom center."),
            "radius": {"type": "integer", "minimum": 0, "description": "Sphere or cylinder radius in blocks."},
            "height": {"type": "integer", "minimum": 1, "description": "Cylinder height in blocks."},
            "block": {"type": "string", "description": BLOCK_DESC},
            "inner": {"type": "string", "description": "hollow_box only: block for the interior, e.g. \"air\" to clear it. Omit to leave the interior as it is."},
            "hollow": {"type": "boolean", "description": "sphere: one-block shell. cylinder: tube without caps. Interior untouched. Default false."},
            "blocks": {
                "type": "array",
                "description": "blocks only: explicit placements, merged into as few fills as possible.",
                "items": {
                    "type": "object",
                    "properties": {
                        "pos": pos_schema("Block position."),
                        "block": {"type": "string", "description": BLOCK_DESC}
                    },
                    "required": ["pos", "block"]
                }
            }
        },
        "required": ["shape"]
    })
}

fn specs() -> Vec<ToolSpec> {
    let spec = |name: &str, description: &str, input_schema: Value| ToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema,
    };
    vec![
        spec(
            "status",
            "Connection state of every proxy (or just `target`): status (waiting_for_client, connecting, connected, disconnected), player name and id, position, rotation, dimension, health, game mode, world time, server, players, entity_count (the `entities` tool lists them), inventory, plus notes such as auth_required, and unsupported_version when the game client is newer than the proxy's data (playing works, tools are off).",
            object(Map::new(), &[]),
        ),
        spec(
            "run_commands",
            "Run commands as the player, in order, one at a time. Returns each command's success (null when the edition cannot tell), output lines and timing, and a summary. A leading slash is optional.",
            object(
                props(json!({
                    "commands": {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": "Commands such as \"time set day\" or \"/give @s diamond 3\"."},
                    "stop_on_error": {"type": "boolean", "description": "Stop at the first failed command. Default true."},
                    "delay_ms": {"type": "integer", "minimum": 0, "description": "Pause between commands. Default 0."},
                    "timeout_ms": {"type": "integer", "minimum": 1, "description": "How long to collect each command's output. Default 3000."},
                    "quiet": {"type": "boolean", "description": "Withhold the commands' feedback from the player's chat (Java; the output is still returned). Default false."}
                })),
                &["commands"],
            ),
        ),
        spec(
            "build",
            "Build shapes with the fewest /fill and /setblock commands (split at the 32768-block fill limit) and run them as the player. Requires permission to run /fill. Use dry_run to see the commands first, verify to check the result against the observed world.",
            object(
                props(json!({
                    "shapes": {"type": "array", "items": shape_schema(), "minItems": 1, "description": "Shapes, built in order."},
                    "dry_run": {"type": "boolean", "description": "Only compile; return the commands without running them. Default false."},
                    "verify": {"type": "boolean", "description": "After building, compare up to 200 sampled positions with the world model and report mismatches and unloaded positions. Default false."},
                    "delay_ms": {"type": "integer", "minimum": 0, "description": "Pause between commands (rate limit). Default 0."},
                    "timeout_ms": {"type": "integer", "minimum": 1, "description": "Per-command output timeout. Default 3000."},
                    "stop_on_error": {"type": "boolean", "description": "Stop at the first failed command. Default false."},
                    "edition": {"type": "string", "enum": ["bedrock", "java"], "description": "Command syntax to compile for. Defaults to the target proxy's edition; needed only for a dry run without a proxy."},
                    "quiet": {"type": "boolean", "description": "Keep the \"Successfully filled\" feedback out of the player's chat (Java; it is still collected). Default true."}
                })),
                &["shapes"],
            ),
        ),
        spec(
            "structure_save",
            "Save the blocks between two corners (inclusive) of the observed world as a structure file (Sponge .schem v3, readable by WorldEdit and other tools) under a name. Every block must be in a loaded chunk; at most 1048576 blocks. Block entity data (chest contents, sign text) and entities are not saved. Java only. Returns the size, non-air block count, palette size and file path. Save a site before building on it to be able to undo with structure_paste (skip_air false).",
            object(
                props(json!({
                    "name": {"type": "string", "minLength": 1, "description": "Structure name: the file name without .schem. No slashes, not starting with a dot."},
                    "from": pos_schema("First corner, inclusive."),
                    "to": pos_schema("Opposite corner, inclusive."),
                    "dimension": {"type": "string", "description": "overworld, nether, end or a custom id. Defaults to the player's current dimension."},
                    "overwrite": {"type": "boolean", "description": "Replace an existing structure of that name. Default false."}
                })),
                &["name", "from", "to"],
            ),
        ),
        spec(
            "structure_list",
            "Structures in the structures directory (saved ones and .schem files put there by hand, e.g. downloaded): name, size [x, y, z], non-air blocks, palette size, data version, and counts of block entities and entities the file carries (not pasted). Unreadable files are listed with an error.",
            object(Map::new(), &[]),
        ),
        spec(
            "structure_paste",
            "Paste a structure with the fewest /fill and /setblock commands, optionally rotated and mirrored (block states such as facing, axis, sign rotation, fence connections, stair shapes, door hinges and rail shapes follow). `position` is where the minimum corner (lowest x, y and z) of the structure lands after rotating and mirroring: the paste fills position to position + size - 1, with x and z of the size swapped for 90 and 270. Blocks are placed in an order that gives torches, doors, carpets, sand and water their support first. Block entity data and entities in the file are not placed (counted in the result). Java only. Use dry_run to see the commands and the occupied box first.",
            object(
                props(json!({
                    "name": {"type": "string", "minLength": 1, "description": "Structure name, as structure_list shows it."},
                    "position": pos_schema("Minimum corner of the pasted box (after the transform)."),
                    "rotate": {"type": "integer", "enum": [0, 90, 180, 270], "description": "Clockwise rotation seen from above, in degrees. Default 0."},
                    "mirror": {"type": "string", "enum": ["none", "x", "z"], "description": "Mirror before rotating: x flips east and west, z flips north and south. Default none."},
                    "skip_air": {"type": "boolean", "description": "Leave the world as it is where the structure has air. false clears those blocks too (use it to restore a saved site). Default true."},
                    "dry_run": {"type": "boolean", "description": "Only compile; return the commands without running them. Default false."},
                    "verify": {"type": "boolean", "description": "After pasting, compare up to 200 sampled positions with the world model. Default false."},
                    "delay_ms": {"type": "integer", "minimum": 0, "description": "Pause between commands. Default 0."},
                    "timeout_ms": {"type": "integer", "minimum": 1, "description": "Per-command output timeout. Default 3000."},
                    "stop_on_error": {"type": "boolean", "description": "Stop at the first failed command. Default false."},
                    "quiet": {"type": "boolean", "description": "Keep the commands' feedback out of the player's chat (Java; it is still collected). Default true."}
                })),
                &["name", "position"],
            ),
        ),
        spec(
            "place_blocks",
            "Place blocks one by one with the real client's placement packets (Bedrock), for detail work where commands are not allowed. The player must hold the block and be within reach of an adjacent block. Stops at the first failure and reports its index.",
            object(
                props(json!({
                    "blocks": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "pos": pos_schema("Where to place the block."),
                                "block": {"type": "string", "description": BLOCK_DESC}
                            },
                            "required": ["pos", "block"]
                        }
                    },
                    "delay_ms": {"type": "integer", "minimum": 0, "description": "Pause between placements. Default 50."}
                })),
                &["blocks"],
            ),
        ),
        spec(
            "blocks",
            "Query the world model built from chunks the client has loaded. query=at: block at pos. region: run-length encoded blocks between from and to (at most 65536 blocks; runs go along x, then z, then y; unloaded blocks show as minecraft:unknown). find: blocks whose name contains `name` within `radius` (cube, max 64, default 16) of center (default: the player), nearest first, up to `max` (default 50). surface: highest non-air block at x, z. heightmap: the height of every column in the rectangle from-to (x and z, at most 128 by 128) as one row of numbers per z, with min and max; ground=true skips leaves, logs, plants and other non-ground blocks so the numbers are the terrain. Dimension defaults to the player's.",
            object(
                props(json!({
                    "query": {"type": "string", "enum": ["at", "region", "find", "surface", "heightmap"], "description": "Which query to run."},
                    "pos": pos_schema("at: block position."),
                    "from": corner_schema("region: first corner. heightmap: first corner (y ignored)."),
                    "to": corner_schema("region: opposite corner. heightmap: opposite corner (y ignored)."),
                    "name": {"type": "string", "description": "find: substring of the block name, e.g. \"diamond_ore\" or \"log\"."},
                    "center": pos_schema("find: search center; defaults to the player's position."),
                    "radius": {"type": "integer", "minimum": 0, "maximum": MAX_FIND_RADIUS, "description": "find: search radius (cube). Default 16."},
                    "max": {"type": "integer", "minimum": 1, "description": "find: maximum results. Default 50."},
                    "x": {"type": "integer", "description": "surface: column x."},
                    "z": {"type": "integer", "description": "surface: column z."},
                    "ground": {"type": "boolean", "description": "heightmap: skip leaves, logs, plants, vines, snow layers and other blocks that are not ground. Default false."},
                    "dimension": {"type": "string", "description": "overworld, nether, end or a custom id. Defaults to the player's current dimension."}
                })),
                &["query"],
            ),
        ),
        spec(
            "teleport",
            "Teleport the player with /tp and wait until the stream confirms the move. Returns whether it was confirmed and the final position.",
            object(
                props(json!({
                    "x": {"type": "number"},
                    "y": {"type": "number"},
                    "z": {"type": "number"},
                    "yaw": {"type": "number", "description": "Horizontal rotation in degrees (optional)."},
                    "pitch": {"type": "number", "description": "Vertical rotation in degrees (optional)."},
                    "wait_ms": {"type": "integer", "minimum": 0, "description": "How long to wait for the position confirmation. Default 2000."}
                })),
                &["x", "y", "z"],
            ),
        ),
        spec(
            "players",
            "Players online on the server, with names and ids (XUID on Bedrock, UUID on Java).",
            object(Map::new(), &[]),
        ),
        spec(
            "entities",
            "Entities the client is tracking within `radius` blocks of the player (default 64), nearest first, with kind, name, position and distance.",
            object(
                props(json!({
                    "radius": {"type": "number", "minimum": 0, "description": "Distance from the player. Default 64."}
                })),
                &[],
            ),
        ),
        spec(
            "inventory",
            "The player's inventory (slot, item, count) and selected hotbar slot.",
            object(Map::new(), &[]),
        ),
        spec(
            "chat",
            "Send a chat message as the player (Java: shown with /tellraw).",
            object(
                props(json!({
                    "message": {"type": "string", "minLength": 1, "description": "Message text."}
                })),
                &["message"],
            ),
        ),
        spec(
            "events",
            "Read the event log (chat, command output, moves, dimension changes, players joining/leaving, block changes, chunks, entities, health, time, deaths, inventory, disconnects). Pass the returned `next` as `after` to continue. With wait_ms it long-polls until at least one event arrives.",
            object(
                props(json!({
                    "after": {"type": "integer", "minimum": 0, "description": "Return events with a larger sequence number. Default 0 (oldest buffered)."},
                    "max": {"type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum events. Default 100."},
                    "wait_ms": {"type": "integer", "minimum": 0, "maximum": 60000, "description": "Wait up to this long for an event when none is available. Default 0."}
                })),
                &[],
            ),
        ),
    ]
}

// ---- tools ------------------------------------------------------------------------------------

/// Blocks a `ground` heightmap looks through: trees, plants and things standing on the ground.
fn not_ground(b: &BlockState) -> bool {
    let n = b.name.strip_prefix("minecraft:").unwrap_or(&b.name);
    n.ends_with("_leaves")
        || n.ends_with("_log")
        || n.ends_with("_wood")
        || n.ends_with("_stem")
        || n.ends_with("_hyphae")
        || n.ends_with("mushroom_block")
        || matches!(n, "mangrove_roots" | "bamboo" | "bee_nest" | "cobweb")
        || matches!(
            structures::phase(b),
            structures::Phase::Attached | structures::Phase::Pair
        )
}

/// The `heightmap` query: one row of heights per z.
fn heightmap(
    world: &crate::World,
    dim: &Dimension,
    from: Corner,
    to: Corner,
    ground: bool,
) -> Result<Value, Error> {
    let (x0, x1) = (from.x.min(to.x), from.x.max(to.x));
    let (z0, z1) = (from.z.min(to.z), from.z.max(to.z));
    let (w, l) = (x1 as i64 - x0 as i64 + 1, z1 as i64 - z0 as i64 + 1);
    if w > MAX_HEIGHTMAP_SIDE || l > MAX_HEIGHTMAP_SIDE {
        return Err(Error::Invalid(format!(
            "heightmap is {w} by {l} columns; the limit is {MAX_HEIGHTMAP_SIDE} by {MAX_HEIGHTMAP_SIDE}"
        )));
    }
    let skip = |b: &BlockState| ground && not_ground(b);
    let (mut min, mut max): (Option<i32>, Option<i32>) = (None, None);
    let (mut unloaded, mut empty, mut water, mut lava) = (0usize, 0usize, 0usize, 0usize);
    let mut rows = Vec::with_capacity(l as usize);
    for z in z0..=z1 {
        let mut row: Vec<String> = Vec::with_capacity(w as usize);
        for x in x0..=x1 {
            row.push(match world.column_top(dim, x, z, skip) {
                None => {
                    unloaded += 1;
                    "-".into()
                }
                Some(None) => {
                    empty += 1;
                    "~".into()
                }
                Some(Some((y, b))) => {
                    min = Some(min.map_or(y, |m| m.min(y)));
                    max = Some(max.map_or(y, |m| m.max(y)));
                    let fluid = match b.name.as_str() {
                        "minecraft:water" | "minecraft:bubble_column" => {
                            water += 1;
                            "w"
                        }
                        "minecraft:lava" => {
                            lava += 1;
                            "l"
                        }
                        _ => "",
                    };
                    format!("{y}{fluid}")
                }
            });
        }
        rows.push(row.join(" "));
    }
    Ok(json!({
        "dimension": dim,
        "from": {"x": x0, "z": z0},
        "to": {"x": x1, "z": z1},
        "width": w,
        "length": l,
        "ground": ground,
        "legend": "rows[i] is z = from.z + i (north to south); its j-th value is x = from.x + j (west to east): the y of the highest block that is not air (with ground: nor leaves, logs, plants); w = the top block is water, l = lava, - = not loaded, ~ = loaded but empty",
        "rows": rows,
        "min": min,
        "max": max,
        "unloaded": unloaded,
        "empty": empty,
        "water": water,
        "lava": lava,
    }))
}

/// How to run a compiled command list.
struct Run {
    delay_ms: u64,
    timeout_ms: u64,
    stop_on_error: bool,
    quiet: bool,
}

/// Run commands in order and summarize: counts, the first failures, elapsed time and how many
/// feedback lines were kept out of the player's chat.
async fn execute(backend: &dyn Backend, commands: &[String], run: &Run) -> Map<String, Value> {
    let timeout = Duration::from_millis(run.timeout_ms.max(1));
    let started = Instant::now();
    let (mut ok, mut failed, mut unknown, mut ran, mut withheld) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut failures = Vec::new();
    for (i, cmd) in commands.iter().enumerate() {
        if i > 0 && run.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(run.delay_ms)).await;
        }
        ran += 1;
        let result = if run.quiet {
            backend.run_command_quiet(cmd, timeout).await
        } else {
            backend.run_command(cmd, timeout).await
        };
        let (failure, fatal) = match result {
            Ok(r) => {
                withheld += r.withheld;
                match r.success {
                    Some(true) => {
                        ok += 1;
                        (None, false)
                    }
                    None => {
                        unknown += 1;
                        (None, false)
                    }
                    Some(false) => (
                        Some(json!({"index": i, "command": cmd, "output": r.output})),
                        false,
                    ),
                }
            }
            Err(e) => (
                Some(json!({"index": i, "command": cmd, "error": e.to_string()})),
                e == Error::NotConnected,
            ),
        };
        if let Some(f) = failure {
            failed += 1;
            if failures.len() < MAX_LISTED {
                failures.push(f);
            }
            if run.stop_on_error || fatal {
                break;
            }
        }
    }
    let mut out = Map::new();
    out.insert("proxy".into(), json!(backend.name()));
    out.insert("command_count".into(), json!(commands.len()));
    out.insert("commands_run".into(), json!(ran));
    out.insert("succeeded".into(), json!(ok));
    out.insert("failed".into(), json!(failed));
    out.insert("unknown".into(), json!(unknown));
    out.insert("failures".into(), json!(failures));
    out.insert(
        "elapsed_ms".into(),
        json!(started.elapsed().as_millis() as u64),
    );
    if run.quiet && backend.quiet_supported() {
        out.insert("feedback_withheld".into(), json!(withheld));
    }
    out
}

impl Tools {
    pub fn new(backends: Vec<Arc<dyn Backend>>) -> Tools {
        Tools {
            backends,
            notes: Mutex::new(HashMap::new()),
            store: Store::new("structures"),
        }
    }

    /// Keep structure files in `dir` (created when the first one is saved).
    pub fn with_structures_dir(mut self, dir: impl Into<std::path::PathBuf>) -> Tools {
        self.store = Store::new(dir);
        self
    }

    pub fn structures(&self) -> &Store {
        &self.store
    }

    pub fn backends(&self) -> &[Arc<dyn Backend>] {
        &self.backends
    }

    /// Attach a note (e.g. `auth_required`) that `status` reports for a backend.
    pub fn set_note(&self, backend: &str, key: &str, value: Value) {
        self.notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(backend.to_string())
            .or_default()
            .insert(key.to_string(), value);
    }

    pub fn clear_note(&self, backend: &str, key: &str) {
        if let Some(m) = self
            .notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(backend)
        {
            m.remove(key);
        }
    }

    /// All tool descriptors.
    pub fn specs(&self) -> Vec<ToolSpec> {
        specs()
    }

    /// Execute a tool. Returns JSON to render as the tool result text.
    pub async fn call(&self, name: &str, args: Value) -> Result<Value, Error> {
        match name {
            "status" => self.status(parse(args)?),
            "run_commands" => self.run_commands(parse(args)?).await,
            "build" => self.build(parse(args)?).await,
            "structure_save" => self.structure_save(parse(args)?),
            "structure_list" => self.structure_list(parse(args)?),
            "structure_paste" => self.structure_paste(parse(args)?).await,
            "place_blocks" => self.place_blocks(parse(args)?).await,
            "blocks" => self.blocks(parse(args)?),
            "teleport" => self.teleport(parse(args)?).await,
            "players" => self.players(parse(args)?),
            "entities" => self.entities(parse(args)?),
            "inventory" => self.inventory(parse(args)?),
            "chat" => self.chat(parse(args)?).await,
            "events" => self.events(parse(args)?).await,
            other => Err(Error::Invalid(format!(
                "unknown tool {other:?}; available: {}",
                specs()
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// Pick the backend for a call: by name; else the only one; else the only connected one.
    pub fn resolve(&self, target: Option<&str>) -> Result<&Arc<dyn Backend>, Error> {
        let list = || {
            self.backends
                .iter()
                .map(|b| format!("{} ({})", b.name(), status_name(b.snapshot().status)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if let Some(t) = target {
            return self.backends.iter().find(|b| b.name() == t).ok_or_else(|| {
                Error::Invalid(format!("unknown target {t:?}; proxies: {}", list()))
            });
        }
        match self.backends.len() {
            0 => Err(Error::Invalid("no proxies are configured".into())),
            1 => Ok(&self.backends[0]),
            _ => {
                let connected: Vec<_> = self
                    .backends
                    .iter()
                    .filter(|b| b.snapshot().status == Status::Connected)
                    .collect();
                match connected.as_slice() {
                    [one] => Ok(one),
                    _ => Err(Error::Invalid(format!(
                        "several proxies and {} connected; pass target, one of: {}",
                        if connected.is_empty() {
                            "none"
                        } else {
                            "more than one"
                        },
                        list()
                    ))),
                }
            }
        }
    }

    fn status(&self, a: TargetArgs) -> Result<Value, Error> {
        let selected: Vec<&Arc<dyn Backend>> = match &a.target {
            Some(_) => vec![self.resolve(a.target.as_deref())?],
            None => self.backends.iter().collect(),
        };
        let notes = self.notes.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let out: Vec<Value> = selected
            .into_iter()
            .map(|b| {
                let mut m = Map::new();
                m.insert("name".into(), json!(b.name()));
                if let Value::Object(mut snap) = to_value(&b.snapshot()) {
                    // A busy world tracks hundreds of entities; `entities` lists them.
                    if let Some(Value::Array(list)) = snap.remove("entities") {
                        snap.insert("entity_count".into(), json!(list.len()));
                    }
                    m.extend(snap);
                }
                if let Some(n) = notes.get(b.name()) {
                    m.extend(n.clone());
                }
                Value::Object(m)
            })
            .collect();
        Ok(Value::Array(out))
    }

    async fn run_commands(&self, a: RunCommandsArgs) -> Result<Value, Error> {
        if a.commands.is_empty() {
            return Err(Error::Invalid("commands must not be empty".into()));
        }
        let backend = self.resolve(a.target.as_deref())?;
        let timeout = Duration::from_millis(a.timeout_ms.max(1));
        let (mut ok, mut failed, mut unknown) = (0usize, 0usize, 0usize);
        let mut results = Vec::new();
        let mut stopped = false;
        for (i, raw) in a.commands.iter().enumerate() {
            if i > 0 && a.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(a.delay_ms)).await;
            }
            let cmd = raw.trim();
            let cmd = cmd.strip_prefix('/').unwrap_or(cmd);
            let started = Instant::now();
            let (failure, fatal) = if cmd.is_empty() {
                results.push(json!({"command": raw, "success": false, "error": "empty command"}));
                (true, false)
            } else {
                let run = if a.quiet {
                    backend.run_command_quiet(cmd, timeout).await
                } else {
                    backend.run_command(cmd, timeout).await
                };
                match run {
                    Ok(r) => {
                        let f = r.success == Some(false);
                        match r.success {
                            Some(true) => ok += 1,
                            None => unknown += 1,
                            Some(false) => {}
                        }
                        results.push(to_value(&r));
                        (f, false)
                    }
                    Err(e) => {
                        results.push(json!({
                            "command": cmd,
                            "success": false,
                            "error": e.to_string(),
                            "elapsed_ms": started.elapsed().as_millis() as u64,
                        }));
                        (true, e == Error::NotConnected)
                    }
                }
            };
            if failure {
                failed += 1;
                if a.stop_on_error || fatal {
                    stopped = i + 1 < a.commands.len();
                    break;
                }
            }
        }
        Ok(json!({
            "proxy": backend.name(),
            "quiet": a.quiet && backend.quiet_supported(),
            "results": results,
            "summary": {
                "total": a.commands.len(),
                "run": results.len(),
                "succeeded": ok,
                "failed": failed,
                "unknown": unknown,
                "stopped_early": stopped,
            }
        }))
    }

    async fn build(&self, a: BuildArgs) -> Result<Value, Error> {
        if a.shapes.is_empty() {
            return Err(Error::Invalid("shapes must not be empty".into()));
        }
        let backend = match (self.resolve(a.target.as_deref()), a.dry_run, a.edition) {
            (Ok(b), _, _) => Some(b),
            (Err(_), true, Some(_)) => None,
            (Err(e), _, _) => return Err(e),
        };
        let edition = a
            .edition
            .or(backend.map(|b| b.edition()))
            .unwrap_or(Edition::Java);
        let plan = build::compile(edition, &a.shapes)?;
        if a.dry_run {
            return Ok(json!({
                "edition": edition,
                "command_count": plan.commands.len(),
                "blocks": plan.blocks,
                "commands": plan.commands,
            }));
        }
        let Some(backend) = backend else {
            return Err(Error::Invalid("no proxy to build with".into()));
        };
        let run = Run {
            delay_ms: a.delay_ms,
            timeout_ms: a.timeout_ms,
            stop_on_error: a.stop_on_error,
            quiet: a.quiet,
        };
        let mut out = execute(backend.as_ref(), &plan.commands, &run).await;
        out.insert("edition".into(), json!(edition));
        out.insert("blocks".into(), json!(plan.blocks));
        if a.verify {
            tokio::time::sleep(VERIFY_SETTLE).await;
            out.insert("verify".into(), self.verify(backend.as_ref(), &a.shapes)?);
        }
        Ok(Value::Object(out))
    }

    fn java_only(backend: &dyn Backend, tool: &str) -> Result<(), Error> {
        if backend.edition() == Edition::Bedrock {
            return Err(Error::Unsupported(format!(
                "{tool} is not supported on Bedrock yet: structure files use Java block names \
                 and states, which differ from Bedrock's"
            )));
        }
        Ok(())
    }

    fn structure_save(&self, a: StructureSaveArgs) -> Result<Value, Error> {
        let name = structures::sanitize(&a.name)?;
        let backend = self.resolve(a.target.as_deref())?;
        Tools::java_only(backend.as_ref(), "structure_save")?;
        let dim = a
            .dimension
            .as_deref()
            .map(parse_dimension)
            .unwrap_or(backend.snapshot().dimension);
        let mut s = structures::capture(&backend.world(), &dim, a.from, a.to)?;
        s.data_version = backend.data_version().unwrap_or(0);
        s.name = Some(name.clone());
        s.author = backend.snapshot().player_name;
        s.date = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_millis() as i64);
        let path = self.store.save(&name, &s, a.overwrite)?;
        let min = BlockPos::new(
            a.from.x.min(a.to.x),
            a.from.y.min(a.to.y),
            a.from.z.min(a.to.z),
        );
        let max = BlockPos::new(
            a.from.x.max(a.to.x),
            a.from.y.max(a.to.y),
            a.from.z.max(a.to.z),
        );
        Ok(json!({
            "proxy": backend.name(),
            "name": name,
            "path": path.display().to_string(),
            "dimension": dim,
            "from": min,
            "to": max,
            "size": s.size,
            "volume": s.volume(),
            "blocks": s.solid_count(),
            "palette": s.palette.len(),
            "data_version": s.data_version,
        }))
    }

    fn structure_list(&self, _a: TargetArgs) -> Result<Value, Error> {
        let list = self.store.list();
        Ok(json!({
            "dir": self.store.dir().display().to_string(),
            "count": list.len(),
            "structures": list,
        }))
    }

    async fn structure_paste(&self, a: StructurePasteArgs) -> Result<Value, Error> {
        let backend = match (self.resolve(a.target.as_deref()), a.dry_run) {
            (Ok(b), _) => Some(b),
            (Err(_), true) => None,
            (Err(e), false) => return Err(e),
        };
        if let Some(b) = backend {
            Tools::java_only(b.as_ref(), "structure_paste")?;
        }
        let transform = Transform::new(a.rotate, a.mirror).map_err(Error::Invalid)?;
        let s = self.store.load(&a.name)?;
        let plan = structures::plan(&s, transform, a.position, a.skip_air)?;
        let compiled = build::compile(Edition::Java, &plan.shapes)?;
        let mut out = Map::new();
        out.insert("structure".into(), json!(structures::sanitize(&a.name)?));
        out.insert("size".into(), json!(transform.size(s.size)));
        out.insert("from".into(), json!(plan.min));
        out.insert("to".into(), json!(plan.max));
        out.insert("placed".into(), json!(plan.placed));
        out.insert("skipped_air".into(), json!(plan.skipped_air));
        out.insert("phases".into(), json!(plan.phases));
        out.insert("skipped_block_entities".into(), json!(s.block_entities));
        out.insert("skipped_entities".into(), json!(s.entities));
        let server = backend.and_then(|b| b.data_version());
        if let Some(server) = server
            && s.data_version != 0
            && s.data_version != server
        {
            let note = if s.data_version > server {
                format!(
                    "saved by a newer game version (data version {} > {server}): blocks the \
                     server does not know fail",
                    s.data_version
                )
            } else {
                format!(
                    "saved by an older game version (data version {} < {server}): block names \
                     are not upgraded, renamed ones fail",
                    s.data_version
                )
            };
            out.insert("note".into(), json!(note));
        }
        if a.dry_run {
            out.insert("command_count".into(), json!(compiled.commands.len()));
            out.insert("commands".into(), json!(compiled.commands));
            return Ok(Value::Object(out));
        }
        let Some(backend) = backend else {
            return Err(Error::Invalid("no proxy to paste with".into()));
        };
        let run = Run {
            delay_ms: a.delay_ms,
            timeout_ms: a.timeout_ms,
            stop_on_error: a.stop_on_error,
            quiet: a.quiet,
        };
        out.extend(execute(backend.as_ref(), &compiled.commands, &run).await);
        if a.verify {
            tokio::time::sleep(VERIFY_SETTLE).await;
            out.insert(
                "verify".into(),
                self.verify(backend.as_ref(), &plan.shapes)?,
            );
        }
        Ok(Value::Object(out))
    }

    fn verify(&self, backend: &dyn Backend, shapes: &[Shape]) -> Result<Value, Error> {
        let samples = build::samples(shapes, VERIFY_SAMPLES)?;
        let world = backend.world();
        let dim = backend.snapshot().dimension;
        let (mut matched, mut unknown) = (0usize, 0usize);
        let mut mismatches = Vec::new();
        let mut mismatched = 0usize;
        for (pos, expected) in &samples {
            match world.block_at(&dim, *pos) {
                None => unknown += 1,
                Some(actual) if block_matches(expected, &actual) => matched += 1,
                Some(actual) => {
                    mismatched += 1;
                    if mismatches.len() < MAX_LISTED {
                        mismatches.push(json!({
                            "pos": pos,
                            "expected": expected.to_string(),
                            "actual": actual.to_string(),
                        }));
                    }
                }
            }
        }
        Ok(json!({
            "sampled": samples.len(),
            "matched": matched,
            "mismatched": mismatched,
            "unknown": unknown,
            "mismatches": mismatches,
        }))
    }

    async fn place_blocks(&self, a: PlaceBlocksArgs) -> Result<Value, Error> {
        if a.blocks.is_empty() {
            return Err(Error::Invalid("blocks must not be empty".into()));
        }
        let backend = self.resolve(a.target.as_deref())?;
        let parsed: Vec<(BlockPos, BlockState)> = a
            .blocks
            .iter()
            .enumerate()
            .map(|(i, b)| {
                BlockState::parse(&b.block)
                    .map(|s| (b.pos, s))
                    .ok_or_else(|| {
                        Error::Invalid(format!("blocks[{i}]: invalid block {:?}", b.block))
                    })
            })
            .collect::<Result<_, _>>()?;
        for (i, (pos, block)) in parsed.iter().enumerate() {
            if i > 0 && a.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(a.delay_ms)).await;
            }
            if let Err(e) = backend.place_block(*pos, block).await {
                return Ok(json!({
                    "proxy": backend.name(),
                    "ok": false,
                    "placed": i,
                    "total": parsed.len(),
                    "error": {"index": i, "pos": pos, "block": block.to_string(), "message": e.to_string()},
                }));
            }
        }
        Ok(
            json!({"proxy": backend.name(), "ok": true, "placed": parsed.len(), "total": parsed.len()}),
        )
    }

    fn blocks(&self, a: BlocksArgs) -> Result<Value, Error> {
        let backend = self.resolve(a.target.as_deref())?;
        let snap = backend.snapshot();
        let dim = a
            .dimension
            .as_deref()
            .map(parse_dimension)
            .unwrap_or(snap.dimension.clone());
        let world = backend.world();
        let need = |v: Option<BlockPos>, field: &str| {
            v.ok_or_else(|| Error::Invalid(format!("query {:?} needs `{field}`", a.query)))
        };
        match a.query {
            BlocksQuery::At => {
                let pos = need(a.pos, "pos")?;
                let b = world.block_at(&dim, pos);
                Ok(
                    json!({"dimension": dim, "pos": pos, "loaded": b.is_some(), "block": block_value(&b)}),
                )
            }
            BlocksQuery::Region => {
                let corner = |c: Option<Corner>, field: &str| -> Result<BlockPos, Error> {
                    let c = c.ok_or_else(|| {
                        Error::Invalid(format!("query \"region\" needs `{field}`"))
                    })?;
                    let y = c.y.ok_or_else(|| {
                        Error::Invalid(format!("query \"region\" needs `{field}.y`"))
                    })?;
                    Ok(BlockPos::new(c.x, y, c.z))
                };
                let from = corner(a.from, "from")?;
                let to = corner(a.to, "to")?;
                let vol = ((from.x as i64 - to.x as i64).abs() + 1)
                    * ((from.y as i64 - to.y as i64).abs() + 1)
                    * ((from.z as i64 - to.z as i64).abs() + 1);
                if vol > MAX_REGION_VOLUME {
                    return Err(Error::Invalid(format!(
                        "region is {vol} blocks; the limit is {MAX_REGION_VOLUME}"
                    )));
                }
                let runs: Vec<Value> = world
                    .region(&dim, from, to)
                    .into_iter()
                    .map(|r| {
                        json!({"x": r.start.x, "y": r.start.y, "z": r.start.z, "len": r.len, "block": r.block.to_string()})
                    })
                    .collect();
                Ok(
                    json!({"dimension": dim, "from": from, "to": to, "volume": vol, "run_count": runs.len(), "runs": runs}),
                )
            }
            BlocksQuery::Find => {
                let name = a
                    .name
                    .as_deref()
                    .filter(|n| !n.is_empty())
                    .ok_or_else(|| Error::Invalid("query \"find\" needs `name`".into()))?;
                let radius = a.radius.unwrap_or(16);
                if !(0..=MAX_FIND_RADIUS).contains(&radius) {
                    return Err(Error::Invalid(format!(
                        "radius must be between 0 and {MAX_FIND_RADIUS}"
                    )));
                }
                let center = match a.center {
                    Some(c) => c,
                    None => snap.position.map(|p| p.block_pos()).ok_or_else(|| {
                        Error::Invalid("player position unknown; pass center".into())
                    })?,
                };
                let max = a.max.unwrap_or(50).max(1);
                let found: Vec<Value> = world
                    .find(&dim, name, center, radius, max)
                    .into_iter()
                    .map(|(p, b)| {
                        let d = (p.x - center.x)
                            .abs()
                            .max((p.y - center.y).abs())
                            .max((p.z - center.z).abs());
                        json!({"x": p.x, "y": p.y, "z": p.z, "block": b.to_string(), "distance": d})
                    })
                    .collect();
                Ok(
                    json!({"dimension": dim, "center": center, "radius": radius, "count": found.len(), "found": found}),
                )
            }
            BlocksQuery::Surface => {
                let (Some(x), Some(z)) = (a.x, a.z) else {
                    return Err(Error::Invalid("query \"surface\" needs `x` and `z`".into()));
                };
                Ok(match world.surface(&dim, x, z) {
                    Some((pos, b)) => json!({"dimension": dim, "pos": pos, "block": b.to_string()}),
                    None => {
                        json!({"dimension": dim, "pos": null, "block": null, "note": "column not loaded"})
                    }
                })
            }
            BlocksQuery::Heightmap => {
                let (Some(from), Some(to)) = (a.from, a.to) else {
                    return Err(Error::Invalid(
                        "query \"heightmap\" needs `from` and `to` (x and z)".into(),
                    ));
                };
                Ok(heightmap(&world, &dim, from, to, a.ground)?)
            }
        }
    }

    async fn teleport(&self, a: TeleportArgs) -> Result<Value, Error> {
        let backend = self.resolve(a.target.as_deref())?;
        let snap = backend.snapshot();
        let mut cmd = format!("tp @s {} {} {}", num(a.x), num(a.y), num(a.z));
        // Java: `tp @s x y z yaw pitch`; Bedrock: `tp @s x y z yRot xRot`. Same positions.
        if a.yaw.is_some() || a.pitch.is_some() {
            let yaw = a.yaw.unwrap_or(snap.yaw);
            let pitch = a.pitch.unwrap_or(snap.pitch);
            cmd.push_str(&format!(" {} {}", num(yaw as f64), num(pitch as f64)));
        }
        let events = backend.events();
        let after = events.next_seq().saturating_sub(1);
        let result = backend
            .run_command(&cmd, Duration::from_millis(3000))
            .await?;
        let target = Vec3::new(a.x, a.y, a.z);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(a.wait_ms.min(30_000));
        let mut cursor = after;
        let mut confirmed: Option<Vec3> = None;
        'wait: loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let got = events.wait_since(cursor, 500, left).await;
            for s in &got {
                cursor = s.seq;
                if let Event::Moved { position, .. } = &s.event
                    && position.distance(&target) <= 2.0
                {
                    confirmed = Some(*position);
                    break 'wait;
                }
            }
            if got.is_empty() || tokio::time::Instant::now() >= deadline {
                break;
            }
        }
        let position = confirmed.or(backend.snapshot().position);
        Ok(json!({
            "proxy": backend.name(),
            "command": cmd,
            "result": result,
            "confirmed": confirmed.is_some(),
            "position": position,
            "distance": position.map(|p| p.distance(&target)),
        }))
    }

    fn players(&self, a: TargetArgs) -> Result<Value, Error> {
        let backend = self.resolve(a.target.as_deref())?;
        let players = backend.snapshot().players;
        Ok(json!({"proxy": backend.name(), "count": players.len(), "players": players}))
    }

    fn entities(&self, a: EntitiesArgs) -> Result<Value, Error> {
        let backend = self.resolve(a.target.as_deref())?;
        let snap = backend.snapshot();
        let mut list: Vec<(Option<f64>, &crate::Entity)> = snap
            .entities
            .iter()
            .map(|e| (snap.position.map(|p| p.distance(&e.position)), e))
            .filter(|(d, _)| d.is_none_or(|d| d <= a.radius))
            .collect();
        list.sort_by(|a, b| a.0.unwrap_or(0.0).total_cmp(&b.0.unwrap_or(0.0)));
        let entities: Vec<Value> = list
            .into_iter()
            .map(|(d, e)| {
                json!({
                    "id": e.id,
                    "kind": e.kind,
                    "name": e.name,
                    "position": e.position,
                    "distance": d.map(|d| (d * 10.0).round() / 10.0),
                })
            })
            .collect();
        Ok(json!({
            "proxy": backend.name(),
            "player_position": snap.position,
            "radius": a.radius,
            "count": entities.len(),
            "entities": entities,
        }))
    }

    fn inventory(&self, a: TargetArgs) -> Result<Value, Error> {
        let backend = self.resolve(a.target.as_deref())?;
        let snap = backend.snapshot();
        Ok(json!({"proxy": backend.name(), "held_slot": snap.held_slot, "items": snap.inventory}))
    }

    async fn chat(&self, a: ChatArgs) -> Result<Value, Error> {
        if a.message.trim().is_empty() {
            return Err(Error::Invalid("message must not be empty".into()));
        }
        let backend = self.resolve(a.target.as_deref())?;
        backend.send_chat(&a.message).await?;
        Ok(json!({"proxy": backend.name(), "sent": true}))
    }

    async fn events(&self, a: EventsArgs) -> Result<Value, Error> {
        let backend = self.resolve(a.target.as_deref())?;
        let log = backend.events();
        let max = a.max.clamp(1, 500);
        let wait = Duration::from_millis(a.wait_ms.min(60_000));
        let events = if wait.is_zero() {
            log.since(a.after, max)
        } else {
            log.wait_since(a.after, max, wait).await
        };
        let next = events
            .last()
            .map(|s| s.seq)
            .unwrap_or_else(|| log.next_seq().saturating_sub(1));
        // Events between `after` and the first returned one were dropped from the ring buffer.
        let gap = events.first().is_some_and(|s| s.seq > a.after + 1);
        Ok(json!({
            "proxy": backend.name(),
            "count": events.len(),
            "next": next,
            "gap": gap,
            "events": events,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Call, MockBackend};
    use crate::{CommandResult, Entity, PlayerInfo};

    fn tools(backends: Vec<Arc<MockBackend>>) -> Tools {
        Tools::new(
            backends
                .into_iter()
                .map(|b| b as Arc<dyn Backend>)
                .collect(),
        )
    }

    fn one(edition: Edition) -> (Arc<MockBackend>, Tools) {
        let b = Arc::new(MockBackend::new("main", edition).with_status(Status::Connected));
        let t = tools(vec![b.clone()]);
        (b, t)
    }

    fn fail(cmd: &str) -> Result<CommandResult, Error> {
        Ok(CommandResult {
            command: cmd.into(),
            success: Some(false),
            output: vec!["Unknown command".into()],
            elapsed_ms: 2,
            withheld: 0,
        })
    }

    #[test]
    fn schemas_are_valid() {
        let (_, t) = one(Edition::Java);
        let specs = t.specs();
        assert_eq!(specs.len(), 14);
        let mut names: Vec<_> = specs.iter().map(|s| s.name.clone()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 14);
        for s in specs {
            assert!(!s.description.is_empty());
            let schema: Value =
                serde_json::from_str(&serde_json::to_string(&s.input_schema).unwrap()).unwrap();
            assert_eq!(schema["type"], "object", "{}", s.name);
            let props = schema["properties"].as_object().unwrap();
            assert!(props.contains_key("target"), "{}", s.name);
            for r in schema["required"].as_array().unwrap() {
                assert!(
                    props.contains_key(r.as_str().unwrap()),
                    "{} requires {r}",
                    s.name
                );
            }
            for (k, v) in props {
                assert!(v.get("type").is_some(), "{}.{k} has no type", s.name);
            }
        }
    }

    #[tokio::test]
    async fn unknown_tool_and_bad_args() {
        let (_, t) = one(Edition::Java);
        assert!(matches!(
            t.call("nope", json!({})).await,
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            t.call("run_commands", json!({"commands": ["x"], "bogus": 1}))
                .await,
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            t.call("chat", json!({})).await,
            Err(Error::Invalid(_))
        ));
        // Null arguments are treated as {}.
        assert!(t.call("players", Value::Null).await.is_ok());
    }

    #[tokio::test]
    async fn target_resolution() {
        let a =
            Arc::new(MockBackend::new("a", Edition::Bedrock).with_status(Status::WaitingForClient));
        let b = Arc::new(MockBackend::new("b", Edition::Java).with_status(Status::Connected));
        let t = tools(vec![a.clone(), b.clone()]);
        // Prefers the single connected one.
        assert_eq!(t.resolve(None).unwrap().name(), "b");
        assert_eq!(t.resolve(Some("a")).unwrap().name(), "a");
        let e = t.resolve(Some("c")).err().unwrap();
        assert!(e.to_string().contains("a (waiting_for_client)"), "{e}");
        // Two connected: ambiguous.
        a.update_snapshot(|s| s.status = Status::Connected);
        let e = t.resolve(None).err().unwrap();
        assert!(e.to_string().contains("pass target"), "{e}");
        // None connected: ambiguous.
        a.update_snapshot(|s| s.status = Status::Disconnected);
        b.update_snapshot(|s| s.status = Status::Disconnected);
        assert!(t.resolve(None).is_err());
        // Single backend is used regardless of status.
        let single = tools(vec![a.clone()]);
        assert_eq!(single.resolve(None).unwrap().name(), "a");
        assert!(tools(vec![]).resolve(None).is_err());

        t.call("chat", json!({"message": "hi", "target": "a"}))
            .await
            .unwrap();
        assert_eq!(a.calls(), vec![Call::Chat("hi".into())]);
        assert!(b.calls().is_empty());
    }

    #[tokio::test]
    async fn status_lists_all_with_notes() {
        let a = Arc::new(MockBackend::new("a", Edition::Bedrock));
        let b = Arc::new(MockBackend::new("b", Edition::Java).with_status(Status::Connected));
        b.update_snapshot(|s| {
            s.player_name = Some("Steve".into());
            s.entities = vec![crate::Entity {
                id: 7,
                kind: "minecraft:zombie".into(),
                name: None,
                position: Vec3::new(0.0, 0.0, 0.0),
            }];
        });
        let t = tools(vec![a, b]);
        t.set_note("a", "auth_required", json!(true));
        let v = t.call("status", json!({})).await.unwrap();
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[1]["entity_count"], 1);
        assert!(arr[1].get("entities").is_none());
        assert_eq!(arr[0]["name"], "a");
        assert_eq!(arr[0]["auth_required"], true);
        assert_eq!(arr[0]["status"], "waiting_for_client");
        assert_eq!(arr[1]["player_name"], "Steve");
        assert_eq!(arr[1]["edition"], "java");
        let v = t.call("status", json!({"target": "b"})).await.unwrap();
        assert_eq!(v.as_array().unwrap().len(), 1);
        t.clear_note("a", "auth_required");
        let v = t.call("status", json!({"target": "a"})).await.unwrap();
        assert!(v[0].get("auth_required").is_none());
    }

    #[tokio::test]
    async fn run_commands_strips_slash_and_stops_on_error() {
        let (b, t) = one(Edition::Java);
        b.push_command_result(Ok(CommandResult {
            command: "time set day".into(),
            success: Some(true),
            output: vec!["Set the time to 1000".into()],
            elapsed_ms: 3,
            withheld: 0,
        }));
        b.push_command_result(fail("bad"));
        let v = t
            .call(
                "run_commands",
                json!({"commands": ["/time set day", "bad", "say never"], "timeout_ms": 500}),
            )
            .await
            .unwrap();
        assert_eq!(b.commands(), vec!["time set day", "bad"]);
        assert_eq!(
            b.calls()[0],
            Call::Command("time set day".into(), Duration::from_millis(500))
        );
        assert_eq!(v["summary"]["run"], 2);
        assert_eq!(v["summary"]["failed"], 1);
        assert_eq!(v["summary"]["stopped_early"], true);
        assert_eq!(v["results"][0]["output"][0], "Set the time to 1000");

        // Continue past failures when asked; backend errors are reported per command.
        let (b, t) = one(Edition::Bedrock);
        b.push_command_result(fail("a"));
        b.push_command_result(Err(Error::Timeout));
        let v = t
            .call(
                "run_commands",
                json!({"commands": ["a", "b", "c"], "stop_on_error": false}),
            )
            .await
            .unwrap();
        assert_eq!(b.commands().len(), 3);
        assert_eq!(v["summary"]["failed"], 2);
        assert_eq!(v["summary"]["succeeded"], 1);
        assert_eq!(v["results"][1]["error"], "timed out");

        // Not connected always stops.
        let (b, t) = one(Edition::Bedrock);
        b.push_command_result(Err(Error::NotConnected));
        let v = t
            .call(
                "run_commands",
                json!({"commands": ["a", "b"], "stop_on_error": false}),
            )
            .await
            .unwrap();
        assert_eq!(b.commands().len(), 1);
        assert_eq!(v["summary"]["stopped_early"], true);
    }

    fn sphere_args() -> Value {
        json!({"shapes": [
            {"shape": "box", "from": {"x": 0, "y": 64, "z": 0}, "to": {"x": 4, "y": 64, "z": 4}, "block": "stone"},
            {"shape": "sphere", "center": {"x": 20, "y": 70, "z": 20}, "radius": 3, "block": "glass"}
        ]})
    }

    #[tokio::test]
    async fn build_dry_run_and_execution() {
        let (b, t) = one(Edition::Bedrock);
        let mut args = sphere_args();
        args["dry_run"] = json!(true);
        let v = t.call("build", args).await.unwrap();
        let cmds = v["commands"].as_array().unwrap();
        assert_eq!(cmds[0], "fill 0 64 0 4 64 4 stone");
        assert_eq!(v["command_count"].as_u64().unwrap() as usize, cmds.len());
        assert!(b.commands().is_empty());

        let mut args = sphere_args();
        args["verify"] = json!(true);
        // Simulate the server applying fills to the world model.
        let world = b.world_ref().clone();
        b.on_command(move |_, cmd| {
            let t: Vec<&str> = cmd.split(' ').collect();
            let n = |i: usize| t[i].parse::<i32>().unwrap();
            let (from, to, block) = match t[0] {
                "fill" => (
                    BlockPos::new(n(1), n(2), n(3)),
                    BlockPos::new(n(4), n(5), n(6)),
                    t[7],
                ),
                _ => (
                    BlockPos::new(n(1), n(2), n(3)),
                    BlockPos::new(n(1), n(2), n(3)),
                    t[4],
                ),
            };
            for x in from.x..=to.x {
                for y in from.y..=to.y {
                    for z in from.z..=to.z {
                        world.set_block(
                            &Dimension::Overworld,
                            BlockPos::new(x, y, z),
                            BlockState::new(block),
                        );
                    }
                }
            }
        });
        let v = t.call("build", args).await.unwrap();
        assert_eq!(
            v["commands_run"].as_u64().unwrap() as usize,
            b.commands().len()
        );
        assert_eq!(v["command_count"], v["commands_run"]);
        assert_eq!(v["failed"], 0);
        let sphere = build::sphere_cells(BlockPos::new(20, 70, 20), 3, false).len();
        assert_eq!(v["blocks"].as_u64().unwrap() as usize, 25 + sphere);
        assert_eq!(v["verify"]["mismatched"], 0);
        assert_eq!(v["verify"]["unknown"], 0);
        assert!(v["verify"]["matched"].as_u64().unwrap() > 100);

        // Failures are counted; with stop_on_error the build stops.
        let (b, t) = one(Edition::Java);
        b.push_command_result(fail("x"));
        let mut args = sphere_args();
        args["stop_on_error"] = json!(true);
        let v = t.call("build", args).await.unwrap();
        assert_eq!(v["commands_run"], 1);
        assert_eq!(v["failed"], 1);
        assert_eq!(v["failures"][0]["index"], 0);

        // Verify reports unloaded positions and mismatches.
        let (b, t) = one(Edition::Java);
        b.world_ref().set_block(
            &Dimension::Overworld,
            BlockPos::new(0, 64, 0),
            BlockState::new("dirt"),
        );
        let v = t
            .call("build", json!({"verify": true, "shapes": [
                {"shape": "box", "from": {"x": 0, "y": 64, "z": 0}, "to": {"x": 1, "y": 64, "z": 0}, "block": "stone"},
                {"shape": "box", "from": {"x": 100, "y": 64, "z": 100}, "to": {"x": 100, "y": 64, "z": 100}, "block": "stone"}
            ]}))
            .await
            .unwrap();
        assert_eq!(v["verify"]["sampled"], 3);
        assert_eq!(v["verify"]["mismatched"], 2);
        assert_eq!(v["verify"]["unknown"], 1);
        assert_eq!(v["verify"]["mismatches"][0]["actual"], "minecraft:dirt");

        // Dry run with an explicit edition needs no proxy.
        let t = tools(vec![]);
        let mut args = sphere_args();
        args["dry_run"] = json!(true);
        args["edition"] = json!("java");
        let v = t.call("build", args).await.unwrap();
        assert_eq!(v["commands"][0], "fill 0 64 0 4 64 4 minecraft:stone");
    }

    /// Apply `fill` / `setblock` commands (Java syntax, replace mode) to the mock's world.
    fn apply_commands(b: &MockBackend) {
        let world = b.world_ref().clone();
        b.on_command(move |_, cmd| {
            let t: Vec<&str> = cmd.split(' ').collect();
            let n = |i: usize| t[i].parse::<i32>().unwrap();
            let (from, to, block) = match t[0] {
                "fill" => (
                    BlockPos::new(n(1), n(2), n(3)),
                    BlockPos::new(n(4), n(5), n(6)),
                    t[7],
                ),
                "setblock" => (
                    BlockPos::new(n(1), n(2), n(3)),
                    BlockPos::new(n(1), n(2), n(3)),
                    t[4],
                ),
                _ => return,
            };
            let block = BlockState::parse(block).unwrap();
            for x in from.x.min(to.x)..=from.x.max(to.x) {
                for y in from.y.min(to.y)..=from.y.max(to.y) {
                    for z in from.z.min(to.z)..=from.z.max(to.z) {
                        world.set_block(
                            &Dimension::Overworld,
                            BlockPos::new(x, y, z),
                            block.clone(),
                        );
                    }
                }
            }
        });
    }

    #[tokio::test]
    async fn builds_are_quiet_by_default_and_run_commands_is_not() {
        let (b, t) = one(Edition::Java);
        let v = t.call("build", sphere_args()).await.unwrap();
        assert_eq!(b.quiet_commands().len(), b.commands().len());
        assert_eq!(v["feedback_withheld"], v["commands_run"]);
        let mut args = sphere_args();
        args["quiet"] = json!(false);
        let (b, t) = one(Edition::Java);
        let v = t.call("build", args).await.unwrap();
        assert!(b.quiet_commands().is_empty());
        assert!(v.get("feedback_withheld").is_none());

        let (b, t) = one(Edition::Java);
        let v = t
            .call("run_commands", json!({"commands": ["time set day"]}))
            .await
            .unwrap();
        assert!(b.quiet_commands().is_empty());
        assert_eq!(v["quiet"], false);
        let v = t
            .call(
                "run_commands",
                json!({"commands": ["time set day"], "quiet": true}),
            )
            .await
            .unwrap();
        assert_eq!(b.quiet_commands(), vec!["time set day"]);
        assert_eq!(v["quiet"], true);
        assert_eq!(v["results"][0]["withheld"], 1);
        // Bedrock cannot withhold: the flag is accepted and reported as not applied.
        let (_, t) = one(Edition::Bedrock);
        let v = t
            .call(
                "run_commands",
                json!({"commands": ["time set day"], "quiet": true}),
            )
            .await
            .unwrap();
        assert_eq!(v["quiet"], false);
    }

    fn tools_with_store(
        tag: &str,
        edition: Edition,
    ) -> (Arc<MockBackend>, Tools, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("mcbridge-tools-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let b = Arc::new(MockBackend::new("main", edition).with_status(Status::Connected));
        let t = tools(vec![b.clone()]).with_structures_dir(&dir);
        (b, t, dir)
    }

    #[tokio::test]
    async fn structures_save_list_and_paste_rotated() {
        let (b, t, dir) = tools_with_store("paste", Edition::Java);
        b.set_data_version(Some(5141));
        apply_commands(&b);
        let w = b.world_ref().clone();
        let d = Dimension::Overworld;
        // A 3x2x2 site: stone floor, a furnace facing north on the west end, air elsewhere.
        for x in 0..3 {
            for z in 0..2 {
                w.set_block(&d, BlockPos::new(x, 64, z), BlockState::new("stone"));
                w.set_block(&d, BlockPos::new(x, 65, z), BlockState::air());
            }
        }
        w.set_block(
            &d,
            BlockPos::new(0, 65, 0),
            BlockState::new("furnace")
                .with("facing", "north")
                .with("lit", "false"),
        );
        let v = t
            .call("structure_save", json!({"name": "hut", "from": {"x": 2, "y": 65, "z": 1}, "to": {"x": 0, "y": 64, "z": 0}}))
            .await
            .unwrap();
        assert_eq!(v["size"], json!([3, 2, 2]));
        assert_eq!(v["blocks"], 7);
        assert_eq!(v["palette"], 3);
        assert_eq!(v["data_version"], 5141);
        assert!(dir.join("hut.schem").exists());
        // Saving over it needs overwrite.
        let again = json!({"name": "hut", "from": {"x": 0, "y": 64, "z": 0}, "to": {"x": 2, "y": 65, "z": 1}});
        assert!(t.call("structure_save", again.clone()).await.is_err());
        let mut ow = again;
        ow["overwrite"] = json!(true);
        t.call("structure_save", ow).await.unwrap();
        // Unloaded or bad names are refused.
        let e = t
            .call("structure_save", json!({"name": "far", "from": {"x": 0, "y": 64, "z": 0}, "to": {"x": 40, "y": 64, "z": 0}}))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("not loaded"), "{e}");
        assert!(t
            .call("structure_save", json!({"name": "../x", "from": {"x": 0, "y": 64, "z": 0}, "to": {"x": 0, "y": 64, "z": 0}}))
            .await
            .is_err());

        let v = t.call("structure_list", json!({})).await.unwrap();
        assert_eq!(v["count"], 1);
        assert_eq!(v["structures"][0]["name"], "hut");
        assert_eq!(v["structures"][0]["size"], json!([3, 2, 2]));

        // Paste rotated 90 at (100, 64, 100): the box is 2 wide (x) and 3 long (z).
        let args = json!({"name": "hut", "position": {"x": 100, "y": 64, "z": 100}, "rotate": 90, "verify": true});
        let mut dry = args.clone();
        dry["dry_run"] = json!(true);
        let v = t.call("structure_paste", dry).await.unwrap();
        assert_eq!(v["to"], json!({"x": 101, "y": 65, "z": 102}));
        assert!(b.commands().is_empty(), "a dry run runs nothing");
        assert!(v["commands"].as_array().unwrap().len() >= 2);
        let before = b.commands().len();
        let v = t.call("structure_paste", args).await.unwrap();
        assert_eq!(v["failed"], 0);
        assert_eq!(v["placed"], 7);
        assert_eq!(v["skipped_air"], 5);
        assert_eq!(v["verify"]["mismatched"], 0, "{v}");
        assert_eq!(v["verify"]["matched"], 7);
        assert_eq!(b.quiet_commands().len(), b.commands().len() - before);
        // The furnace at the north-west corner turned to the north-east corner, facing east.
        let f = w.block_at(&d, BlockPos::new(101, 65, 100)).unwrap();
        assert_eq!(f.name, "minecraft:furnace");
        assert_eq!(f.properties["facing"], "east");
        assert_eq!(
            w.block_at(&d, BlockPos::new(100, 64, 102)),
            Some(BlockState::new("stone"))
        );

        // Missing structure and bad rotation.
        let e = t
            .call(
                "structure_paste",
                json!({"name": "nope", "position": {"x": 0, "y": 0, "z": 0}}),
            )
            .await
            .unwrap_err();
        assert!(e.to_string().contains("structures: hut"), "{e}");
        assert!(
            t.call(
                "structure_paste",
                json!({"name": "hut", "position": {"x": 0, "y": 0, "z": 0}, "rotate": 45})
            )
            .await
            .is_err()
        );
        // An older server gets a note.
        b.set_data_version(Some(5023));
        let v = t
            .call(
                "structure_paste",
                json!({"name": "hut", "position": {"x": 0, "y": 0, "z": 0}, "dry_run": true}),
            )
            .await
            .unwrap();
        assert!(v["note"].as_str().unwrap().contains("newer game version"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn structures_are_java_only() {
        let (_, t, dir) = tools_with_store("bedrock", Edition::Bedrock);
        let e = t
            .call("structure_save", json!({"name": "x", "from": {"x": 0, "y": 0, "z": 0}, "to": {"x": 0, "y": 0, "z": 0}}))
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Unsupported(_)), "{e}");
        let e = t
            .call(
                "structure_paste",
                json!({"name": "x", "position": {"x": 0, "y": 0, "z": 0}}),
            )
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Unsupported(_)), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn heightmap_rows() {
        let (b, t) = one(Edition::Java);
        let w = b.world_ref();
        let d = Dimension::Overworld;
        // Chunk (0, 0): ground at y 60, a tree at (1, 1), water at (2, 0), an empty column at
        // (0, 1) once the chunk is loaded.
        for x in 0..3 {
            for z in 0..2 {
                w.set_block(&d, BlockPos::new(x, 60, z), BlockState::new("grass_block"));
            }
        }
        w.set_block(&d, BlockPos::new(0, 60, 1), BlockState::air());
        for y in 61..65 {
            w.set_block(
                &d,
                BlockPos::new(1, y, 1),
                BlockState::new("oak_log").with("axis", "y"),
            );
        }
        w.set_block(&d, BlockPos::new(1, 65, 1), BlockState::new("oak_leaves"));
        w.set_block(
            &d,
            BlockPos::new(2, 61, 0),
            BlockState::new("water").with("level", "0"),
        );
        w.set_block(&d, BlockPos::new(0, 61, 0), BlockState::new("short_grass"));
        let q = |ground: bool| json!({"query": "heightmap", "from": {"x": 0, "z": 0}, "to": {"x": 2, "y": 99, "z": 1}, "ground": ground});
        let v = t.call("blocks", q(false)).await.unwrap();
        assert_eq!(v["rows"], json!(["61 60 61w", "~ 65 60"]), "{v}");
        assert_eq!(v["min"], 60);
        assert_eq!(v["max"], 65);
        assert_eq!(v["water"], 1);
        assert_eq!(v["empty"], 1);
        let v = t.call("blocks", q(true)).await.unwrap();
        assert_eq!(v["rows"], json!(["60 60 61w", "~ 60 60"]), "{v}");
        // Unloaded columns; size limit; region still needs y.
        let v = t
            .call(
                "blocks",
                json!({"query": "heightmap", "from": {"x": 15, "z": 0}, "to": {"x": 16, "z": 0}}),
            )
            .await
            .unwrap();
        assert_eq!(v["rows"], json!(["~ -"]));
        assert_eq!(v["unloaded"], 1);
        assert!(
            t.call(
                "blocks",
                json!({"query": "heightmap", "from": {"x": 0, "z": 0}, "to": {"x": 128, "z": 0}})
            )
            .await
            .is_err()
        );
        assert!(
            t.call("blocks", json!({"query": "heightmap"}))
                .await
                .is_err()
        );
        let e = t
            .call("blocks", json!({"query": "region", "from": {"x": 0, "z": 0}, "to": {"x": 1, "y": 1, "z": 0}}))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("from.y"), "{e}");
    }

    #[tokio::test]
    async fn place_blocks_stops_at_first_error() {
        let (b, t) = one(Edition::Bedrock);
        b.push_place_result(Ok(()));
        b.push_place_result(Err(Error::Precondition("not holding stone".into())));
        let v = t
            .call(
                "place_blocks",
                json!({"delay_ms": 0, "blocks": [
                    {"pos": {"x": 0, "y": 64, "z": 0}, "block": "stone"},
                    {"pos": {"x": 1, "y": 64, "z": 0}, "block": "stone"},
                    {"pos": {"x": 2, "y": 64, "z": 0}, "block": "stone"}
                ]}),
            )
            .await
            .unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["placed"], 1);
        assert_eq!(v["error"]["index"], 1);
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("not holding")
        );
        assert_eq!(b.calls().len(), 2);
        assert_eq!(
            b.calls()[0],
            Call::Place(BlockPos::new(0, 64, 0), BlockState::new("stone"))
        );
        let v = t
            .call(
                "place_blocks",
                json!({"blocks": [{"pos": {"x": 0, "y": 64, "z": 0}, "block": "dirt"}]}),
            )
            .await
            .unwrap();
        assert_eq!(v["ok"], true);
        assert!(
            t.call(
                "place_blocks",
                json!({"blocks": [{"pos": {"x": 0, "y": 64, "z": 0}, "block": "a[b"}]})
            )
            .await
            .is_err()
        );
    }

    fn populated() -> (Arc<MockBackend>, Tools) {
        let (b, t) = one(Edition::Java);
        let w = b.world_ref();
        let d = Dimension::Overworld;
        for x in 0..8 {
            for z in 0..8 {
                w.set_block(&d, BlockPos::new(x, 60, z), BlockState::new("grass_block"));
            }
        }
        w.set_block(&d, BlockPos::new(3, 61, 3), BlockState::new("diamond_ore"));
        w.set_block(&d, BlockPos::new(6, 61, 6), BlockState::new("diamond_ore"));
        w.set_block(
            &Dimension::Nether,
            BlockPos::new(0, 30, 0),
            BlockState::new("netherrack"),
        );
        b.update_snapshot(|s| s.position = Some(Vec3::new(2.5, 61.0, 2.5)));
        (b, t)
    }

    #[tokio::test]
    async fn blocks_queries() {
        let (b, t) = populated();
        let v = t
            .call(
                "blocks",
                json!({"query": "at", "pos": {"x": 3, "y": 61, "z": 3}}),
            )
            .await
            .unwrap();
        assert_eq!(v["block"], "minecraft:diamond_ore");
        assert_eq!(v["loaded"], true);
        let v = t
            .call(
                "blocks",
                json!({"query": "at", "pos": {"x": 300, "y": 61, "z": 3}}),
            )
            .await
            .unwrap();
        assert_eq!(v["loaded"], false);
        assert!(v["block"].is_null());

        let v = t
            .call("blocks", json!({"query": "region", "from": {"x": 0, "y": 60, "z": 0}, "to": {"x": 7, "y": 61, "z": 0}}))
            .await
            .unwrap();
        assert_eq!(v["runs"][0]["len"], 8);
        assert_eq!(v["runs"][0]["block"], "minecraft:grass_block");
        assert_eq!(v["runs"][1]["block"], "minecraft:air");
        assert!(t
            .call("blocks", json!({"query": "region", "from": {"x": 0, "y": 0, "z": 0}, "to": {"x": 100, "y": 100, "z": 100}}))
            .await
            .is_err());

        let v = t
            .call(
                "blocks",
                json!({"query": "find", "name": "diamond", "radius": 8}),
            )
            .await
            .unwrap();
        assert_eq!(v["count"], 2);
        assert_eq!(v["found"][0]["x"], 3); // nearest to the player first
        assert_eq!(v["center"]["x"], 2);
        let v = t
            .call("blocks", json!({"query": "find", "name": "diamond", "radius": 8, "max": 1, "center": {"x": 7, "y": 61, "z": 7}}))
            .await
            .unwrap();
        assert_eq!(v["found"][0]["x"], 6);
        assert_eq!(v["count"], 1);
        assert!(
            t.call(
                "blocks",
                json!({"query": "find", "name": "x", "radius": 65})
            )
            .await
            .is_err()
        );
        assert!(t.call("blocks", json!({"query": "find"})).await.is_err());

        let v = t
            .call("blocks", json!({"query": "surface", "x": 3, "z": 3}))
            .await
            .unwrap();
        assert_eq!(v["pos"]["y"], 61);
        assert!(
            t.call("blocks", json!({"query": "surface", "x": 3}))
                .await
                .is_err()
        );

        // Dimension follows the player and can be overridden.
        b.update_snapshot(|s| s.dimension = Dimension::Nether);
        let v = t
            .call(
                "blocks",
                json!({"query": "at", "pos": {"x": 0, "y": 30, "z": 0}}),
            )
            .await
            .unwrap();
        assert_eq!(v["block"], "minecraft:netherrack");
        let v = t
            .call(
                "blocks",
                json!({"query": "at", "dimension": "overworld", "pos": {"x": 3, "y": 61, "z": 3}}),
            )
            .await
            .unwrap();
        assert_eq!(v["block"], "minecraft:diamond_ore");
        assert!(t.call("blocks", json!({"query": "at"})).await.is_err());
    }

    #[tokio::test]
    async fn teleport_waits_for_moved_event() {
        let (b, t) = one(Edition::Bedrock);
        b.on_command(|mb, _| {
            let events = mb.events_ref().clone();
            events.push(Event::Moved {
                position: Vec3::new(500.0, 70.0, 500.0),
                yaw: 0.0,
                pitch: 0.0,
            });
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                events.push(Event::Health { health: 20.0 });
                events.push(Event::Moved {
                    position: Vec3::new(100.5, 64.0, -19.5),
                    yaw: 90.0,
                    pitch: 0.0,
                });
            });
        });
        let v = t
            .call("teleport", json!({"x": 100, "y": 64, "z": -20, "yaw": 90}))
            .await
            .unwrap();
        assert_eq!(b.commands(), vec!["tp @s 100 64 -20 90 0"]);
        assert_eq!(v["confirmed"], true);
        assert_eq!(v["position"]["x"], 100.5);

        // No confirmation: times out and reports the snapshot position.
        let (b, t) = one(Edition::Java);
        b.update_snapshot(|s| s.position = Some(Vec3::new(1.0, 2.0, 3.0)));
        let started = Instant::now();
        let v = t
            .call(
                "teleport",
                json!({"x": 10.25, "y": 64, "z": 0, "wait_ms": 100}),
            )
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(90));
        assert_eq!(b.commands(), vec!["tp @s 10.25 64 0"]);
        assert_eq!(v["confirmed"], false);
        assert_eq!(v["position"]["x"], 1.0);

        // Command errors propagate.
        let (b, t) = one(Edition::Java);
        b.push_command_result(Err(Error::NotConnected));
        assert_eq!(
            t.call("teleport", json!({"x": 0, "y": 0, "z": 0}))
                .await
                .err(),
            Some(Error::NotConnected)
        );
    }

    #[tokio::test]
    async fn players_entities_inventory_chat() {
        let (b, t) = one(Edition::Java);
        b.update_snapshot(|s| {
            s.position = Some(Vec3::new(0.0, 64.0, 0.0));
            s.players = vec![PlayerInfo {
                name: "Alex".into(),
                id: "u1".into(),
            }];
            s.entities = vec![
                Entity {
                    id: 1,
                    kind: "minecraft:cow".into(),
                    position: Vec3::new(30.0, 64.0, 0.0),
                    name: None,
                },
                Entity {
                    id: 2,
                    kind: "minecraft:pig".into(),
                    position: Vec3::new(3.0, 64.0, 4.0),
                    name: Some("Bacon".into()),
                },
                Entity {
                    id: 3,
                    kind: "minecraft:zombie".into(),
                    position: Vec3::new(200.0, 64.0, 0.0),
                    name: None,
                },
            ];
            s.inventory = vec![crate::ItemStack {
                slot: 0,
                item: "minecraft:stone".into(),
                count: 64,
            }];
            s.held_slot = Some(0);
        });
        let v = t.call("players", json!({})).await.unwrap();
        assert_eq!(v["players"][0]["name"], "Alex");
        let v = t.call("entities", json!({})).await.unwrap();
        assert_eq!(v["count"], 2);
        assert_eq!(v["entities"][0]["id"], 2);
        assert_eq!(v["entities"][0]["distance"], 5.0);
        let v = t.call("entities", json!({"radius": 1000})).await.unwrap();
        assert_eq!(v["count"], 3);
        let v = t.call("inventory", json!({})).await.unwrap();
        assert_eq!(v["held_slot"], 0);
        assert_eq!(v["items"][0]["count"], 64);
        let v = t.call("chat", json!({"message": "hello"})).await.unwrap();
        assert_eq!(v["sent"], true);
        assert_eq!(b.calls(), vec![Call::Chat("hello".into())]);
        assert!(t.call("chat", json!({"message": "  "})).await.is_err());
    }

    #[tokio::test]
    async fn events_poll_and_long_poll() {
        let (b, t) = one(Edition::Java);
        let log = b.events_ref().clone();
        let v = t.call("events", json!({})).await.unwrap();
        assert_eq!(v["count"], 0);
        assert_eq!(v["next"], 0);
        log.push(Event::TimeChanged { time: 1 });
        log.push(Event::Health { health: 3.0 });
        let v = t.call("events", json!({"max": 1})).await.unwrap();
        assert_eq!(v["count"], 1);
        assert_eq!(v["next"], 1);
        assert_eq!(v["events"][0]["type"], "time_changed");
        let v = t.call("events", json!({"after": 1})).await.unwrap();
        assert_eq!(v["events"][0]["health"], 3.0);
        assert_eq!(v["next"], 2);
        let v = t.call("events", json!({"after": 2})).await.unwrap();
        assert_eq!(v["count"], 0);
        assert_eq!(v["next"], 2);

        let l2 = log.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            l2.push(Event::Chat {
                source: Some("Alex".into()),
                message: "hi".into(),
                outgoing: false,
            });
        });
        let started = Instant::now();
        let v = t
            .call("events", json!({"after": 2, "wait_ms": 5000}))
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(v["count"], 1);
        assert_eq!(v["events"][0]["message"], "hi");
        assert_eq!(v["next"], 3);

        // Gap detection after ring-buffer overflow (default capacity is 20_000).
        let small = Arc::new(MockBackend::new("s", Edition::Java));
        let t = tools(vec![small.clone()]);
        for i in 0..20_100 {
            small.events_ref().push(Event::TimeChanged { time: i });
        }
        let v = t
            .call("events", json!({"after": 0, "max": 1}))
            .await
            .unwrap();
        assert_eq!(v["gap"], true);
    }

    #[test]
    fn helpers() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(-0.5), "-0.5");
        assert_eq!(parse_dimension("minecraft:the_nether"), Dimension::Nether);
        assert_eq!(parse_dimension("end"), Dimension::End);
        let stairs = BlockState::new("oak_stairs")
            .with("facing", "north")
            .with("half", "top");
        assert!(block_matches(
            &BlockState::new("oak_stairs").with("facing", "north"),
            &stairs
        ));
        assert!(!block_matches(
            &BlockState::new("oak_stairs").with("facing", "south"),
            &stairs
        ));
        assert!(block_matches(
            &BlockState::air(),
            &BlockState::new("cave_air")
        ));
        assert!(!block_matches(&BlockState::air(), &stairs));
    }
}
