//! Chunk section decoding: `level_chunk_with_light` data -> [`mccore::world::Section`]s, plus
//! block updates.
//!
//! Section layout (26.3): `i16 non-air block count | i16 fluid count | block states | biomes`,
//! sections bottom to top, `height / 16` of them (from the dimension type). A paletted container
//! is `u8 bits per entry | palette | packed longs`; the long count is not sent and follows from
//! the bits and entry count. Bits per entry, as the 26.3 client interprets them:
//!
//! | container | 0 | indirect | direct |
//! |---|---|---|---|
//! | block states (4096) | single value | 1-4 stored as 4 bits, 5-8 as sent | >= 9 as sent |
//! | biomes (64) | single value | 1-3 | >= 4 as sent |
//!
//! Entries are packed least significant bits first, no entry spans two longs.
//!
//! From 26.4 (protocol 779) a section carries one biome per block instead of one per 4x4x4
//! cell: 4096 entries, indirect for 1-8 bits as sent, direct from 9 (`Strategy.createForBiomes`
//! in the 26.4.1 jar, and normal-terrain chunks of a 26.4.1 server, which decode to the last
//! byte this way). Flat worlds only have single-valued biome containers, which look the same
//! in both layouts.

use crate::codec::{Error, Reader, Result, Writer};
use crate::packets::config::DimensionType;
use crate::packets::play::{BlockUpdate, LevelChunkWithLight, SectionBlocksUpdate};
use crate::registry::BlockRegistry;
use crate::version::Version;
use mccore::world::Section;
use mccore::{BlockPos, BlockState, Dimension, World};

const BLOCK_ENTRIES: usize = 4096;
const BIOME_ENTRIES: usize = 64;

/// Which global palette a container indexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    BlockStates,
    /// Biomes per 4x4x4 cell (before protocol 779).
    Biomes,
    /// Biomes per block (protocol 779 and later).
    BlockBiomes,
}

impl ContainerKind {
    /// The biome container of a chunk section in `v`.
    pub fn biomes_of(v: &Version) -> ContainerKind {
        if v.since(779) {
            ContainerKind::BlockBiomes
        } else {
            ContainerKind::Biomes
        }
    }

    fn entries(self) -> usize {
        match self {
            ContainerKind::BlockStates | ContainerKind::BlockBiomes => BLOCK_ENTRIES,
            ContainerKind::Biomes => BIOME_ENTRIES,
        }
    }

    /// Storage bits for an indirect palette, or `None` if `bits` selects the direct palette.
    fn indirect_bits(self, bits: u8) -> Option<u8> {
        match (self, bits) {
            (ContainerKind::BlockStates, 1..=4) => Some(4),
            (ContainerKind::BlockStates, 5..=8) => Some(bits),
            (ContainerKind::Biomes, 1..=3) => Some(bits),
            (ContainerKind::BlockBiomes, 1..=8) => Some(bits),
            _ => None,
        }
    }
}

/// A decoded paletted container: global ids and per-entry palette indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PalettedIds {
    /// Global ids (block state ids or biome ids).
    pub palette: Vec<u32>,
    /// One index into `palette` per entry (x fastest, then z, then y).
    pub indices: Vec<u16>,
}

impl PalettedIds {
    /// A container holding one value everywhere.
    pub fn single(id: u32, entries: usize) -> PalettedIds {
        PalettedIds {
            palette: vec![id],
            indices: vec![0; entries],
        }
    }

    /// Global id at entry `i`.
    pub fn get(&self, i: usize) -> Option<u32> {
        self.palette.get(*self.indices.get(i)? as usize).copied()
    }
}

fn longs_for(entries: usize, bits: u8) -> usize {
    let per_long = 64 / bits as usize;
    entries.div_ceil(per_long)
}

fn unpack(r: &mut Reader<'_>, entries: usize, bits: u8) -> Result<Vec<u32>> {
    let n = longs_for(entries, bits);
    if n * 8 > r.remaining() {
        return Err(Error::Eof {
            needed: n * 8,
            remaining: r.remaining(),
        });
    }
    let per_long = 64 / bits as usize;
    let mask = if bits >= 32 {
        u32::MAX as u64
    } else {
        (1u64 << bits) - 1
    };
    let mut out = Vec::with_capacity(entries);
    for _ in 0..n {
        let mut word = r.u64()?;
        for _ in 0..per_long {
            if out.len() == entries {
                break;
            }
            out.push((word & mask) as u32);
            word >>= bits;
        }
    }
    Ok(out)
}

fn pack(w: &mut Writer, values: &[u32], bits: u8) {
    let per_long = 64 / bits as usize;
    for chunk in values.chunks(per_long) {
        let mut word = 0u64;
        for (i, v) in chunk.iter().enumerate() {
            word |= (*v as u64) << (i * bits as usize);
        }
        w.u64(word);
    }
}

/// Read one paletted container.
pub fn read_container(r: &mut Reader<'_>, kind: ContainerKind) -> Result<PalettedIds> {
    let entries = kind.entries();
    let bits = r.u8()?;
    if bits == 0 {
        let v = r.varint()?;
        return Ok(PalettedIds::single(v as u32, entries));
    }
    if bits > 32 {
        return Err(Error::Invalid(format!("bits per entry {bits}")));
    }
    if let Some(storage) = kind.indirect_bits(bits) {
        let palette: Vec<u32> = r.array_of(entries, |r| r.varint().map(|v| v as u32))?;
        let raw = unpack(r, entries, storage)?;
        let mut indices = Vec::with_capacity(entries);
        for v in raw {
            if v as usize >= palette.len() {
                return Err(Error::Invalid(format!(
                    "palette index {v} out of {} entries",
                    palette.len()
                )));
            }
            indices.push(v as u16);
        }
        return Ok(PalettedIds { palette, indices });
    }
    // Direct: entries are global ids. Build a local palette of the distinct values.
    let raw = unpack(r, entries, bits)?;
    let mut palette: Vec<u32> = Vec::new();
    let mut indices = Vec::with_capacity(entries);
    let mut last: Option<(u32, u16)> = None;
    for v in raw {
        let idx = match last {
            Some((lv, li)) if lv == v => li,
            _ => match palette.iter().position(|p| *p == v) {
                Some(i) => i as u16,
                None => {
                    palette.push(v);
                    (palette.len() - 1) as u16
                }
            },
        };
        last = Some((v, idx));
        indices.push(idx);
    }
    Ok(PalettedIds { palette, indices })
}

/// Encode a paletted container with the given bits per entry (0 single, indirect, or direct).
/// Used for tests and tooling; the relay never re-encodes chunks.
pub fn write_container(w: &mut Writer, kind: ContainerKind, bits: u8, ids: &PalettedIds) {
    w.u8(bits);
    if bits == 0 {
        w.varint(ids.palette.first().copied().unwrap_or(0) as i32);
        return;
    }
    match kind.indirect_bits(bits) {
        Some(storage) => {
            w.array_of(&ids.palette, |w, v| {
                w.varint(*v as i32);
            });
            let values: Vec<u32> = ids.indices.iter().map(|i| *i as u32).collect();
            pack(w, &values, storage);
        }
        None => {
            let values: Vec<u32> = (0..ids.indices.len())
                .map(|i| ids.get(i).unwrap_or(0))
                .collect();
            pack(w, &values, bits);
        }
    }
}

/// A chunk section as sent, with global state ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSection {
    /// Section y (block y >> 4).
    pub section_y: i32,
    pub block_count: i16,
    pub fluid_count: i16,
    pub states: PalettedIds,
}

/// Decode the sections of a chunk's data array; `biomes` is the version's biome container
/// ([`ContainerKind::biomes_of`]), whose contents are skipped.
pub fn decode_raw_sections(
    data: &[u8],
    dimension: &DimensionType,
    biomes: ContainerKind,
) -> Result<Vec<RawSection>> {
    let mut r = Reader::new(data);
    let count = dimension.section_count();
    let min = dimension.min_section_y();
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let block_count = r.i16()?;
        let fluid_count = r.i16()?;
        let states = read_container(&mut r, ContainerKind::BlockStates)?;
        read_container(&mut r, biomes)?;
        out.push(RawSection {
            section_y: min + i as i32,
            block_count,
            fluid_count,
            states,
        });
    }
    // Vanilla sometimes over-allocates the data array (MC-131684); trailing bytes are ignored.
    Ok(out)
}

/// Map a container's global ids to block states of `reg`.
pub fn to_section(reg: &BlockRegistry, states: &PalettedIds) -> Section {
    let mut palette: Vec<BlockState> = Vec::with_capacity(states.palette.len());
    let mut remap: Vec<u16> = Vec::with_capacity(states.palette.len());
    for id in &states.palette {
        let block = reg.state_or_unknown(*id);
        let idx = match palette.iter().position(|b| *b == block) {
            Some(i) => i,
            None => {
                palette.push(block);
                palette.len() - 1
            }
        };
        remap.push(idx as u16);
    }
    Section {
        palette,
        indices: states.indices.iter().map(|i| remap[*i as usize]).collect(),
    }
}

/// Decode a chunk's sections, as `v` lays them out, into `(section_y, Section)` pairs.
pub fn decode_sections(
    v: &'static Version,
    data: &[u8],
    dimension: &DimensionType,
) -> Result<Vec<(i32, Section)>> {
    Ok(
        decode_raw_sections(data, dimension, ContainerKind::biomes_of(v))?
            .into_iter()
            .map(|s| (s.section_y, to_section(v.blocks(), &s.states)))
            .collect(),
    )
}

/// Store a chunk packet in the world. Returns the number of sections stored.
pub fn apply_chunk(
    world: &World,
    v: &'static Version,
    dimension: &Dimension,
    dimension_type: &DimensionType,
    chunk: &LevelChunkWithLight,
) -> Result<usize> {
    let sections = decode_sections(v, &chunk.data, dimension_type)?;
    let n = sections.len();
    for (sy, section) in sections {
        world.set_section(dimension, chunk.chunk_x, chunk.chunk_z, sy, section);
    }
    Ok(n)
}

/// A block update as (position, state).
pub fn block_update(reg: &BlockRegistry, p: &BlockUpdate) -> (BlockPos, BlockState) {
    (p.pos, reg.state_or_unknown(p.state_id as u32))
}

/// A section update as (position, state) pairs.
pub fn section_updates(
    reg: &BlockRegistry,
    p: &SectionBlocksUpdate,
) -> Vec<(BlockPos, BlockState)> {
    p.blocks()
        .map(|(pos, id)| (pos, reg.state_or_unknown(id as u32)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::Packet;

    fn reg() -> &'static BlockRegistry {
        crate::version::oldest().blocks()
    }

    fn overworld() -> DimensionType {
        DimensionType::vanilla("minecraft:overworld").unwrap()
    }

    fn id(s: &str) -> u32 {
        reg()
            .state_id_with_defaults(&BlockState::parse(s).unwrap())
            .unwrap()
    }

    fn section_bytes(w: &mut Writer, block_bits: u8, states: &PalettedIds, biome_bits: u8) {
        let non_air = (0..BLOCK_ENTRIES)
            .filter(|i| states.get(*i) != Some(0))
            .count();
        w.i16(non_air as i16).i16(0);
        write_container(w, ContainerKind::BlockStates, block_bits, states);
        let biomes = match biome_bits {
            0 => PalettedIds::single(3, BIOME_ENTRIES),
            _ => PalettedIds {
                palette: vec![1, 40, 2],
                indices: (0..BIOME_ENTRIES).map(|i| (i % 3) as u16).collect(),
            },
        };
        write_container(w, ContainerKind::Biomes, biome_bits, &biomes);
    }

    /// 779: one biome per block. Indirect up to 8 bits as sent, direct above; the old layout
    /// misreads the same bytes.
    #[test]
    fn biomes_per_block_in_779() {
        let v = crate::version::by_protocol(779).unwrap();
        assert_eq!(ContainerKind::biomes_of(v), ContainerKind::BlockBiomes);
        assert_eq!(
            ContainerKind::biomes_of(crate::version::oldest()),
            ContainerKind::Biomes
        );
        let stone = v
            .blocks()
            .state_id_with_defaults(&BlockState::new("stone"))
            .unwrap();
        let mut w = Writer::new();
        // Biome bits per section: single, the smallest indirect, the largest indirect, direct.
        for (i, bits) in [0u8, 1, 2, 5, 8, 9].into_iter().enumerate() {
            w.i16(4096).i16(0);
            write_container(
                &mut w,
                ContainerKind::BlockStates,
                0,
                &PalettedIds::single(stone + i as u32, BLOCK_ENTRIES),
            );
            let distinct = match bits {
                0 => 1,
                9 => 60,
                b => 1usize << b,
            };
            let biomes = PalettedIds {
                palette: (0..distinct as u32).collect(),
                indices: (0..BLOCK_ENTRIES).map(|i| (i % distinct) as u16).collect(),
            };
            let before = w.len();
            write_container(&mut w, ContainerKind::BlockBiomes, bits, &biomes);
            // 4096 entries: 64 / bits entries per long.
            let longs = match bits {
                0 => 0,
                b => 4096usize.div_ceil(64 / b as usize),
            };
            let palette = match bits {
                0 => 1,
                9 => 0,
                // Length prefix and one byte per id below 128, two from there on.
                _ => varint_len_of(distinct) + distinct.min(128) + distinct.saturating_sub(128) * 2,
            };
            assert_eq!(w.len() - before, 1 + palette + longs * 8, "bits {bits}");
        }
        let data = w.into_inner();
        let dt = DimensionType {
            name: "test:six".into(),
            min_y: 0,
            height: 96,
        };
        let sections = decode_sections(v, &data, &dt).unwrap();
        assert_eq!(sections.len(), 6);
        for (i, (sy, s)) in sections.iter().enumerate() {
            assert_eq!(*sy, i as i32);
            assert_eq!(s.palette.len(), 1, "section {i} is one block state");
        }
        assert_eq!(sections[0].1.palette[0].name, "minecraft:stone");
        assert!(decode_raw_sections(&data, &dt, ContainerKind::Biomes).is_err());
    }

    fn varint_len_of(n: usize) -> usize {
        crate::codec::varint_len(n as i32)
    }

    #[test]
    fn single_indirect_and_direct_palettes() {
        let stone = id("stone");
        let dirt = id("dirt");
        let stairs = id("oak_stairs[facing=east,half=top]");
        let last = reg().state_count() - 1;

        // Section 0: single-valued stone. Section 1: indirect (4 bits) checkerboard of air,
        // dirt and stairs. Section 2: direct 16-bit with many distinct states. Rest: air.
        let indirect = PalettedIds {
            palette: vec![0, dirt, stairs],
            indices: (0..BLOCK_ENTRIES).map(|i| (i % 3) as u16).collect(),
        };
        let direct_ids: Vec<u32> = (0..BLOCK_ENTRIES as u32)
            .map(|i| if i == 4095 { last } else { i % 300 })
            .collect();
        let mut palette: Vec<u32> = Vec::new();
        let indices: Vec<u16> = direct_ids
            .iter()
            .map(|v| match palette.iter().position(|p| p == v) {
                Some(i) => i as u16,
                None => {
                    palette.push(*v);
                    (palette.len() - 1) as u16
                }
            })
            .collect();
        let direct = PalettedIds { palette, indices };

        let mut w = Writer::new();
        section_bytes(&mut w, 0, &PalettedIds::single(stone, BLOCK_ENTRIES), 0);
        section_bytes(&mut w, 4, &indirect, 2);
        section_bytes(&mut w, 16, &direct, 7);
        for _ in 3..24 {
            section_bytes(&mut w, 0, &PalettedIds::single(0, BLOCK_ENTRIES), 0);
        }
        w.bytes(&[0, 0, 0]); // over-allocated tail is tolerated
        let data = w.into_inner();

        let raw = decode_raw_sections(&data, &overworld(), ContainerKind::Biomes).unwrap();
        assert_eq!(raw.len(), 24);
        assert_eq!(raw[0].section_y, -4);
        assert_eq!(raw[23].section_y, 19);
        assert_eq!(raw[0].block_count, 4096);
        assert_eq!(raw[1].states, indirect);
        assert_eq!(raw[2].states, direct);

        let sections = decode_sections(crate::version::oldest(), &data, &overworld()).unwrap();
        let (sy, s0) = &sections[0];
        assert_eq!(*sy, -4);
        assert_eq!(s0.get(5, 5, 5), Some(&BlockState::new("stone")));
        let s1 = &sections[1].1;
        assert_eq!(s1.get(0, 0, 0), Some(&BlockState::air()));
        assert_eq!(s1.get(1, 0, 0), Some(&BlockState::new("dirt")));
        let st = s1.get(2, 0, 0).unwrap();
        assert_eq!(st.name, "minecraft:oak_stairs");
        assert_eq!(st.properties["facing"], "east");
        assert_eq!(st.properties["half"], "top");
        let s2 = &sections[2].1;
        assert_eq!(s2.get(15, 15, 15), reg().state(last).as_ref());
        assert_eq!(s2.get(1, 0, 0), reg().state(1).as_ref());

        // Into the world through a chunk packet.
        let world = World::new();
        let pkt = LevelChunkWithLight {
            chunk_x: 2,
            chunk_z: -1,
            heightmaps: vec![],
            data,
            block_entities: vec![],
            light: Default::default(),
        };
        let pkt = LevelChunkWithLight::decode(&pkt.encode()).unwrap();
        assert_eq!(
            apply_chunk(
                &world,
                crate::version::oldest(),
                &Dimension::Overworld,
                &overworld(),
                &pkt
            )
            .unwrap(),
            24
        );
        assert_eq!(
            world.block_at(&Dimension::Overworld, BlockPos::new(33, -64, -16)),
            Some(BlockState::new("stone"))
        );
        assert_eq!(
            world.block_at(&Dimension::Overworld, BlockPos::new(33, -48, -16)),
            Some(BlockState::new("dirt"))
        );
    }

    #[test]
    fn nether_height_and_errors() {
        let nether = DimensionType::vanilla("minecraft:the_nether").unwrap();
        let mut w = Writer::new();
        for _ in 0..16 {
            section_bytes(&mut w, 0, &PalettedIds::single(1, BLOCK_ENTRIES), 0);
        }
        let data = w.into_inner();
        let s = decode_raw_sections(&data, &nether, ContainerKind::Biomes).unwrap();
        assert_eq!(s.len(), 16);
        assert_eq!(s[0].section_y, 0);
        // Too few sections for the overworld.
        assert!(decode_raw_sections(&data, &overworld(), ContainerKind::Biomes).is_err());
        // Palette index out of range.
        let mut w = Writer::new();
        w.i16(1).i16(0).u8(4).length(1).varint(1);
        for _ in 0..256 {
            w.u64(u64::MAX);
        }
        assert!(read_container(&mut Reader::new(&w.buf[4..]), ContainerKind::BlockStates).is_err());
        // Truncations never panic.
        for cut in 0..data.len() {
            let _ = decode_raw_sections(&data[..cut], &nether, ContainerKind::Biomes);
        }
    }

    #[test]
    fn small_indirect_bits_use_four_bit_storage() {
        // bits=2 for block states is stored as 4 bits per entry (256 longs).
        let ids = PalettedIds {
            palette: vec![0, 1],
            indices: (0..BLOCK_ENTRIES).map(|i| (i & 1) as u16).collect(),
        };
        let mut w = Writer::new();
        write_container(&mut w, ContainerKind::BlockStates, 2, &ids);
        assert_eq!(w.len(), 1 + 1 + 2 + 256 * 8);
        let mut r = Reader::new(&w.buf);
        assert_eq!(
            read_container(&mut r, ContainerKind::BlockStates).unwrap(),
            ids
        );
        r.finish().unwrap();
        // 5 bits: 12 entries per long, 342 longs.
        let mut w = Writer::new();
        write_container(&mut w, ContainerKind::BlockStates, 5, &ids);
        assert_eq!(w.len(), 1 + 1 + 2 + 342 * 8);
    }

    #[test]
    fn block_updates() {
        let p = BlockUpdate {
            pos: BlockPos::new(1, 2, 3),
            state_id: id("oak_log[axis=z]") as i32,
        };
        let (pos, state) = block_update(reg(), &p);
        assert_eq!(pos, BlockPos::new(1, 2, 3));
        assert_eq!(state.to_string(), "minecraft:oak_log[axis=z]");
        let p = SectionBlocksUpdate {
            section_x: 0,
            section_y: 4,
            section_z: 0,
            changes: vec![crate::packets::play::SectionBlockChange {
                local_x: 1,
                local_y: 2,
                local_z: 3,
                state_id: 1,
            }],
        };
        assert_eq!(
            section_updates(reg(), &p),
            vec![(BlockPos::new(1, 66, 3), BlockState::new("stone"))]
        );
        let unknown = BlockUpdate {
            pos: BlockPos::new(0, 0, 0),
            state_id: 9_999_999,
        };
        assert_eq!(block_update(reg(), &unknown).1.name, "minecraft:unknown");
    }
}
