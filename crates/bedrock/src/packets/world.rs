//! World packets: blocks, chunks, time, dimension.

use super::{Packet, ids, read_opt, read_vec, write_opt, write_vec};
use crate::codec::{BlockPos, Reader, Result, Vec3, Writer, invalid};

/// UpdateBlock flags.
pub mod block_update_flags {
    pub const NEIGHBOURS: u32 = 1;
    pub const NETWORK: u32 = 2;
    pub const NO_GRAPHICS: u32 = 4;
    pub const PRIORITY: u32 = 8;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UpdateBlock {
    /// Three varint32 in gophertunnel 1.63 (`BlockPos`); Mojang documents
    /// `NetworkBlockPosition` (unsigned y). They agree for y >= 0; gophertunnel is followed.
    pub position: BlockPos,
    pub new_block_runtime_id: u32,
    pub flags: u32,
    /// 0 = normal layer, 1 = liquid layer.
    pub layer: u32,
}

impl Packet for UpdateBlock {
    const ID: u32 = ids::UPDATE_BLOCK;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(UpdateBlock {
            position: r.block_pos()?,
            new_block_runtime_id: r.varu32()?,
            flags: r.varu32()?,
            layer: r.varu32()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.block_pos(self.position);
        w.varu32(self.new_block_runtime_id);
        w.varu32(self.flags);
        w.varu32(self.layer);
    }
}

/// LevelChunk (protocol 2225 layout).
///
/// Older protocols signalled sub-chunk request mode with `sub_chunk_count` sentinels
/// (`u32::MAX` = request all, `u32::MAX - 1` = request up to a limit that followed as a u16).
/// gophertunnel 1.63 instead caps `sub_chunk_count` at 64 and carries an optional
/// `sub_chunk_limit` (`-1` = no limit). We follow gophertunnel: request mode is
/// `sub_chunk_limit.is_some()` (see [`LevelChunk::request_mode`]); the sentinel values are
/// rejected like gophertunnel does (count > 64).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LevelChunk {
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub dimension: i32,
    pub sub_chunk_count: u32,
    pub sub_chunk_limit: Option<i32>,
    pub cache_enabled: bool,
    /// With the blob cache: sub-chunk hashes then the biome hash.
    pub blob_hashes: Vec<u64>,
    /// Sub-chunks, biomes, border blocks and block entities (cache disabled), or border blocks and
    /// block entities only (cache enabled). Decoded by [`crate::chunk`].
    pub raw_payload: Vec<u8>,
    pub client_biome_update: bool,
}

impl LevelChunk {
    pub const MAX_SUB_CHUNKS: u32 = 64;

    /// Sub-chunks are requested separately with SubChunkRequest (gophertunnel semantics, see the
    /// type docs; not confirmed against a live 1.26.60 server).
    pub fn request_mode(&self) -> bool {
        self.sub_chunk_limit.is_some()
    }

    /// The highest sub-chunk the client will request in request mode, if limited.
    pub fn highest_sub_chunk(&self) -> Option<i32> {
        self.sub_chunk_limit.filter(|l| *l >= 0)
    }
}

impl Packet for LevelChunk {
    const ID: u32 = ids::LEVEL_CHUNK;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let chunk_x = r.vari32()?;
        let chunk_z = r.vari32()?;
        let dimension = r.vari32()?;
        let sub_chunk_count = r.varu32()?;
        if sub_chunk_count > Self::MAX_SUB_CHUNKS {
            return invalid(format!("level chunk sub-chunk count {sub_chunk_count}"));
        }
        Ok(LevelChunk {
            chunk_x,
            chunk_z,
            dimension,
            sub_chunk_count,
            sub_chunk_limit: read_opt(r, |r| r.vari32())?,
            cache_enabled: r.bool()?,
            blob_hashes: read_vec(r, 8, |r| r.u64())?,
            raw_payload: r.bytes()?.to_vec(),
            client_biome_update: r.bool()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.vari32(self.chunk_x);
        w.vari32(self.chunk_z);
        w.vari32(self.dimension);
        w.varu32(self.sub_chunk_count);
        write_opt(w, &self.sub_chunk_limit, |w, v| w.vari32(*v));
        w.bool(self.cache_enabled);
        write_vec(w, &self.blob_hashes, |w, h| w.u64(*h));
        w.bytes(&self.raw_payload);
        w.bool(self.client_biome_update);
    }
}

/// SubChunk entry results.
pub mod sub_chunk_result {
    pub const UNDEFINED: u8 = 0;
    pub const SUCCESS: u8 = 1;
    pub const CHUNK_NOT_FOUND: u8 = 2;
    pub const INVALID_DIMENSION: u8 = 3;
    pub const PLAYER_NOT_FOUND: u8 = 4;
    pub const INDEX_OUT_OF_BOUNDS: u8 = 5;
    pub const SUCCESS_ALL_AIR: u8 = 6;
}

/// Height map type values.
pub mod height_map_type {
    pub const NONE: u8 = 0;
    pub const HAS_DATA: u8 = 1;
    pub const TOO_HIGH: u8 = 2;
    pub const TOO_LOW: u8 = 3;
    pub const ALL_COPIED: u8 = 4;
}

/// 16x16 heights relative to the sub-chunk, `[z][x]`. Each row is prefixed on the wire with a
/// varuint32 that must be 16.
pub type HeightMap = [[i8; 16]; 16];

fn read_height_map(r: &mut Reader<'_>) -> Result<HeightMap> {
    let mut m = [[0i8; 16]; 16];
    for row in m.iter_mut() {
        let n = r.varu32()?;
        if n != 16 {
            return invalid(format!("height map row of {n}"));
        }
        for v in row.iter_mut() {
            *v = r.i8()?;
        }
    }
    Ok(m)
}

fn write_height_map(w: &mut Writer, m: &HeightMap) {
    for row in m {
        w.varu32(16);
        for v in row {
            w.i8(*v);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubChunkEntry {
    /// Offset from the packet's center position, in sub-chunks.
    pub offset: [i8; 3],
    pub result: u8,
    /// Serialized sub-chunk (decoded by [`crate::chunk`]).
    pub raw_payload: Option<Vec<u8>>,
    pub height_map_type: u8,
    pub height_map: Option<HeightMap>,
    pub render_height_map_type: u8,
    pub render_height_map: Option<HeightMap>,
    pub blob_hash: Option<u64>,
}

impl SubChunkEntry {
    fn read(r: &mut Reader<'_>) -> Result<SubChunkEntry> {
        Ok(SubChunkEntry {
            offset: [r.i8()?, r.i8()?, r.i8()?],
            result: r.u8()?,
            raw_payload: read_opt(r, |r| Ok(r.bytes()?.to_vec()))?,
            height_map_type: r.u8()?,
            height_map: read_opt(r, read_height_map)?,
            render_height_map_type: r.u8()?,
            render_height_map: read_opt(r, read_height_map)?,
            blob_hash: read_opt(r, |r| r.u64())?,
        })
    }

    fn encode(&self, w: &mut Writer) {
        for o in self.offset {
            w.i8(o);
        }
        w.u8(self.result);
        write_opt(w, &self.raw_payload, |w, p| w.bytes(p));
        w.u8(self.height_map_type);
        write_opt(w, &self.height_map, write_height_map);
        w.u8(self.render_height_map_type);
        write_opt(w, &self.render_height_map, write_height_map);
        write_opt(w, &self.blob_hash, |w, h| w.u64(*h));
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubChunk {
    pub cache_enabled: bool,
    pub dimension: i32,
    /// Center sub-chunk position (three LE int32): chunk x, sub-chunk y index, chunk z.
    pub position: [i32; 3],
    pub entries: Vec<SubChunkEntry>,
}

impl Packet for SubChunk {
    const ID: u32 = ids::SUB_CHUNK;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SubChunk {
            cache_enabled: r.bool()?,
            dimension: r.vari32()?,
            position: [r.i32()?, r.i32()?, r.i32()?],
            entries: read_vec(r, 8, SubChunkEntry::read)?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.bool(self.cache_enabled);
        w.vari32(self.dimension);
        for p in self.position {
            w.i32(p);
        }
        write_vec(w, &self.entries, |w, e| e.encode(w));
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubChunkRequest {
    pub dimension: i32,
    pub offsets: Vec<[i8; 3]>,
    /// Center (three LE int32). Note: written after the offsets in protocol 2225.
    pub position: [i32; 3],
}

impl Packet for SubChunkRequest {
    const ID: u32 = ids::SUB_CHUNK_REQUEST;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SubChunkRequest {
            dimension: r.vari32()?,
            offsets: read_vec(r, 3, |r| Ok([r.i8()?, r.i8()?, r.i8()?]))?,
            position: [r.i32()?, r.i32()?, r.i32()?],
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.vari32(self.dimension);
        write_vec(w, &self.offsets, |w, o| o.iter().for_each(|v| w.i8(*v)));
        for p in self.position {
            w.i32(p);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SetTime {
    pub time: i32,
}

impl Packet for SetTime {
    const ID: u32 = ids::SET_TIME;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SetTime { time: r.vari32()? })
    }
    fn encode(&self, w: &mut Writer) {
        w.vari32(self.time);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChangeDimension {
    pub dimension: i32,
    pub position: Vec3,
    pub respawn: bool,
    pub loading_screen_id: Option<u32>,
}

impl Packet for ChangeDimension {
    const ID: u32 = ids::CHANGE_DIMENSION;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ChangeDimension {
            dimension: r.vari32()?,
            position: r.vec3()?,
            respawn: r.bool()?,
            loading_screen_id: read_opt(r, |r| r.u32())?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.vari32(self.dimension);
        w.vec3(self.position);
        w.bool(self.respawn);
        write_opt(w, &self.loading_screen_id, |w, v| w.u32(*v));
    }
}

/// Respawn states.
pub mod respawn_state {
    pub const SEARCHING_FOR_SPAWN: u8 = 0;
    pub const READY_TO_SPAWN: u8 = 1;
    pub const CLIENT_READY_TO_SPAWN: u8 = 2;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Respawn {
    pub position: Vec3,
    pub state: u8,
    pub entity_runtime_id: u64,
}

impl Packet for Respawn {
    const ID: u32 = ids::RESPAWN;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Respawn {
            position: r.vec3()?,
            state: r.u8()?,
            entity_runtime_id: r.varu64()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.vec3(self.position);
        w.u8(self.state);
        w.varu64(self.entity_runtime_id);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{fuzz, round_trip};
    use super::*;

    #[test]
    fn round_trips() {
        round_trip(&UpdateBlock {
            position: BlockPos::new(-10, -60, 300),
            new_block_runtime_id: 0xdead_beef,
            flags: block_update_flags::NETWORK | block_update_flags::NEIGHBOURS,
            layer: 0,
        });
        round_trip(&LevelChunk {
            chunk_x: -3,
            chunk_z: 7,
            dimension: 0,
            sub_chunk_count: 24,
            sub_chunk_limit: None,
            cache_enabled: false,
            blob_hashes: vec![],
            raw_payload: vec![9, 1, 0, 0],
            client_biome_update: false,
        });
        round_trip(&LevelChunk {
            sub_chunk_count: 0,
            sub_chunk_limit: Some(-1),
            cache_enabled: true,
            blob_hashes: vec![1, u64::MAX],
            ..LevelChunk::default()
        });
        let mut hm = [[0i8; 16]; 16];
        hm[3][4] = 15;
        round_trip(&SubChunk {
            cache_enabled: false,
            dimension: 1,
            position: [4, -4, -9],
            entries: vec![
                SubChunkEntry {
                    offset: [0, 1, -1],
                    result: sub_chunk_result::SUCCESS,
                    raw_payload: Some(vec![9, 0, 0]),
                    height_map_type: height_map_type::HAS_DATA,
                    height_map: Some(hm),
                    render_height_map_type: height_map_type::NONE,
                    render_height_map: None,
                    blob_hash: None,
                },
                SubChunkEntry {
                    result: sub_chunk_result::SUCCESS_ALL_AIR,
                    blob_hash: Some(42),
                    ..SubChunkEntry::default()
                },
            ],
        });
        round_trip(&SubChunkRequest {
            dimension: 0,
            offsets: vec![[0, 0, 0], [1, -4, 1]],
            position: [1, 2, 3],
        });
        round_trip(&SetTime { time: 6000 });
        round_trip(&ChangeDimension {
            dimension: 1,
            position: Vec3::new(1.0, 70.0, -3.5),
            respawn: false,
            loading_screen_id: Some(5),
        });
        round_trip(&Respawn {
            position: Vec3::new(0.5, 64.0, 0.5),
            state: respawn_state::READY_TO_SPAWN,
            entity_runtime_id: 1,
        });
    }

    #[test]
    fn rejects_old_sentinels() {
        let mut w = Writer::new();
        w.vari32(0);
        w.vari32(0);
        w.vari32(0);
        w.varu32(u32::MAX);
        assert!(LevelChunk::decode(w.as_slice()).is_err());
        fuzz::<LevelChunk>(11);
        fuzz::<SubChunk>(12);
        fuzz::<SubChunkRequest>(13);
    }
}
