//! Chunk decoding: `LevelChunk` payloads and `SubChunk` entries into `mccore::world::Section`s, and
//! the block registry that turns network runtime ids into [`BlockState`]s.
//!
//! # Sub chunk serialization
//!
//! A serialized sub chunk is a version byte followed by block storages:
//! - version 1: a single storage;
//! - version 8: a storage count byte, then that many storages;
//! - version 9: a storage count byte, the absolute sub chunk y (signed byte), then the storages.
//!
//! Only storage (layer) 0 is put into the [`Section`]. Layer 1 holds the "extra" block of a cell,
//! which in vanilla is water for waterlogged blocks; the world model keeps one block per cell.
//!
//! A storage is a header byte `bits_per_block << 1 | runtime_flag`, then
//! `ceil(4096 / (32 / bits))` little-endian u32 words (each word holds `32 / bits` indices from the
//! low bits up; for 3, 5 and 6 bits the top bits of every word are padding), then the palette.
//! Indices are in x, z, y order (`index = x << 8 | z << 4 | y`). Bits per block is one of
//! 0, 1, 2, 3, 4, 5, 6, 8, 16; 0 means a single-entry palette and no words.
//!
//! Palette on the network (port of dragonfly `server/world/chunk` network encoding; Mojang docs
//! agree): when bits is not 0 a zigzag varint32 entry count, otherwise an implied count of one.
//! With the runtime flag set, entries are zigzag varint32 runtime ids. With the flag clear
//! ("network persistent" form), entries are network-NBT compounds `{name, states, version}`.
//!
//! # LevelChunk payload
//!
//! Without the blob cache: `count` serialized sub chunks, then one biome storage per sub chunk of
//! the dimension's height range (a header of `0xff`/`0xfe`, i.e. bits 127, means "same as the
//! previous storage"; biome palettes are varint32 like runtime palettes), then a border block
//! count byte and that many bytes, then block entity network-NBT compounds to the end. With the
//! blob cache, the payload holds only border blocks and block entities; the sub chunks arrive as
//! blobs (each a serialized sub chunk, decode with [`decode_sub_chunk`]). In sub chunk request
//! mode the payload holds no sub chunks; they arrive in `SubChunk` packets.
//!
//! Protocol 2225 (gophertunnel v1.63.0 `packet/level_chunk.go`) carries request mode as an
//! optional `SubChunkLimit` next to a plain sub chunk count; older protocols used the count
//! sentinels `u32::MAX` (-1, request mode, no limit) and `u32::MAX - 1` (-2, request mode with a
//! limit). [`SubChunkMode::from_packet`] accepts both.
//!
//! The trailer after the sub chunks (biomes, border blocks, block entities) is decoded best effort:
//! a failure there does not discard the sections already decoded, it is reported in
//! [`LevelChunkData::trailer_error`].
//!
//! # Runtime ids
//!
//! Since StartGame stopped carrying the vanilla palette, servers set `UseBlockNetworkIDHashes` and
//! a block's runtime id is the 32-bit FNV-1a hash of the fixed-width little-endian NBT encoding of
//! the unnamed compound `{name: String, states: Compound (keys sorted)}` ([`block_hash`]). The task
//! brief said FNV-1; every implementation found (CloudburstMC/Alemiz112's reference gist, and real
//! captures of BDS traffic) uses FNV-1a (xor, then multiply). `minecraft:air` hashes to 3690217760,
//! which matches values in captured BDS `UpdateBlock` packets. `minecraft:unknown` is the special
//! value `0xFFFFFFFE` (-2).
//!
//! [`BlockRegistry`] resolves hashes through a table built once from the bundled vanilla block
//! list (`data/blocks.json`, see `data/README.md`). When the server does not use hashes, runtime
//! ids are session palette indices that cannot be derived here: they resolve to
//! `BlockState { name: "rid:<n>" }` until learned through [`BlockRegistry::learn`].
//!
//! State values become [`BlockState::properties`] strings as follows: NBT Byte 0/1 -> `false` /
//! `true` (vanilla bool states are bytes; any other byte value is written in decimal), Int ->
//! decimal, String -> as is. The reverse (needed to hash a state) uses the property types of the
//! vanilla table, falling back to a guess (`true`/`false` -> Byte, decimal -> Int, else String).

use crate::codec::{Error, Reader, Result, Writer, invalid};
use crate::nbt::{self, Compound, Value};
use mccore::types::BlockState;
use mccore::world::Section;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

/// Name prefix of blocks whose runtime id could not be resolved: `rid:<runtime id>`.
pub const UNKNOWN_PREFIX: &str = "rid:";

/// Runtime id of `minecraft:unknown` in hashed mode.
pub const UNKNOWN_BLOCK_HASH: u32 = 0xFFFF_FFFE;

const FNV1A_OFFSET: u32 = 0x811c_9dc5;
const FNV1A_PRIME: u32 = 0x0100_0193;

fn fnv1a32(data: &[u8]) -> u32 {
    data.iter().fold(FNV1A_OFFSET, |h, &b| {
        (h ^ b as u32).wrapping_mul(FNV1A_PRIME)
    })
}

/// Network id hash of a block: FNV-1a 32 over little-endian NBT `{name, states (sorted)}`.
pub fn block_hash(name: &str, states: &Compound) -> u32 {
    if name == "minecraft:unknown" {
        return UNKNOWN_BLOCK_HASH;
    }
    let mut sorted: Vec<&(String, Value)> = states.0.iter().collect();
    sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let root = Compound(vec![
        ("name".to_string(), Value::String(name.to_string())),
        (
            "states".to_string(),
            Value::Compound(Compound(sorted.into_iter().cloned().collect())),
        ),
    ]);
    let mut w = Writer::with_capacity(64);
    nbt::write_compound(&mut w, nbt::Encoding::LittleEndian, &root);
    fnv1a32(w.as_slice())
}

/// Convert one NBT state value to its property string.
pub fn state_value_string(v: &Value) -> String {
    match v {
        Value::Byte(0) => "false".into(),
        Value::Byte(1) => "true".into(),
        Value::Byte(b) => b.to_string(),
        Value::Short(x) => x.to_string(),
        Value::Int(x) => x.to_string(),
        Value::Long(x) => x.to_string(),
        Value::String(s) => s.clone(),
        other => format!("{other:?}"),
    }
}

/// Block state from a palette entry compound (`name`, optional `states`; `version` ignored).
pub fn block_state_from_nbt(entry: &Compound) -> Result<BlockState> {
    let Some(name) = entry.get("name").and_then(Value::as_str) else {
        return invalid("block palette entry without name");
    };
    Ok(block_state_from_parts(
        name,
        entry.get("states").and_then(Value::as_compound),
    ))
}

fn block_state_from_parts(name: &str, states: Option<&Compound>) -> BlockState {
    let mut properties = BTreeMap::new();
    if let Some(states) = states {
        for (k, v) in states.iter() {
            properties.insert(k.clone(), state_value_string(v));
        }
    }
    let name = if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    };
    BlockState { name, properties }
}

/// The `states` compound of a block state, typed with the vanilla property table where known.
pub fn states_nbt(state: &BlockState) -> Compound {
    let types = &vanilla().prop_types;
    let mut c = Compound::new();
    for (k, v) in &state.properties {
        let value = match types.get(k) {
            Some(PropType::Bool) => Value::Byte((v == "true" || v == "1") as i8),
            Some(PropType::Int) => match v.parse::<i32>() {
                Ok(i) => Value::Int(i),
                Err(_) => Value::String(v.clone()),
            },
            Some(PropType::String) => Value::String(v.clone()),
            None => match v.as_str() {
                "true" => Value::Byte(1),
                "false" => Value::Byte(0),
                _ => match v.parse::<i32>() {
                    Ok(i) => Value::Int(i),
                    Err(_) => Value::String(v.clone()),
                },
            },
        };
        c.0.push((k.clone(), value));
    }
    c
}

/// Hash of a [`BlockState`] (types from the vanilla table, see [`states_nbt`]).
pub fn block_state_hash(state: &BlockState) -> u32 {
    block_hash(&state.name, &states_nbt(state))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PropType {
    Bool,
    Int,
    String,
}

/// Vanilla hash table, built once.
struct Vanilla {
    by_hash: HashMap<u32, BlockState>,
    by_state: HashMap<BlockState, u32>,
    prop_types: HashMap<String, PropType>,
    source: String,
}

static BLOCKS_JSON: &str = include_str!("../data/blocks.json");

#[derive(serde::Deserialize)]
struct BlocksFile {
    source: String,
    properties: BTreeMap<String, (String, Vec<serde_json::Value>)>,
    blocks: Vec<(String, Vec<String>)>,
}

static VANILLA: LazyLock<Vanilla> = LazyLock::new(build_vanilla);

fn vanilla() -> &'static Vanilla {
    &VANILLA
}

fn build_vanilla() -> Vanilla {
    let file: BlocksFile = match serde_json::from_str(BLOCKS_JSON) {
        Ok(f) => f,
        Err(e) => {
            log::error!("bundled blocks.json is invalid: {e}");
            BlocksFile {
                source: String::new(),
                properties: BTreeMap::new(),
                blocks: Vec::new(),
            }
        }
    };
    let mut prop_types = HashMap::new();
    let mut prop_values: HashMap<&str, Vec<Value>> = HashMap::new();
    for (name, (ty, values)) in &file.properties {
        let ty = match ty.as_str() {
            "bool" => PropType::Bool,
            "int" => PropType::Int,
            _ => PropType::String,
        };
        prop_types.insert(name.clone(), ty);
        let vals = values
            .iter()
            .filter_map(|v| match ty {
                PropType::Bool => v.as_bool().map(|b| Value::Byte(b as i8)),
                PropType::Int => v.as_i64().map(|i| Value::Int(i as i32)),
                PropType::String => v.as_str().map(|s| Value::String(s.to_string())),
            })
            .collect();
        prop_values.insert(name.as_str(), vals);
    }
    let mut by_hash = HashMap::with_capacity(32 * 1024);
    let mut by_state = HashMap::with_capacity(32 * 1024);
    for (name, props) in &file.blocks {
        let lists: Vec<&[Value]> = props
            .iter()
            .map(|p| {
                prop_values
                    .get(p.as_str())
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
            })
            .collect();
        if lists.iter().any(|l| l.is_empty()) {
            continue;
        }
        // Odometer over the cartesian product of property values.
        let mut idx = vec![0usize; lists.len()];
        loop {
            let states = Compound(
                props
                    .iter()
                    .zip(&idx)
                    .zip(&lists)
                    .map(|((p, &i), l)| (p.clone(), l[i].clone()))
                    .collect(),
            );
            let hash = block_hash(name, &states);
            let state = block_state_from_parts(name, Some(&states));
            by_state.insert(state.clone(), hash);
            by_hash.entry(hash).or_insert(state);
            let mut k = 0;
            while k < idx.len() {
                idx[k] += 1;
                if idx[k] < lists[k].len() {
                    break;
                }
                idx[k] = 0;
                k += 1;
            }
            if k == idx.len() {
                break;
            }
        }
    }
    Vanilla {
        by_hash,
        by_state,
        prop_types,
        source: file.source,
    }
}

/// Provenance string of the bundled block list.
pub fn vanilla_source() -> &'static str {
    &vanilla().source
}

/// Number of states in the vanilla hash table (a superset of real states, see `data/README.md`).
pub fn vanilla_state_count() -> usize {
    vanilla().by_hash.len()
}

/// Per-session runtime id resolver.
#[derive(Debug, Clone, Default)]
pub struct BlockRegistry {
    use_hashes: bool,
    learned: HashMap<u32, BlockState>,
    learned_rev: HashMap<BlockState, u32>,
}

impl BlockRegistry {
    /// `use_hashes` is StartGame's `UseBlockNetworkIDHashes`.
    pub fn new(use_hashes: bool) -> BlockRegistry {
        BlockRegistry {
            use_hashes,
            ..Default::default()
        }
    }

    pub fn uses_hashes(&self) -> bool {
        self.use_hashes
    }

    /// Record a runtime id -> state mapping observed in the stream (or a custom block).
    pub fn learn(&mut self, runtime_id: u32, state: BlockState) {
        self.learned_rev.insert(state.clone(), runtime_id);
        self.learned.insert(runtime_id, state);
    }

    /// Register a block defined by name and states NBT (e.g. custom blocks from StartGame) in
    /// hashed mode. Returns the runtime id it was registered under.
    pub fn learn_hashed(&mut self, name: &str, states: &Compound) -> u32 {
        let id = block_hash(name, states);
        self.learn(id, block_state_from_parts(name, Some(states)));
        id
    }

    /// Known state for a runtime id, if any.
    pub fn lookup(&self, runtime_id: u32) -> Option<BlockState> {
        if let Some(s) = self.learned.get(&runtime_id) {
            return Some(s.clone());
        }
        if self.use_hashes {
            if runtime_id == UNKNOWN_BLOCK_HASH {
                return Some(BlockState::new("minecraft:unknown"));
            }
            return vanilla().by_hash.get(&runtime_id).cloned();
        }
        None
    }

    /// State for a runtime id; `rid:<n>` when unknown.
    pub fn resolve(&self, runtime_id: u32) -> BlockState {
        self.lookup(runtime_id)
            .unwrap_or_else(|| unknown_state(runtime_id))
    }

    /// Runtime id to send for a state (e.g. the clicked block of a placement).
    pub fn runtime_id_of(&self, state: &BlockState) -> Option<u32> {
        if let Some(rest) = state.name.strip_prefix(UNKNOWN_PREFIX) {
            return rest.parse().ok();
        }
        if let Some(&id) = self.learned_rev.get(state) {
            return Some(id);
        }
        if !self.use_hashes {
            return None;
        }
        Some(
            vanilla()
                .by_state
                .get(state)
                .copied()
                .unwrap_or_else(|| block_state_hash(state)),
        )
    }
}

/// Placeholder state for an unresolved runtime id.
pub fn unknown_state(runtime_id: u32) -> BlockState {
    BlockState {
        name: format!("{UNKNOWN_PREFIX}{runtime_id}"),
        properties: BTreeMap::new(),
    }
}

/// Vertical extent of a dimension, in blocks (`min` inclusive, `max` exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DimensionRange {
    pub min: i32,
    pub max: i32,
}

impl DimensionRange {
    pub const OVERWORLD: DimensionRange = DimensionRange { min: -64, max: 320 };
    pub const NETHER: DimensionRange = DimensionRange { min: 0, max: 128 };
    pub const END: DimensionRange = DimensionRange { min: 0, max: 256 };

    /// Vanilla range for a Bedrock dimension id (unknown ids use the overworld range).
    pub fn for_dimension(id: i32) -> DimensionRange {
        match id {
            1 => DimensionRange::NETHER,
            2 => DimensionRange::END,
            _ => DimensionRange::OVERWORLD,
        }
    }

    /// Number of 16-block sub chunks.
    pub fn sub_chunks(&self) -> usize {
        ((self.max - self.min).max(0) / 16) as usize
    }

    /// Section y of the lowest sub chunk.
    pub fn min_section(&self) -> i32 {
        self.min >> 4
    }
}

/// How a `LevelChunk` carries its sub chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubChunkMode {
    /// `count` sub chunks are serialized in the payload (or in blobs when the cache is enabled).
    Inline { count: u32 },
    /// Sub chunks are requested with `SubChunkRequest` and arrive in `SubChunk` packets.
    Request { limit: Option<i32> },
}

impl SubChunkMode {
    /// From the packet's `SubChunkCount` and optional `SubChunkLimit` (protocol 2225), also
    /// accepting the legacy count sentinels -1 / -2.
    pub fn from_packet(count: u32, limit: Option<i32>) -> SubChunkMode {
        match (count, limit) {
            (_, Some(l)) => SubChunkMode::Request {
                limit: (l >= 0).then_some(l),
            },
            (u32::MAX, None) => SubChunkMode::Request { limit: None },
            (c, None) if c == u32::MAX - 1 => SubChunkMode::Request { limit: None },
            (c, None) => SubChunkMode::Inline { count: c },
        }
    }
}

/// Decoded `LevelChunk` payload.
#[derive(Debug, Clone, Default)]
pub struct LevelChunkData {
    /// `(section y, section)`, layer 0 only.
    pub sections: Vec<(i32, Section)>,
    /// Block entity compounds from the payload tail.
    pub block_entities: Vec<Compound>,
    /// Set when the biome/border/block entity trailer failed to decode (sections are still valid).
    pub trailer_error: Option<Error>,
}

/// Decoded serialized sub chunk (a `SubChunk` entry payload or a cache blob).
#[derive(Debug, Clone)]
pub struct SubChunkData {
    /// Absolute section y as written by version 9; `None` for versions 1 and 8.
    pub y: Option<i8>,
    pub section: Section,
    /// Block entities following the sub chunk (SubChunk entries carry them; blobs do not).
    pub block_entities: Vec<Compound>,
}

/// Decode a `LevelChunk` `RawPayload`.
pub fn decode_level_chunk(
    payload: &[u8],
    mode: SubChunkMode,
    cache_enabled: bool,
    range: DimensionRange,
    registry: &BlockRegistry,
) -> Result<LevelChunkData> {
    let mut r = Reader::new(payload);
    let mut out = LevelChunkData::default();
    let count = match mode {
        SubChunkMode::Inline { count } if !cache_enabled => count as usize,
        _ => 0,
    };
    if count > range.sub_chunks() {
        return invalid(format!(
            "sub chunk count {count} exceeds dimension's {}",
            range.sub_chunks()
        ));
    }
    for i in 0..count {
        let (y, section) = read_sub_chunk(&mut r, registry)?;
        let y = match y {
            Some(y) => y as i32,
            None => range.min_section() + i as i32,
        };
        out.sections.push((y, section));
    }
    let biomes = !cache_enabled;
    if let Err(e) = read_trailer(&mut r, biomes, range, &mut out.block_entities) {
        out.trailer_error = Some(e);
    }
    Ok(out)
}

fn read_trailer(
    r: &mut Reader<'_>,
    biomes: bool,
    range: DimensionRange,
    block_entities: &mut Vec<Compound>,
) -> Result<()> {
    if biomes && !r.is_empty() {
        for i in 0..range.sub_chunks() {
            if !skip_biome_storage(r)? && i == 0 {
                return invalid("first biome storage refers to a previous one");
            }
        }
    }
    if r.is_empty() {
        return Ok(());
    }
    let border = r.u8()? as usize;
    r.skip(border)?;
    while !r.is_empty() {
        block_entities.push(nbt::read_compound(r, nbt::Encoding::Network)?);
    }
    Ok(())
}

/// Decode a serialized sub chunk followed by optional block entity NBT.
pub fn decode_sub_chunk(data: &[u8], registry: &BlockRegistry) -> Result<SubChunkData> {
    let mut r = Reader::new(data);
    let (y, section) = read_sub_chunk(&mut r, registry)?;
    let mut block_entities = Vec::new();
    while !r.is_empty() {
        block_entities.push(nbt::read_compound(&mut r, nbt::Encoding::Network)?);
    }
    Ok(SubChunkData {
        y,
        section,
        block_entities,
    })
}

/// Read one serialized sub chunk; returns the v9 y and the layer 0 section.
pub fn read_sub_chunk(
    r: &mut Reader<'_>,
    registry: &BlockRegistry,
) -> Result<(Option<i8>, Section)> {
    let version = r.u8()?;
    let (layers, y) = match version {
        1 => (1usize, None),
        8 => (r.u8()? as usize, None),
        9 => {
            let n = r.u8()? as usize;
            (n, Some(r.i8()?))
        }
        v => return invalid(format!("unknown sub chunk version {v}")),
    };
    let mut section = None;
    for layer in 0..layers {
        let storage = read_block_storage(r)?;
        if layer == 0 {
            section = Some(storage.into_section(registry)?);
        }
    }
    Ok((
        y,
        section.unwrap_or_else(|| Section::filled(BlockState::air())),
    ))
}

enum Palette {
    Runtime(Vec<u32>),
    Persistent(Vec<BlockState>),
}

struct Storage {
    bits: u8,
    words: Vec<u32>,
    palette: Palette,
}

fn words_for(bits: u8) -> Result<usize> {
    match bits {
        0 => Ok(0),
        1 | 2 | 3 | 4 | 5 | 6 | 8 | 16 => {
            let per_word = 32 / bits as usize;
            Ok(4096_usize.div_ceil(per_word))
        }
        b => invalid(format!("invalid bits per block {b}")),
    }
}

fn read_words(r: &mut Reader<'_>, bits: u8) -> Result<Vec<u32>> {
    let n = words_for(bits)?;
    let raw = r.take(n * 4)?;
    Ok(raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect())
}

fn read_palette_len(r: &mut Reader<'_>, bits: u8) -> Result<usize> {
    if bits == 0 {
        return Ok(1);
    }
    let n = r.vari32()?;
    if n <= 0 {
        return invalid(format!("invalid palette length {n}"));
    }
    r.check_len(n as usize, 1)
}

fn read_block_storage(r: &mut Reader<'_>) -> Result<Storage> {
    let header = r.u8()?;
    let bits = header >> 1;
    let runtime = header & 1 == 1;
    let words = read_words(r, bits)?;
    let n = read_palette_len(r, bits)?;
    let palette = if runtime {
        let mut ids = Vec::with_capacity(n);
        for _ in 0..n {
            ids.push(r.vari32()? as u32);
        }
        Palette::Runtime(ids)
    } else {
        let mut states = Vec::with_capacity(n);
        for _ in 0..n {
            let c = nbt::read_compound(r, nbt::Encoding::Network)?;
            states.push(block_state_from_nbt(&c)?);
        }
        Palette::Persistent(states)
    };
    Ok(Storage {
        bits,
        words,
        palette,
    })
}

impl Storage {
    fn palette_len(&self) -> usize {
        match &self.palette {
            Palette::Runtime(v) => v.len(),
            Palette::Persistent(v) => v.len(),
        }
    }

    /// Palette index at Bedrock storage index `i` (x << 8 | z << 4 | y).
    fn at(&self, i: usize) -> usize {
        if self.bits == 0 {
            return 0;
        }
        let bits = self.bits as usize;
        let per_word = 32 / bits;
        let word = self.words[i / per_word];
        ((word >> ((i % per_word) * bits)) & ((1u32 << bits) - 1)) as usize
    }

    fn into_section(self, registry: &BlockRegistry) -> Result<Section> {
        let len = self.palette_len();
        let mut indices = vec![0u16; 4096];
        for x in 0..16usize {
            for z in 0..16usize {
                for y in 0..16usize {
                    let p = self.at((x << 8) | (z << 4) | y);
                    if p >= len {
                        return invalid(format!("palette index {p} out of range {len}"));
                    }
                    indices[Section::index(x as u8, y as u8, z as u8)] = p as u16;
                }
            }
        }
        let palette = match self.palette {
            Palette::Runtime(ids) => ids.into_iter().map(|id| registry.resolve(id)).collect(),
            Palette::Persistent(states) => states,
        };
        Ok(Section { palette, indices })
    }
}

/// Skip one biome storage; returns false for the "same as previous" marker.
fn skip_biome_storage(r: &mut Reader<'_>) -> Result<bool> {
    let header = r.u8()?;
    let bits = header >> 1;
    if bits == 0x7f {
        return Ok(false);
    }
    let n = words_for(bits)?;
    r.skip(n * 4)?;
    let len = read_palette_len(r, bits)?;
    for _ in 0..len {
        r.vari32()?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stone() -> BlockState {
        BlockState::new("minecraft:stone")
    }

    /// Pack Bedrock-order palette indices into words.
    fn pack(bits: u8, idx: impl Fn(usize, usize, usize) -> u32) -> Vec<u8> {
        let per_word = 32 / bits as usize;
        let mut words = vec![0u32; words_for(bits).unwrap()];
        for x in 0..16 {
            for z in 0..16 {
                for y in 0..16 {
                    let i = (x << 8) | (z << 4) | y;
                    words[i / per_word] |= idx(x, y, z) << ((i % per_word) * bits as usize);
                }
            }
        }
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn palette_entry(name: &str, states: Compound) -> Compound {
        Compound::new()
            .with("name", Value::String(name.into()))
            .with("states", Value::Compound(states))
            .with("version", Value::Int(18_168_865))
    }

    fn write_storage_runtime(w: &mut Writer, bits: u8, words: &[u8], ids: &[u32]) {
        w.u8(bits << 1 | 1);
        w.raw(words);
        if bits != 0 {
            w.vari32(ids.len() as i32);
        }
        ids.iter().for_each(|&id| w.vari32(id as i32));
    }

    fn write_storage_persistent(w: &mut Writer, bits: u8, words: &[u8], entries: &[Compound]) {
        w.u8(bits << 1);
        w.raw(words);
        if bits != 0 {
            w.vari32(entries.len() as i32);
        }
        entries
            .iter()
            .for_each(|c| nbt::write_compound(w, nbt::Encoding::Network, c));
    }

    fn air_hash() -> u32 {
        block_hash("minecraft:air", &Compound::new())
    }

    fn stone_hash() -> u32 {
        block_hash("minecraft:stone", &Compound::new())
    }

    #[test]
    fn known_hashes() {
        // Values observed in captured BDS UpdateBlock packets.
        assert_eq!(air_hash(), 3_690_217_760);
        assert_eq!(stone_hash(), 2_150_698_529);
        let water = Compound::new().with("liquid_depth", Value::Int(0));
        assert_eq!(block_hash("minecraft:water", &water), 1_211_861_802);
        let stairs = Compound::new()
            .with("weirdo_direction", Value::Int(0))
            .with("upside_down_bit", Value::Byte(0))
            .with("minecraft:corner", Value::String("none".into()));
        assert_eq!(block_hash("minecraft:oak_stairs", &stairs), 4_172_483_059);
        let log = Compound::new().with("pillar_axis", Value::String("y".into()));
        assert_eq!(block_hash("minecraft:oak_log", &log), 825_916_963);
        assert_eq!(
            block_hash("minecraft:unknown", &Compound::new()),
            UNKNOWN_BLOCK_HASH
        );
    }

    #[test]
    fn registry_resolves_vanilla_hashes() {
        assert!(vanilla_state_count() > 15_000, "{}", vanilla_state_count());
        assert!(vanilla_source().contains("bedrock-samples"));
        // No two enumerated states share a hash.
        assert_eq!(vanilla().by_hash.len(), vanilla().by_state.len());
        let reg = BlockRegistry::new(true);
        assert_eq!(reg.resolve(3_690_217_760), BlockState::air());
        assert_eq!(reg.resolve(2_150_698_529), stone());
        let stairs = BlockState::new("oak_stairs")
            .with("minecraft:corner", "none")
            .with("upside_down_bit", "false")
            .with("weirdo_direction", "0");
        assert_eq!(reg.resolve(4_172_483_059), stairs);
        assert_eq!(reg.runtime_id_of(&stairs), Some(4_172_483_059));
        let wheat = BlockState::new("wheat").with("growth", "7");
        assert_eq!(reg.resolve(1_670_228_562), wheat);
        assert_eq!(reg.runtime_id_of(&wheat), Some(1_670_228_562));
        let log = BlockState::new("oak_log").with("pillar_axis", "y");
        assert_eq!(reg.resolve(825_916_963), log);
        assert_eq!(reg.resolve(12345), unknown_state(12345));
        assert_eq!(reg.resolve(12345).name, "rid:12345");
        assert_eq!(reg.runtime_id_of(&unknown_state(7)), Some(7));
    }

    #[test]
    fn registry_without_hashes_learns() {
        let mut reg = BlockRegistry::new(false);
        assert_eq!(reg.resolve(3_690_217_760).name, "rid:3690217760");
        assert_eq!(reg.runtime_id_of(&stone()), None);
        reg.learn(1, stone());
        assert_eq!(reg.resolve(1), stone());
        assert_eq!(reg.runtime_id_of(&stone()), Some(1));
        let mut hashed = BlockRegistry::new(true);
        let id = hashed.learn_hashed("custom:thing", &Compound::new().with("lit", Value::Byte(1)));
        assert_eq!(
            hashed.resolve(id),
            BlockState::new("custom:thing").with("lit", "true")
        );
    }

    fn sub_chunk_v9(y: i8, persistent: bool) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(9);
        w.u8(2); // two layers: layer 1 must be skipped
        w.u8(y as u8);
        // Layer 0, 4 bits: palette [air, stone, oak_stairs, water]; index = (x + y + z) % 4.
        let words = pack(4, |x, y, z| ((x + y + z) % 4) as u32);
        let stairs_states = Compound::new()
            .with("minecraft:corner", Value::String("none".into()))
            .with("upside_down_bit", Value::Byte(0))
            .with("weirdo_direction", Value::Int(0));
        let water_states = Compound::new().with("liquid_depth", Value::Int(0));
        if persistent {
            write_storage_persistent(
                &mut w,
                4,
                &words,
                &[
                    palette_entry("minecraft:air", Compound::new()),
                    palette_entry("minecraft:stone", Compound::new()),
                    palette_entry("minecraft:oak_stairs", stairs_states),
                    palette_entry("minecraft:water", water_states),
                ],
            );
        } else {
            write_storage_runtime(
                &mut w,
                4,
                &words,
                &[air_hash(), stone_hash(), 4_172_483_059, 1_211_861_802],
            );
        }
        // Layer 1, 1 bit: air/water checkerboard on y.
        let words = pack(1, |_, y, _| (y % 2) as u32);
        if persistent {
            write_storage_persistent(
                &mut w,
                1,
                &words,
                &[
                    palette_entry("minecraft:air", Compound::new()),
                    palette_entry(
                        "minecraft:water",
                        Compound::new().with("liquid_depth", Value::Int(0)),
                    ),
                ],
            );
        } else {
            write_storage_runtime(&mut w, 1, &words, &[air_hash(), 1_211_861_802]);
        }
        w.into_inner()
    }

    fn check_v9_section(s: &Section) {
        let expect = [
            BlockState::air(),
            stone(),
            BlockState::new("oak_stairs")
                .with("minecraft:corner", "none")
                .with("upside_down_bit", "false")
                .with("weirdo_direction", "0"),
            BlockState::new("water").with("liquid_depth", "0"),
        ];
        for (x, y, z) in [(0, 0, 0), (1, 0, 0), (0, 2, 0), (3, 5, 7), (15, 15, 15)] {
            assert_eq!(
                s.get(x, y, z).unwrap(),
                &expect[(x as usize + y as usize + z as usize) % 4],
                "at {x},{y},{z}"
            );
        }
    }

    #[test]
    fn v9_runtime_and_persistent() {
        let reg = BlockRegistry::new(true);
        for persistent in [false, true] {
            let data = sub_chunk_v9(-3, persistent);
            let sc = decode_sub_chunk(&data, &reg).unwrap();
            assert_eq!(sc.y, Some(-3));
            check_v9_section(&sc.section);
            assert!(sc.block_entities.is_empty());
        }
    }

    #[test]
    fn one_bit_layer0_and_versions_1_8() {
        let reg = BlockRegistry::new(true);
        let words = pack(1, |x, _, _| (x == 5) as u32);
        for version in [1u8, 8] {
            let mut w = Writer::new();
            w.u8(version);
            if version == 8 {
                w.u8(1);
            }
            write_storage_runtime(&mut w, 1, &words, &[air_hash(), stone_hash()]);
            let sc = decode_sub_chunk(w.as_slice(), &reg).unwrap();
            assert_eq!(sc.y, None);
            assert_eq!(sc.section.get(5, 9, 3), Some(&stone()));
            assert_eq!(sc.section.get(4, 9, 3), Some(&BlockState::air()));
        }
        // Persistent 1-bit.
        let mut w = Writer::new();
        w.u8(9);
        w.u8(1);
        w.u8(4);
        write_storage_persistent(
            &mut w,
            1,
            &words,
            &[
                palette_entry("minecraft:air", Compound::new()),
                palette_entry("minecraft:stone", Compound::new()),
            ],
        );
        let sc = decode_sub_chunk(w.as_slice(), &reg).unwrap();
        assert_eq!(sc.section.get(5, 0, 15), Some(&stone()));
    }

    #[test]
    fn zero_bit_single_palette_and_odd_widths() {
        let reg = BlockRegistry::new(true);
        let mut w = Writer::new();
        w.u8(8);
        w.u8(1);
        write_storage_runtime(&mut w, 0, &[], &[stone_hash()]);
        let sc = decode_sub_chunk(w.as_slice(), &reg).unwrap();
        assert!(sc.section.indices.iter().all(|&i| i == 0));
        assert_eq!(sc.section.palette, vec![stone()]);

        // 3, 5, 6, 8 and 16 bits with padding.
        for bits in [2u8, 3, 5, 6, 8, 16] {
            let words = pack(bits, |x, y, z| ((x * 7 + y * 3 + z) % 3) as u32);
            let mut w = Writer::new();
            w.u8(8);
            w.u8(1);
            write_storage_runtime(&mut w, bits, &words, &[1, 2, 3]);
            let mut reg = BlockRegistry::new(false);
            reg.learn(2, stone());
            let sc = decode_sub_chunk(w.as_slice(), &reg).unwrap();
            for (x, y, z) in [(0u8, 0u8, 0u8), (1, 2, 3), (15, 14, 13), (9, 0, 4)] {
                let expect = match (x as usize * 7 + y as usize * 3 + z as usize) % 3 {
                    0 => unknown_state(1),
                    1 => stone(),
                    _ => unknown_state(3),
                };
                assert_eq!(sc.section.get(x, y, z), Some(&expect), "bits {bits}");
            }
        }
        // Invalid width.
        assert!(decode_sub_chunk(&[8, 1, 7 << 1 | 1], &reg).is_err());
        // Index beyond palette.
        let mut w = Writer::new();
        w.u8(1);
        write_storage_runtime(&mut w, 1, &pack(1, |_, _, _| 1), &[air_hash()]);
        assert!(decode_sub_chunk(w.as_slice(), &reg).is_err());
    }

    fn level_chunk_payload(sections: usize) -> Vec<u8> {
        let mut w = Writer::new();
        for i in 0..sections {
            let mut sc = sub_chunk_v9(-4 + i as i8, i % 2 == 1);
            w.buf.append(&mut sc);
        }
        // 24 biome storages: first a 2-bit palette, second a 0-bit, then copy markers.
        for i in 0..24 {
            match i {
                0 => {
                    w.u8(2 << 1 | 1);
                    w.raw(&pack(2, |x, _, _| (x % 3) as u32));
                    w.vari32(3);
                    w.vari32(1);
                    w.vari32(4);
                    w.vari32(7);
                }
                1 => {
                    w.u8(1);
                    w.vari32(1);
                }
                _ => w.u8(0xff),
            }
        }
        w.u8(1); // border blocks
        w.u8(0);
        let be = Compound::new()
            .with("id", Value::String("Chest".into()))
            .with("x", Value::Int(1));
        nbt::write_compound(&mut w, nbt::Encoding::Network, &be);
        nbt::write_compound(&mut w, nbt::Encoding::Network, &be);
        w.into_inner()
    }

    #[test]
    fn level_chunk_full_payload() {
        let reg = BlockRegistry::new(true);
        let payload = level_chunk_payload(3);
        let mode = SubChunkMode::from_packet(3, None);
        let d = decode_level_chunk(&payload, mode, false, DimensionRange::OVERWORLD, &reg).unwrap();
        assert_eq!(d.trailer_error, None);
        assert_eq!(d.sections.len(), 3);
        assert_eq!(
            d.sections.iter().map(|s| s.0).collect::<Vec<_>>(),
            vec![-4, -3, -2]
        );
        d.sections.iter().for_each(|(_, s)| check_v9_section(s));
        assert_eq!(d.block_entities.len(), 2);
        assert_eq!(
            d.block_entities[0].get("id").unwrap().as_str(),
            Some("Chest")
        );
    }

    #[test]
    fn level_chunk_modes() {
        let reg = BlockRegistry::new(true);
        assert_eq!(
            SubChunkMode::from_packet(u32::MAX, None),
            SubChunkMode::Request { limit: None }
        );
        assert_eq!(
            SubChunkMode::from_packet(0, Some(10)),
            SubChunkMode::Request { limit: Some(10) }
        );
        assert_eq!(
            SubChunkMode::from_packet(0, Some(-1)),
            SubChunkMode::Request { limit: None }
        );
        // Request mode: biomes + border only.
        let full = level_chunk_payload(0);
        let d = decode_level_chunk(
            &full,
            SubChunkMode::Request { limit: None },
            false,
            DimensionRange::OVERWORLD,
            &reg,
        )
        .unwrap();
        assert!(d.sections.is_empty());
        assert_eq!(d.trailer_error, None);
        assert_eq!(d.block_entities.len(), 2);
        // Cache mode: border + block entities only.
        let mut w = Writer::new();
        w.u8(0);
        nbt::write_compound(
            &mut w,
            nbt::Encoding::Network,
            &Compound::new().with("id", Value::String("Sign".into())),
        );
        let d = decode_level_chunk(
            w.as_slice(),
            SubChunkMode::Inline { count: 5 },
            true,
            DimensionRange::OVERWORLD,
            &reg,
        )
        .unwrap();
        assert!(d.sections.is_empty());
        assert_eq!(d.block_entities.len(), 1);
        // Too many sub chunks for the nether.
        assert!(
            decode_level_chunk(
                &[],
                SubChunkMode::Inline { count: 9 },
                false,
                DimensionRange::NETHER,
                &reg
            )
            .is_err()
        );
        // Empty request-mode payload is fine.
        let d = decode_level_chunk(
            &[],
            SubChunkMode::Request { limit: None },
            false,
            DimensionRange::END,
            &reg,
        )
        .unwrap();
        assert!(d.trailer_error.is_none());
    }

    #[test]
    fn truncation_never_panics() {
        let reg = BlockRegistry::new(true);
        let payload = level_chunk_payload(2);
        for cut in 0..payload.len() {
            let _ = decode_level_chunk(
                &payload[..cut],
                SubChunkMode::Inline { count: 2 },
                false,
                DimensionRange::OVERWORLD,
                &reg,
            );
        }
        let sc = sub_chunk_v9(0, true);
        for cut in 0..sc.len() {
            assert!(decode_sub_chunk(&sc[..cut], &reg).is_err(), "cut {cut}");
        }
        // Garbage bytes.
        let mut seed = 0x1234_5678u32;
        for _ in 0..200 {
            let data: Vec<u8> = (0..64)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    (seed >> 16) as u8
                })
                .collect();
            let _ = decode_sub_chunk(&data, &reg);
            let _ = decode_level_chunk(
                &data,
                SubChunkMode::Inline { count: 1 },
                false,
                DimensionRange::OVERWORLD,
                &reg,
            );
        }
    }
}
