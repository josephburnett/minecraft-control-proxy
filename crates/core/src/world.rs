//! Block world filled from the stream. Paletted 16x16x16 sections keyed by dimension and chunk.
//!
//! Implemented by the core agent; the public API below is the contract used by backends and tools.

use crate::types::*;
use std::collections::HashMap;
use std::sync::Mutex;

/// One 16x16x16 section: a palette and 4096 palette indices (y, z, x order: index = (y*16+z)*16+x).
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub palette: Vec<BlockState>,
    pub indices: Vec<u16>,
}

impl Section {
    pub fn filled(block: BlockState) -> Section {
        Section {
            palette: vec![block],
            indices: vec![0; 4096],
        }
    }

    #[inline]
    pub fn index(x: u8, y: u8, z: u8) -> usize {
        ((y as usize) * 16 + z as usize) * 16 + x as usize
    }

    pub fn get(&self, x: u8, y: u8, z: u8) -> Option<&BlockState> {
        self.palette
            .get(*self.indices.get(Section::index(x, y, z))? as usize)
    }

    pub fn set(&mut self, x: u8, y: u8, z: u8, block: BlockState) {
        let idx = match self.palette.iter().position(|b| *b == block) {
            Some(i) => i,
            None => {
                self.palette.push(block);
                self.palette.len() - 1
            }
        };
        self.indices[Section::index(x, y, z)] = idx as u16;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkKey {
    pub dimension_id: u32,
    pub cx: i32,
    pub cz: i32,
}

#[derive(Debug, Default)]
struct Inner {
    /// Interned dimensions; index is `dimension_id`.
    dimensions: Vec<Dimension>,
    /// Sections keyed by chunk and section y (section_y = block_y >> 4).
    chunks: HashMap<ChunkKey, HashMap<i32, Section>>,
}

/// Thread-safe block world.
#[derive(Default)]
pub struct World {
    inner: Mutex<Inner>,
}

/// A run of identical blocks along x, for compact region output.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Run {
    pub start: BlockPos,
    pub len: u32,
    pub block: BlockState,
}

impl World {
    pub fn new() -> World {
        World::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn dim_id(inner: &mut Inner, dimension: &Dimension) -> u32 {
        match inner.dimensions.iter().position(|d| d == dimension) {
            Some(i) => i as u32,
            None => {
                inner.dimensions.push(dimension.clone());
                (inner.dimensions.len() - 1) as u32
            }
        }
    }

    /// Replace a whole section.
    pub fn set_section(
        &self,
        dimension: &Dimension,
        cx: i32,
        cz: i32,
        section_y: i32,
        section: Section,
    ) {
        let mut g = self.lock();
        let dimension_id = World::dim_id(&mut g, dimension);
        g.chunks
            .entry(ChunkKey {
                dimension_id,
                cx,
                cz,
            })
            .or_default()
            .insert(section_y, section);
    }

    /// Drop a chunk (all sections).
    pub fn remove_chunk(&self, dimension: &Dimension, cx: i32, cz: i32) {
        let mut g = self.lock();
        let dimension_id = World::dim_id(&mut g, dimension);
        g.chunks.remove(&ChunkKey {
            dimension_id,
            cx,
            cz,
        });
    }

    /// Drop everything (new session or dimension change on Bedrock).
    pub fn clear(&self) {
        let mut g = self.lock();
        g.chunks.clear();
    }

    pub fn set_block(&self, dimension: &Dimension, pos: BlockPos, block: BlockState) {
        let mut g = self.lock();
        let dimension_id = World::dim_id(&mut g, dimension);
        let (cx, cz) = pos.chunk();
        let section = g
            .chunks
            .entry(ChunkKey {
                dimension_id,
                cx,
                cz,
            })
            .or_default()
            .entry(pos.y >> 4)
            .or_insert_with(|| Section::filled(BlockState::air()));
        section.set(
            (pos.x & 15) as u8,
            (pos.y & 15) as u8,
            (pos.z & 15) as u8,
            block,
        );
    }

    /// `None` when the chunk/section is not loaded.
    pub fn block_at(&self, dimension: &Dimension, pos: BlockPos) -> Option<BlockState> {
        let g = self.lock();
        let dimension_id = g.dimensions.iter().position(|d| d == dimension)? as u32;
        let (cx, cz) = pos.chunk();
        g.chunks
            .get(&ChunkKey {
                dimension_id,
                cx,
                cz,
            })?
            .get(&(pos.y >> 4))?
            .get((pos.x & 15) as u8, (pos.y & 15) as u8, (pos.z & 15) as u8)
            .cloned()
    }

    pub fn loaded_chunks(&self, dimension: &Dimension) -> Vec<(i32, i32)> {
        let g = self.lock();
        let Some(dimension_id) = g.dimensions.iter().position(|d| d == dimension) else {
            return Vec::new();
        };
        let dimension_id = dimension_id as u32;
        let mut v: Vec<_> = g
            .chunks
            .keys()
            .filter(|k| k.dimension_id == dimension_id)
            .map(|k| (k.cx, k.cz))
            .collect();
        v.sort_unstable();
        v
    }

    /// Run-length encoded blocks in the inclusive box. Unloaded blocks are reported as
    /// `minecraft:unknown` runs. Iterates y, then z, then x.
    pub fn region(&self, dimension: &Dimension, min: BlockPos, max: BlockPos) -> Vec<Run> {
        let (x0, x1) = (min.x.min(max.x), min.x.max(max.x));
        let (y0, y1) = (min.y.min(max.y), min.y.max(max.y));
        let (z0, z1) = (min.z.min(max.z), min.z.max(max.z));
        let unknown = BlockState::new("minecraft:unknown");
        let mut runs: Vec<Run> = Vec::new();
        for y in y0..=y1 {
            for z in z0..=z1 {
                let mut current: Option<Run> = None;
                for x in x0..=x1 {
                    let block = self
                        .block_at(dimension, BlockPos::new(x, y, z))
                        .unwrap_or_else(|| unknown.clone());
                    match &mut current {
                        Some(run) if run.block == block => run.len += 1,
                        _ => {
                            if let Some(run) = current.take() {
                                runs.push(run);
                            }
                            current = Some(Run {
                                start: BlockPos::new(x, y, z),
                                len: 1,
                                block,
                            });
                        }
                    }
                }
                if let Some(run) = current.take() {
                    runs.push(run);
                }
            }
        }
        runs
    }

    /// Positions of blocks whose name contains `name_filter`, within `radius` (Chebyshev) of
    /// `center`, nearest first, at most `max`.
    pub fn find(
        &self,
        dimension: &Dimension,
        name_filter: &str,
        center: BlockPos,
        radius: i32,
        max: usize,
    ) -> Vec<(BlockPos, BlockState)> {
        let mut out = Vec::new();
        for y in (center.y - radius)..=(center.y + radius) {
            for z in (center.z - radius)..=(center.z + radius) {
                for x in (center.x - radius)..=(center.x + radius) {
                    let pos = BlockPos::new(x, y, z);
                    if let Some(b) = self.block_at(dimension, pos)
                        && b.name.contains(name_filter)
                    {
                        out.push((pos, b));
                    }
                }
            }
        }
        out.sort_by_key(|(p, _)| {
            (p.x - center.x)
                .abs()
                .max((p.y - center.y).abs())
                .max((p.z - center.z).abs())
        });
        out.truncate(max);
        out
    }

    /// Highest non-air block at (x, z) within loaded sections.
    pub fn surface(&self, dimension: &Dimension, x: i32, z: i32) -> Option<(BlockPos, BlockState)> {
        self.column_top(dimension, x, z, |_| false)
            .flatten()
            .map(|(y, b)| (BlockPos::new(x, y, z), b))
    }

    /// Highest block at (x, z) that is neither air nor `skip`ped: `None` when the chunk is not
    /// loaded, `Some(None)` when every loaded block of the column is air or skipped.
    pub fn column_top(
        &self,
        dimension: &Dimension,
        x: i32,
        z: i32,
        skip: impl Fn(&BlockState) -> bool,
    ) -> Option<Option<(i32, BlockState)>> {
        let g = self.lock();
        let dimension_id = g.dimensions.iter().position(|d| d == dimension)? as u32;
        let sections = g.chunks.get(&ChunkKey {
            dimension_id,
            cx: x >> 4,
            cz: z >> 4,
        })?;
        let mut ys: Vec<i32> = sections.keys().copied().collect();
        ys.sort_unstable_by(|a, b| b.cmp(a));
        for sy in ys {
            let section = &sections[&sy];
            // A section of one air-like or skipped state is passed over whole.
            if let [only] = section.palette.as_slice()
                && (only.is_air() || skip(only))
            {
                continue;
            }
            for ly in (0..16u8).rev() {
                if let Some(b) = section.get((x & 15) as u8, ly, (z & 15) as u8)
                    && !b.is_air()
                    && !skip(b)
                {
                    return Some(Some((sy * 16 + ly as i32, b.clone())));
                }
            }
        }
        Some(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_get_region_surface() {
        let w = World::new();
        let d = Dimension::Overworld;
        assert_eq!(w.block_at(&d, BlockPos::new(0, 0, 0)), None);
        w.set_block(&d, BlockPos::new(1, 70, 1), BlockState::new("stone"));
        w.set_block(&d, BlockPos::new(2, 70, 1), BlockState::new("stone"));
        w.set_block(&d, BlockPos::new(3, 70, 1), BlockState::new("dirt"));
        assert_eq!(
            w.block_at(&d, BlockPos::new(0, 70, 0)),
            Some(BlockState::air())
        );
        let runs = w.region(&d, BlockPos::new(1, 70, 1), BlockPos::new(3, 70, 1));
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].len, 2);
        assert_eq!(w.surface(&d, 3, 1).unwrap().0, BlockPos::new(3, 70, 1));
        assert_eq!(w.find(&d, "dirt", BlockPos::new(0, 70, 0), 5, 10).len(), 1);
        w.remove_chunk(&d, 0, 0);
        assert_eq!(w.block_at(&d, BlockPos::new(1, 70, 1)), None);
    }
}
