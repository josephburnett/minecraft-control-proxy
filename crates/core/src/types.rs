//! Shared data model. Everything is edition-agnostic and serializable so tools can return it directly.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edition {
    Bedrock,
    Java,
}

impl std::fmt::Display for Edition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Edition::Bedrock => write!(f, "bedrock"),
            Edition::Java => write!(f, "java"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    Overworld,
    Nether,
    End,
    /// Custom or unknown dimension, by its identifier (Java) or numeric id (Bedrock).
    Other(String),
}

impl Dimension {
    /// Bedrock numeric dimension ids.
    pub fn from_bedrock_id(id: i32) -> Dimension {
        match id {
            0 => Dimension::Overworld,
            1 => Dimension::Nether,
            2 => Dimension::End,
            other => Dimension::Other(other.to_string()),
        }
    }

    /// Java dimension identifiers such as `minecraft:overworld`.
    pub fn from_java_id(id: &str) -> Dimension {
        match id {
            "minecraft:overworld" => Dimension::Overworld,
            "minecraft:the_nether" => Dimension::Nether,
            "minecraft:the_end" => Dimension::End,
            other => Dimension::Other(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        BlockPos { x, y, z }
    }
    pub fn chunk(&self) -> (i32, i32) {
        (self.x >> 4, self.z >> 4)
    }
    pub fn offset(&self, dx: i32, dy: i32, dz: i32) -> BlockPos {
        BlockPos::new(self.x + dx, self.y + dy, self.z + dz)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Vec3 { x, y, z }
    }
    pub fn block_pos(&self) -> BlockPos {
        BlockPos::new(
            self.x.floor() as i32,
            self.y.floor() as i32,
            self.z.floor() as i32,
        )
    }
    pub fn distance(&self, other: &Vec3) -> f64 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2) + (self.z - other.z).powi(2))
            .sqrt()
    }
}

/// A block identified by its namespaced name and (optional) state properties.
///
/// Both editions are normalized to this: Bedrock block NBT (`name` + `states`) and Java block
/// states (`name[prop=value,...]`). Names always carry a namespace (`minecraft:stone`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlockState {
    pub name: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, String>,
}

impl BlockState {
    pub fn new(name: impl Into<String>) -> BlockState {
        let mut name: String = name.into();
        if !name.contains(':') {
            name = format!("minecraft:{name}");
        }
        BlockState {
            name,
            properties: BTreeMap::new(),
        }
    }

    pub fn with(mut self, key: impl Into<String>, value: impl Into<String>) -> BlockState {
        self.properties.insert(key.into(), value.into());
        self
    }

    pub fn air() -> BlockState {
        BlockState::new("minecraft:air")
    }

    pub fn is_air(&self) -> bool {
        matches!(
            self.name.as_str(),
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        )
    }

    /// Parse `name[prop=value,prop2=value2]` or a bare name.
    pub fn parse(s: &str) -> Option<BlockState> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        let (name, props) = match s.find('[') {
            Some(i) => (&s[..i], Some(s[i + 1..].strip_suffix(']')?)),
            None => (s, None),
        };
        let mut state = BlockState::new(name);
        if let Some(props) = props {
            for kv in props.split(',').map(str::trim).filter(|kv| !kv.is_empty()) {
                let (k, v) = kv.split_once('=')?;
                state
                    .properties
                    .insert(k.trim().to_string(), v.trim().to_string());
            }
        }
        Some(state)
    }
}

impl std::fmt::Display for BlockState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)?;
        if !self.properties.is_empty() {
            write!(f, "[")?;
            for (i, (k, v)) in self.properties.iter().enumerate() {
                if i > 0 {
                    write!(f, ",")?;
                }
                write!(f, "{k}={v}")?;
            }
            write!(f, "]")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    /// Runtime/entity id as used on the wire for this session.
    pub id: u64,
    /// Entity type identifier (`minecraft:cow`) or player name for players.
    pub kind: String,
    pub position: Vec3,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerInfo {
    pub name: String,
    /// XUID (Bedrock) or UUID (Java).
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemStack {
    pub slot: u32,
    pub item: String,
    pub count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameMode {
    Survival,
    Creative,
    Adventure,
    Spectator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Listener is up, no game client connected.
    WaitingForClient,
    /// Game client connected, upstream login in progress.
    Connecting,
    /// Both legs are in the play state and relaying.
    Connected,
    /// Last session ended; listener still up.
    Disconnected,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_state_parse_and_display() {
        let s = BlockState::parse("oak_stairs[facing=north,half=top]").unwrap();
        assert_eq!(s.name, "minecraft:oak_stairs");
        assert_eq!(s.properties["facing"], "north");
        assert_eq!(s.to_string(), "minecraft:oak_stairs[facing=north,half=top]");
        assert_eq!(
            BlockState::parse("stone").unwrap().to_string(),
            "minecraft:stone"
        );
        assert!(BlockState::parse("stone[facing").is_none());
    }

    #[test]
    fn block_pos_chunk() {
        assert_eq!(BlockPos::new(-1, 0, 17).chunk(), (-1, 1));
        assert_eq!(
            Vec3::new(-0.5, 64.9, 3.2).block_pos(),
            BlockPos::new(-1, 64, 3)
        );
    }
}
