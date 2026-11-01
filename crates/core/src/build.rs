//! Build compiler: turns shapes and block lists into the fewest `/fill`, `/setblock` and
//! `/clone` commands. Implemented by the core agent.

use crate::types::*;
use serde::{Deserialize, Serialize};

/// A shape to build. Coordinates are absolute block positions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum Shape {
    /// Solid box between two corners (inclusive).
    Box {
        from: BlockPos,
        to: BlockPos,
        block: String,
    },
    /// Box with the interior left as-is (or filled with `inner`).
    HollowBox {
        from: BlockPos,
        to: BlockPos,
        block: String,
        #[serde(default)]
        inner: Option<String>,
    },
    Sphere {
        center: BlockPos,
        radius: u32,
        block: String,
        #[serde(default)]
        hollow: bool,
    },
    Cylinder {
        base: BlockPos,
        radius: u32,
        height: u32,
        block: String,
        #[serde(default)]
        hollow: bool,
    },
    Line {
        from: BlockPos,
        to: BlockPos,
        block: String,
    },
    /// Explicit blocks.
    Blocks { blocks: Vec<Placement> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub pos: BlockPos,
    pub block: String,
}

/// Output of the compiler: commands in execution order plus statistics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub commands: Vec<String>,
    pub blocks: u64,
}

/// Compile shapes into commands for the given edition. Both editions share `/fill` and
/// `/setblock` syntax for the common case; edition-specific block state syntax is handled here.
pub fn compile(_edition: Edition, _shapes: &[Shape]) -> Result<Plan, crate::Error> {
    Err(crate::Error::Unsupported(
        "build compiler not implemented yet".into(),
    ))
}
