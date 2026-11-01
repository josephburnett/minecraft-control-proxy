//! Static registries for 26.3 generated from the vanilla server's data generator
//! (`data/README.md`): block states, items and entity types.
//!
//! Block states: `data/blocks.txt` lists each block with its first state id, default state id
//! and properties (sorted by name, values in vanilla order). A state id decodes as
//! `base + index` over the cartesian product of the property values, last property fastest.

use mccore::BlockState;
use std::collections::HashMap;
use std::sync::OnceLock;

const BLOCKS: &str = include_str!("../data/blocks.txt");
const ITEMS: &str = include_str!("../data/items.txt");
const ENTITY_TYPES: &str = include_str!("../data/entity_types.txt");

#[derive(Debug)]
struct BlockDef {
    name: &'static str,
    base: u32,
    default: u32,
    count: u32,
    props: Vec<(&'static str, Vec<&'static str>)>,
}

/// The global block-state palette.
#[derive(Debug)]
pub struct BlockRegistry {
    blocks: Vec<BlockDef>,
    by_name: HashMap<&'static str, usize>,
    total: u32,
}

/// The block-state registry, parsed on first use.
pub fn blocks() -> &'static BlockRegistry {
    static REG: OnceLock<BlockRegistry> = OnceLock::new();
    REG.get_or_init(|| BlockRegistry::parse(BLOCKS))
}

impl BlockRegistry {
    fn parse(src: &'static str) -> BlockRegistry {
        let mut blocks = Vec::new();
        for line in src.lines().filter(|l| !l.is_empty()) {
            let mut parts = line.split(' ');
            let (Some(name), Some(base), Some(default)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let (Ok(base), Ok(default)) = (base.parse::<u32>(), default.parse::<u32>()) else {
                continue;
            };
            let props: Vec<(&str, Vec<&str>)> = parts
                .filter_map(|p| p.split_once('='))
                .map(|(k, v)| (k, v.split(',').collect()))
                .collect();
            let count = props.iter().map(|(_, v)| v.len() as u32).product::<u32>();
            blocks.push(BlockDef {
                name,
                base,
                default,
                count,
                props,
            });
        }
        blocks.sort_by_key(|b| b.base);
        let total = blocks.last().map(|b| b.base + b.count).unwrap_or(0);
        let by_name = blocks
            .iter()
            .enumerate()
            .map(|(i, b)| (b.name, i))
            .collect();
        BlockRegistry {
            blocks,
            by_name,
            total,
        }
    }

    /// Number of block states (size of the global palette).
    pub fn state_count(&self) -> u32 {
        self.total
    }

    /// Number of blocks.
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// Bits per entry of the direct (global) palette: `ceil(log2(state_count))`.
    pub fn direct_bits(&self) -> u8 {
        ceil_log2(self.total)
    }

    fn block_of(&self, id: u32) -> Option<&BlockDef> {
        let i = self
            .blocks
            .partition_point(|b| b.base <= id)
            .checked_sub(1)?;
        let b = &self.blocks[i];
        (id < b.base + b.count).then_some(b)
    }

    /// Block name of a state id.
    pub fn name_of(&self, id: u32) -> Option<&'static str> {
        self.block_of(id).map(|b| b.name)
    }

    /// Decode a state id.
    pub fn state(&self, id: u32) -> Option<BlockState> {
        let b = self.block_of(id)?;
        let mut index = id - b.base;
        let mut state = BlockState::new(b.name);
        for (k, values) in b.props.iter().rev() {
            let n = values.len() as u32;
            state
                .properties
                .insert((*k).to_owned(), values[(index % n) as usize].to_owned());
            index /= n;
        }
        Some(state)
    }

    /// Decode a state id, degrading to `minecraft:unknown[state_id=N]` for ids outside the table.
    pub fn state_or_unknown(&self, id: u32) -> BlockState {
        self.state(id).unwrap_or_else(|| {
            BlockState::new("minecraft:unknown").with("state_id", id.to_string())
        })
    }

    /// State id of an exact block state: every property of the block must be given with a valid
    /// value and no others.
    pub fn state_id(&self, state: &BlockState) -> Option<u32> {
        let b = &self.blocks[*self.by_name.get(state.name.as_str())?];
        if state.properties.len() != b.props.len() {
            return None;
        }
        let mut index = 0u32;
        for (k, values) in &b.props {
            let v = state.properties.get(*k)?;
            let pos = values.iter().position(|x| x == v)? as u32;
            index = index * values.len() as u32 + pos;
        }
        Some(b.base + index)
    }

    /// State id with unspecified properties taken from the block's default state. Unknown
    /// properties or values fail.
    pub fn state_id_with_defaults(&self, state: &BlockState) -> Option<u32> {
        let b = &self.blocks[*self.by_name.get(state.name.as_str())?];
        let mut full = self.state(b.default)?;
        for (k, v) in &state.properties {
            if !b.props.iter().any(|(name, _)| name == k) {
                return None;
            }
            full.properties.insert(k.clone(), v.clone());
        }
        self.state_id(&full)
    }

    /// Default state id of a block.
    pub fn default_state_id(&self, name: &str) -> Option<u32> {
        let name = qualify(name);
        Some(self.blocks[*self.by_name.get(name.as_ref())?].default)
    }

    /// Range of state ids a block occupies.
    pub fn state_range(&self, name: &str) -> Option<std::ops::Range<u32>> {
        let name = qualify(name);
        let b = &self.blocks[*self.by_name.get(name.as_ref())?];
        Some(b.base..b.base + b.count)
    }
}

fn qualify(name: &str) -> std::borrow::Cow<'_, str> {
    if name.contains(':') {
        name.into()
    } else {
        format!("minecraft:{name}").into()
    }
}

/// `ceil(log2(n))`, as Minecraft's `Mth.ceillog2`.
pub fn ceil_log2(n: u32) -> u8 {
    if n <= 1 {
        0
    } else {
        (32 - (n - 1).leading_zeros()) as u8
    }
}

/// A dense id -> name registry with reverse lookup.
#[derive(Debug)]
pub struct NameRegistry {
    names: Vec<&'static str>,
    by_name: HashMap<&'static str, u32>,
}

impl NameRegistry {
    fn parse(src: &'static str) -> NameRegistry {
        let names: Vec<&str> = src.lines().filter(|l| !l.is_empty()).collect();
        let by_name = names
            .iter()
            .enumerate()
            .map(|(i, n)| (*n, i as u32))
            .collect();
        NameRegistry { names, by_name }
    }

    pub fn name(&self, id: i32) -> Option<&'static str> {
        usize::try_from(id)
            .ok()
            .and_then(|i| self.names.get(i).copied())
    }

    pub fn id(&self, name: &str) -> Option<u32> {
        self.by_name.get(qualify(name).as_ref()).copied()
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// `minecraft:item` registry.
pub fn items() -> &'static NameRegistry {
    static REG: OnceLock<NameRegistry> = OnceLock::new();
    REG.get_or_init(|| NameRegistry::parse(ITEMS))
}

/// `minecraft:entity_type` registry.
pub fn entity_types() -> &'static NameRegistry {
    static REG: OnceLock<NameRegistry> = OnceLock::new();
    REG.get_or_init(|| NameRegistry::parse(ENTITY_TYPES))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_ids() {
        let r = blocks();
        assert_eq!(r.state_id(&BlockState::new("air")), Some(0));
        assert_eq!(r.state_id(&BlockState::new("minecraft:stone")), Some(1));
        assert_eq!(r.state(0), Some(BlockState::air()));
        assert_eq!(r.state(1), Some(BlockState::new("stone")));
        assert_eq!(r.state_count(), 35723);
        assert_eq!(r.direct_bits(), 16);
        assert_eq!(r.block_count(), 1286);
        assert_eq!(r.state(r.state_count()), None);
        assert_eq!(
            r.state_or_unknown(999_999).to_string(),
            "minecraft:unknown[state_id=999999]"
        );
    }

    #[test]
    fn multi_property_blocks() {
        let r = blocks();
        // From the 26.3 blocks.json report.
        let stairs =
            BlockState::parse("oak_stairs[facing=north,half=top,shape=straight,waterlogged=true]")
                .unwrap();
        assert_eq!(r.state_id(&stairs), Some(5463));
        assert_eq!(r.default_state_id("oak_stairs"), Some(5474));
        assert_eq!(
            r.state(5474).unwrap().to_string(),
            "minecraft:oak_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]"
        );
        // Chest: properties listed type, facing, waterlogged in the report but ids follow the
        // sorted order facing, type, waterlogged.
        let chest = BlockState::parse("chest[type=left,facing=north,waterlogged=true]").unwrap();
        assert_eq!(r.state_id(&chest), Some(5545));
        let chest = BlockState::parse("chest[type=single,facing=south,waterlogged=true]").unwrap();
        assert_eq!(r.state_id(&chest), Some(5549));
        // Every state of a few blocks round-trips.
        for name in [
            "oak_stairs",
            "chest",
            "redstone_wire",
            "oak_log",
            "note_block",
        ] {
            for id in r.state_range(name).unwrap() {
                let s = r.state(id).unwrap();
                assert_eq!(r.state_id(&s), Some(id), "{s}");
            }
        }
        // Partial properties need the defaults variant.
        let log = BlockState::parse("oak_log[axis=x]").unwrap();
        assert_eq!(r.state_id(&log), r.state_id_with_defaults(&log));
        let stairs = BlockState::parse("oak_stairs[facing=east]").unwrap();
        assert_eq!(r.state_id(&stairs), None);
        let id = r.state_id_with_defaults(&stairs).unwrap();
        assert_eq!(r.state(id).unwrap().properties["facing"], "east");
        assert_eq!(r.state(id).unwrap().properties["half"], "bottom");
        assert_eq!(
            r.state_id_with_defaults(&BlockState::parse("stone[x=y]").unwrap()),
            None
        );
        assert_eq!(r.state_id(&BlockState::new("not_a_block")), None);
    }

    #[test]
    fn every_state_round_trips() {
        let r = blocks();
        for id in 0..r.state_count() {
            let s = r.state(id).unwrap();
            assert_eq!(r.state_id(&s), Some(id));
        }
    }

    #[test]
    fn items_and_entities() {
        assert_eq!(items().name(0), Some("minecraft:air"));
        assert_eq!(items().id("stone"), Some(1));
        assert_eq!(items().len(), 1658);
        assert_eq!(items().name(-1), None);
        assert!(entity_types().id("minecraft:player").is_some());
        assert_eq!(entity_types().len(), 161);
    }

    #[test]
    fn log2() {
        assert_eq!(ceil_log2(1), 0);
        assert_eq!(ceil_log2(2), 1);
        assert_eq!(ceil_log2(64), 6);
        assert_eq!(ceil_log2(65), 7);
        assert_eq!(ceil_log2(35723), 16);
    }
}
