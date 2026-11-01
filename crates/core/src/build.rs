//! Build compiler: turns shapes and block lists into the fewest `/fill` and `/setblock`
//! commands.
//!
//! Strategy:
//! - Solid boxes become one `fill`, split into pieces of at most [`MAX_FILL_VOLUME`] blocks.
//! - Hollow boxes use the native `outline`/`hollow` fill modes when the box fits in one command;
//!   larger ones become six face slabs (plus the interior when `inner` is given), or a solid fill
//!   followed by an interior fill, whichever needs fewer commands. Outer always precedes inner.
//! - Spheres, cylinders, lines and explicit block lists are voxelized into a mask per block, and
//!   the mask is covered by axis-aligned boxes: per layer, every row run and column run is
//!   extended into a maximal rectangle, each rectangle is extended vertically while it stays
//!   inside the mask, and a greedy set cover picks boxes by the number of still-uncovered cells
//!   they add. Overlap within one block's mask is harmless (same block), which lets convex
//!   shapes collapse into a handful of nested "staircase" boxes.
//! - Single cells become `setblock`.

use crate::Error;
use crate::types::*;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};

/// Largest number of blocks a single `/fill` may touch (both editions).
pub const MAX_FILL_VOLUME: u64 = 32768;

/// Largest bounding-box volume of a voxelized shape (sphere, cylinder, line, block list).
pub const MAX_SHAPE_VOLUME: u64 = 8_000_000;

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
    /// Blocks set by the plan, summed over shapes (overlapping shapes count twice).
    pub blocks: u64,
}

/// Inclusive axis-aligned box. Coordinates are `[x, y, z]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cuboid {
    pub min: [i32; 3],
    pub max: [i32; 3],
}

impl Cuboid {
    pub fn new(a: BlockPos, b: BlockPos) -> Cuboid {
        Cuboid {
            min: [a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)],
            max: [a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)],
        }
    }

    pub fn dims(&self) -> [u64; 3] {
        [0, 1, 2].map(|i| (self.max[i] as i64 - self.min[i] as i64 + 1) as u64)
    }

    pub fn volume(&self) -> u64 {
        self.dims().iter().product()
    }

    pub fn contains(&self, p: BlockPos) -> bool {
        let p = [p.x, p.y, p.z];
        (0..3).all(|i| self.min[i] <= p[i] && p[i] <= self.max[i])
    }

    /// The box shrunk by one on every side, if anything remains.
    fn interior(&self) -> Option<Cuboid> {
        let c = Cuboid {
            min: self.min.map(|v| v + 1),
            max: self.max.map(|v| v - 1),
        };
        (0..3).all(|i| c.min[i] <= c.max[i]).then_some(c)
    }

    /// Position of the `i`-th cell (x fastest, then z, then y).
    fn cell(&self, i: u64) -> BlockPos {
        let [dx, _, dz] = self.dims();
        let x = i % dx;
        let z = (i / dx) % dz;
        let y = i / (dx * dz);
        BlockPos::new(
            self.min[0] + x as i32,
            self.min[1] + y as i32,
            self.min[2] + z as i32,
        )
    }

    fn sort_key(&self) -> (i32, i32, i32, i32, i32, i32) {
        (
            self.min[1],
            self.min[2],
            self.min[0],
            self.max[1],
            self.max[2],
            self.max[0],
        )
    }
}

/// `/fill` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Replace,
    /// Shell of the block, interior replaced with air.
    Hollow,
    /// Shell of the block, interior untouched.
    Outline,
}

#[derive(Debug, Clone, PartialEq)]
struct Op {
    cuboid: Cuboid,
    block: BlockState,
    mode: Mode,
}

/// Render a block state in the command syntax of an edition.
///
/// Java: `minecraft:name[prop=value,...]`. Bedrock: `name ["prop"=value,...]` with numbers and
/// booleans unquoted and strings quoted (the space separates the states argument).
pub fn render_block(edition: Edition, block: &BlockState) -> String {
    match edition {
        Edition::Java => block.to_string(),
        Edition::Bedrock => {
            let name = block.name.strip_prefix("minecraft:").unwrap_or(&block.name);
            if block.properties.is_empty() {
                return name.to_string();
            }
            let states: Vec<String> = block
                .properties
                .iter()
                .map(|(k, v)| format!("\"{k}\"={}", bedrock_value(v)))
                .collect();
            format!("{name} [{}]", states.join(","))
        }
    }
}

fn bedrock_value(v: &str) -> String {
    let quoted = v.len() >= 2 && v.starts_with('"') && v.ends_with('"');
    if quoted || v == "true" || v == "false" || v.parse::<i64>().is_ok() {
        v.to_string()
    } else {
        format!("\"{v}\"")
    }
}

fn parse_block(s: &str) -> Result<BlockState, Error> {
    BlockState::parse(s).ok_or_else(|| Error::Invalid(format!("invalid block state {s:?}")))
}

fn render_op(edition: Edition, op: &Op) -> String {
    let b = render_block(edition, &op.block);
    let [x0, y0, z0] = op.cuboid.min;
    let [x1, y1, z1] = op.cuboid.max;
    if op.cuboid.volume() == 1 && op.mode == Mode::Replace {
        return format!("setblock {x0} {y0} {z0} {b}");
    }
    let mode = match op.mode {
        Mode::Replace => "",
        Mode::Hollow => " hollow",
        Mode::Outline => " outline",
    };
    format!("fill {x0} {y0} {z0} {x1} {y1} {z1} {b}{mode}")
}

/// Split a box into pieces of at most [`MAX_FILL_VOLUME`] blocks, as few as slicing allows.
pub fn split(c: Cuboid) -> Vec<Cuboid> {
    if c.volume() <= MAX_FILL_VOLUME {
        return vec![c];
    }
    let d = c.dims();
    // Slice along one axis keeping the other two whole; prefer y on ties (bottom-up order).
    let mut best: Option<(u64, usize, u64)> = None;
    for s in [1, 0, 2] {
        let area = d[(s + 1) % 3] * d[(s + 2) % 3];
        if area <= MAX_FILL_VOLUME {
            let t = MAX_FILL_VOLUME / area;
            let pieces = d[s].div_ceil(t);
            if best.is_none_or(|b| pieces < b.0) {
                best = Some((pieces, s, t));
            }
        }
    }
    let (s, t, recurse) = match best {
        Some((_, s, t)) => (s, t, false),
        None => {
            // Even a one-thick slab is too large: cut along the shortest axis and recurse.
            let s = (0..3).min_by_key(|&i| d[i]).unwrap_or(1);
            (s, 1, true)
        }
    };
    let mut out = Vec::new();
    let mut start = c.min[s] as i64;
    while start <= c.max[s] as i64 {
        let end = (start + t as i64 - 1).min(c.max[s] as i64);
        let mut piece = c;
        piece.min[s] = start as i32;
        piece.max[s] = end as i32;
        if recurse {
            out.extend(split(piece));
        } else {
            out.push(piece);
        }
        start = end + 1;
    }
    out
}

/// The six non-overlapping face slabs of a box that has an interior.
fn faces(c: Cuboid) -> Vec<Cuboid> {
    let [x0, y0, z0] = c.min;
    let [x1, y1, z1] = c.max;
    let mut v = vec![
        Cuboid {
            min: [x0, y0, z0],
            max: [x1, y0, z1],
        },
        Cuboid {
            min: [x0, y1, z0],
            max: [x1, y1, z1],
        },
    ];
    if y1 - y0 >= 2 {
        let (ya, yb) = (y0 + 1, y1 - 1);
        v.push(Cuboid {
            min: [x0, ya, z0],
            max: [x1, yb, z0],
        });
        v.push(Cuboid {
            min: [x0, ya, z1],
            max: [x1, yb, z1],
        });
        v.push(Cuboid {
            min: [x0, ya, z0 + 1],
            max: [x0, yb, z1 - 1],
        });
        v.push(Cuboid {
            min: [x1, ya, z0 + 1],
            max: [x1, yb, z1 - 1],
        });
    }
    v
}

fn fill_ops(cuboids: impl IntoIterator<Item = Cuboid>, block: &BlockState) -> Vec<Op> {
    cuboids
        .into_iter()
        .flat_map(split)
        .map(|cuboid| Op {
            cuboid,
            block: block.clone(),
            mode: Mode::Replace,
        })
        .collect()
}

/// What a shape sets, used for block counts, verification sampling and expected blocks.
enum Region {
    Box(Cuboid, BlockState),
    Cells(BlockState, Vec<BlockPos>),
}

impl Region {
    fn count(&self) -> u64 {
        match self {
            Region::Box(c, _) => c.volume(),
            Region::Cells(_, cells) => cells.len() as u64,
        }
    }
}

/// A shape after parsing and voxelization.
struct Resolved {
    ops: Vec<Op>,
    regions: Vec<Region>,
}

fn check_volume(c: Cuboid, what: &str) -> Result<(), Error> {
    if c.volume() > MAX_SHAPE_VOLUME {
        return Err(Error::Invalid(format!(
            "{what} bounding box is {} blocks; the limit is {MAX_SHAPE_VOLUME}",
            c.volume()
        )));
    }
    Ok(())
}

fn sphere_solid(dx: i64, dy: i64, dz: i64, r: i64) -> bool {
    dx * dx + dy * dy + dz * dz <= r * r + r
}

fn disk(dx: i64, dz: i64, r: i64) -> bool {
    dx * dx + dz * dz <= r * r + r
}

/// Cells of a sphere (`hollow`: only cells with a face neighbour outside the solid sphere).
pub fn sphere_cells(center: BlockPos, radius: u32, hollow: bool) -> Vec<BlockPos> {
    let r = radius as i64;
    let mut out = Vec::new();
    for dy in -r..=r {
        for dz in -r..=r {
            for dx in -r..=r {
                if !sphere_solid(dx, dy, dz, r) {
                    continue;
                }
                if hollow {
                    let n = [
                        (1, 0, 0),
                        (-1, 0, 0),
                        (0, 1, 0),
                        (0, -1, 0),
                        (0, 0, 1),
                        (0, 0, -1),
                    ];
                    if n.iter()
                        .all(|(a, b, c)| sphere_solid(dx + a, dy + b, dz + c, r))
                    {
                        continue;
                    }
                }
                out.push(center.offset(dx as i32, dy as i32, dz as i32));
            }
        }
    }
    out
}

/// Cells of a vertical cylinder from `base.y` up (`hollow`: a tube without caps).
pub fn cylinder_cells(base: BlockPos, radius: u32, height: u32, hollow: bool) -> Vec<BlockPos> {
    let r = radius as i64;
    let mut layer = Vec::new();
    for dz in -r..=r {
        for dx in -r..=r {
            if !disk(dx, dz, r) {
                continue;
            }
            if hollow
                && [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .all(|(a, b)| disk(dx + a, dz + b, r))
            {
                continue;
            }
            layer.push((dx as i32, dz as i32));
        }
    }
    let mut out = Vec::with_capacity(layer.len() * height as usize);
    for dy in 0..height as i32 {
        out.extend(layer.iter().map(|&(dx, dz)| base.offset(dx, dy, dz)));
    }
    out
}

/// 3D Bresenham line, endpoints included.
pub fn line_cells(a: BlockPos, b: BlockPos) -> Vec<BlockPos> {
    let p0 = [a.x as i64, a.y as i64, a.z as i64];
    let p1 = [b.x as i64, b.y as i64, b.z as i64];
    let d = [0, 1, 2].map(|i| (p1[i] - p0[i]).abs());
    let s = [0, 1, 2].map(|i| (p1[i] - p0[i]).signum());
    let main = (0..3).max_by_key(|&i| (d[i], Reverse(i))).unwrap_or(0);
    let (o1, o2) = ((main + 1) % 3, (main + 2) % 3);
    let mut p = p0;
    let mut e1 = 2 * d[o1] - d[main];
    let mut e2 = 2 * d[o2] - d[main];
    let mut out = Vec::with_capacity(d[main] as usize + 1);
    for _ in 0..=d[main] {
        out.push(BlockPos::new(p[0] as i32, p[1] as i32, p[2] as i32));
        if e1 > 0 {
            p[o1] += s[o1];
            e1 -= 2 * d[main];
        }
        if e2 > 0 {
            p[o2] += s[o2];
            e2 -= 2 * d[main];
        }
        e1 += 2 * d[o1];
        e2 += 2 * d[o2];
        p[main] += s[main];
    }
    out
}

fn bbox(cells: &[BlockPos]) -> Option<Cuboid> {
    let first = cells.first()?;
    let mut c = Cuboid::new(*first, *first);
    for p in cells {
        for (i, v) in [p.x, p.y, p.z].into_iter().enumerate() {
            c.min[i] = c.min[i].min(v);
            c.max[i] = c.max[i].max(v);
        }
    }
    Some(c)
}

/// Dense occupancy grid over a bounding box. Index = (y * dz + z) * dx + x.
struct Grid {
    origin: [i32; 3],
    d: [usize; 3],
    cells: Vec<bool>,
}

impl Grid {
    fn new(b: Cuboid, cells: &[BlockPos]) -> Grid {
        let d = b.dims().map(|v| v as usize);
        let mut g = Grid {
            origin: b.min,
            d,
            cells: vec![false; d[0] * d[1] * d[2]],
        };
        for p in cells {
            let i = g.idx(
                (p.x - b.min[0]) as usize,
                (p.y - b.min[1]) as usize,
                (p.z - b.min[2]) as usize,
            );
            g.cells[i] = true;
        }
        g
    }

    #[inline]
    fn idx(&self, x: usize, y: usize, z: usize) -> usize {
        (y * self.d[2] + z) * self.d[0] + x
    }

    #[inline]
    fn get(&self, x: usize, y: usize, z: usize) -> bool {
        self.cells[self.idx(x, y, z)]
    }
}

/// Local box in grid coordinates: `[x0, y0, z0, x1, y1, z1]` inclusive.
type LBox = [usize; 6];

/// Cover a set of cells (all the same block) with as few boxes as the heuristic finds.
/// Boxes may overlap each other but never leave the set.
pub fn cover(cells: &[BlockPos]) -> Vec<Cuboid> {
    let Some(b) = bbox(cells) else {
        return Vec::new();
    };
    if b.volume() > MAX_SHAPE_VOLUME {
        return cover_sparse(cells);
    }
    let g = Grid::new(b, cells);
    let [dx, dy, dz] = g.d;

    // Per-layer 2D prefix sums for O(1) "rectangle fully inside the layer mask" tests.
    let pw = dx + 1;
    let layer_ps = |y: usize| -> Vec<u32> {
        let mut ps = vec![0u32; (dx + 1) * (dz + 1)];
        for z in 0..dz {
            for x in 0..dx {
                ps[(z + 1) * pw + x + 1] = ps[z * pw + x + 1] + ps[(z + 1) * pw + x]
                    - ps[z * pw + x]
                    + g.get(x, y, z) as u32;
            }
        }
        ps
    };
    let prefix: Vec<Vec<u32>> = (0..dy).map(layer_ps).collect();
    let full = |y: usize, x0: usize, z0: usize, x1: usize, z1: usize| -> bool {
        let ps = &prefix[y];
        let sum = ps[(z1 + 1) * pw + x1 + 1] + ps[z0 * pw + x0]
            - ps[z0 * pw + x1 + 1]
            - ps[(z1 + 1) * pw + x0];
        sum as usize == (x1 - x0 + 1) * (z1 - z0 + 1)
    };

    // Candidate boxes.
    let mut cand: HashSet<LBox> = HashSet::new();
    for y in 0..dy {
        let mut rects: HashSet<[usize; 4]> = HashSet::new();
        // Row runs extended along z.
        for z in 0..dz {
            let mut x = 0;
            while x < dx {
                if !g.get(x, y, z) {
                    x += 1;
                    continue;
                }
                let x0 = x;
                while x < dx && g.get(x, y, z) {
                    x += 1;
                }
                let x1 = x - 1;
                let (mut z0, mut z1) = (z, z);
                while z0 > 0 && full(y, x0, z0 - 1, x1, z0 - 1) {
                    z0 -= 1;
                }
                while z1 + 1 < dz && full(y, x0, z1 + 1, x1, z1 + 1) {
                    z1 += 1;
                }
                rects.insert([x0, z0, x1, z1]);
            }
        }
        // Column runs extended along x.
        for x in 0..dx {
            let mut z = 0;
            while z < dz {
                if !g.get(x, y, z) {
                    z += 1;
                    continue;
                }
                let z0 = z;
                while z < dz && g.get(x, y, z) {
                    z += 1;
                }
                let z1 = z - 1;
                let (mut x0, mut x1) = (x, x);
                while x0 > 0 && full(y, x0 - 1, z0, x0 - 1, z1) {
                    x0 -= 1;
                }
                while x1 + 1 < dx && full(y, x1 + 1, z0, x1 + 1, z1) {
                    x1 += 1;
                }
                rects.insert([x0, z0, x1, z1]);
            }
        }
        for [x0, z0, x1, z1] in rects {
            let (mut y0, mut y1) = (y, y);
            while y0 > 0 && full(y0 - 1, x0, z0, x1, z1) {
                y0 -= 1;
            }
            while y1 + 1 < dy && full(y1 + 1, x0, z0, x1, z1) {
                y1 += 1;
            }
            cand.insert([x0, y0, z0, x1, y1, z1]);
        }
    }
    let mut cand: Vec<LBox> = cand.into_iter().collect();
    cand.sort_unstable_by_key(|c| [c[1], c[2], c[0], c[4], c[5], c[3]]);

    // Lazy greedy set cover: scores only shrink as cells get covered.
    let vol = |c: &LBox| (c[3] - c[0] + 1) * (c[4] - c[1] + 1) * (c[5] - c[2] + 1);
    let mut uncovered = g.cells.clone();
    let mut remaining = uncovered.iter().filter(|&&v| v).count();
    let count_uncovered = |unc: &[bool], c: &LBox| -> usize {
        let mut n = 0;
        for y in c[1]..=c[4] {
            for z in c[2]..=c[5] {
                let row = g.idx(c[0], y, z);
                n += unc[row..=row + (c[3] - c[0])]
                    .iter()
                    .filter(|&&v| v)
                    .count();
            }
        }
        n
    };
    let mut heap: BinaryHeap<(usize, Reverse<usize>)> = cand
        .iter()
        .enumerate()
        .map(|(i, c)| (vol(c), Reverse(i)))
        .collect();
    let mut picked: Vec<usize> = Vec::new();
    while remaining > 0 {
        let Some((_, Reverse(i))) = heap.pop() else {
            break;
        };
        let score = count_uncovered(&uncovered, &cand[i]);
        if score == 0 {
            continue;
        }
        if heap.peek().is_some_and(|&(s, _)| s > score) {
            heap.push((score, Reverse(i)));
            continue;
        }
        let c = &cand[i];
        for y in c[1]..=c[4] {
            for z in c[2]..=c[5] {
                let row = g.idx(c[0], y, z);
                uncovered[row..=row + (c[3] - c[0])].fill(false);
            }
        }
        remaining -= score;
        picked.push(i);
    }

    // Drop boxes made redundant by later picks.
    let mut mult = vec![0u16; g.cells.len()];
    let each = |c: &LBox, f: &mut dyn FnMut(usize)| {
        for y in c[1]..=c[4] {
            for z in c[2]..=c[5] {
                let row = g.idx(c[0], y, z);
                for i in row..=row + (c[3] - c[0]) {
                    f(i);
                }
            }
        }
    };
    for &i in &picked {
        each(&cand[i], &mut |k| mult[k] = mult[k].saturating_add(1));
    }
    let mut keep = vec![true; picked.len()];
    for (n, &i) in picked.iter().enumerate().rev() {
        let mut redundant = true;
        each(&cand[i], &mut |k| redundant &= mult[k] >= 2);
        if redundant {
            keep[n] = false;
            each(&cand[i], &mut |k| mult[k] -= 1);
        }
    }

    let o = g.origin;
    let mut out: Vec<Cuboid> = picked
        .iter()
        .zip(keep)
        .filter(|(_, k)| *k)
        .map(|(&i, _)| {
            let c = cand[i];
            Cuboid {
                min: [o[0] + c[0] as i32, o[1] + c[1] as i32, o[2] + c[2] as i32],
                max: [o[0] + c[3] as i32, o[1] + c[4] as i32, o[2] + c[5] as i32],
            }
        })
        .collect();
    out.sort_unstable_by_key(Cuboid::sort_key);
    out
}

/// Fallback for widely spread cells: x runs, merged along z, then along y.
fn cover_sparse(cells: &[BlockPos]) -> Vec<Cuboid> {
    let mut rows: BTreeMap<(i32, i32), Vec<i32>> = BTreeMap::new();
    for p in cells {
        rows.entry((p.y, p.z)).or_default().push(p.x);
    }
    // (y) -> list of rects (x0, x1, z0, z1)
    let mut layers: BTreeMap<i32, Vec<(i32, i32, i32, i32)>> = BTreeMap::new();
    for ((y, z), mut xs) in rows {
        xs.sort_unstable();
        xs.dedup();
        let mut runs = Vec::new();
        let mut start = xs[0];
        let mut prev = xs[0];
        for &x in &xs[1..] {
            if x != prev + 1 {
                runs.push((start, prev));
                start = x;
            }
            prev = x;
        }
        runs.push((start, prev));
        let layer = layers.entry(y).or_default();
        for (x0, x1) in runs {
            match layer
                .iter_mut()
                .find(|r| r.0 == x0 && r.1 == x1 && r.3 == z - 1)
            {
                Some(r) => r.3 = z,
                None => layer.push((x0, x1, z, z)),
            }
        }
    }
    let mut boxes: Vec<Cuboid> = Vec::new();
    let mut open: HashMap<(i32, i32, i32, i32), usize> = HashMap::new();
    for (y, rects) in layers {
        for r in rects {
            match open.get(&r) {
                Some(&i) if boxes[i].max[1] == y - 1 => boxes[i].max[1] = y,
                _ => {
                    open.insert(r, boxes.len());
                    boxes.push(Cuboid {
                        min: [r.0, y, r.2],
                        max: [r.1, y, r.3],
                    });
                }
            }
        }
    }
    boxes.sort_unstable_by_key(Cuboid::sort_key);
    boxes
}

fn mask_ops(block: &BlockState, cells: &[BlockPos]) -> Vec<Op> {
    fill_ops(cover(cells), block)
}

fn resolve(shape: &Shape) -> Result<Resolved, Error> {
    match shape {
        Shape::Box { from, to, block } => {
            let b = parse_block(block)?;
            let c = Cuboid::new(*from, *to);
            Ok(Resolved {
                ops: fill_ops([c], &b),
                regions: vec![Region::Box(c, b)],
            })
        }
        Shape::HollowBox {
            from,
            to,
            block,
            inner,
        } => {
            let outer = parse_block(block)?;
            let inner = inner.as_deref().map(parse_block).transpose()?;
            let c = Cuboid::new(*from, *to);
            let Some(ic) = c.interior() else {
                return Ok(Resolved {
                    ops: fill_ops([c], &outer),
                    regions: vec![Region::Box(c, outer)],
                });
            };
            let mut regions: Vec<Region> = faces(c)
                .into_iter()
                .map(|f| Region::Box(f, outer.clone()))
                .collect();
            if let Some(i) = &inner {
                regions.push(Region::Box(ic, i.clone()));
            }
            let ops = if inner.as_ref() == Some(&outer) {
                fill_ops([c], &outer)
            } else if c.volume() <= MAX_FILL_VOLUME {
                let op = |cuboid, block: &BlockState, mode| Op {
                    cuboid,
                    block: block.clone(),
                    mode,
                };
                match &inner {
                    None => vec![op(c, &outer, Mode::Outline)],
                    Some(i) if i.is_air() => vec![op(c, &outer, Mode::Hollow)],
                    Some(i) => vec![op(c, &outer, Mode::Outline), op(ic, i, Mode::Replace)],
                }
            } else {
                let mut by_faces = fill_ops(faces(c), &outer);
                if let Some(i) = &inner {
                    by_faces.extend(fill_ops([ic], i));
                    let mut by_solid = fill_ops([c], &outer);
                    by_solid.extend(fill_ops([ic], i));
                    if by_solid.len() < by_faces.len() {
                        by_faces = by_solid;
                    }
                }
                by_faces
            };
            Ok(Resolved { ops, regions })
        }
        Shape::Sphere {
            center,
            radius,
            block,
            hollow,
        } => {
            let b = parse_block(block)?;
            let r = *radius as i32;
            check_volume(
                Cuboid::new(center.offset(-r, -r, -r), center.offset(r, r, r)),
                "sphere",
            )?;
            let cells = sphere_cells(*center, *radius, *hollow);
            Ok(Resolved {
                ops: mask_ops(&b, &cells),
                regions: vec![Region::Cells(b, cells)],
            })
        }
        Shape::Cylinder {
            base,
            radius,
            height,
            block,
            hollow,
        } => {
            let b = parse_block(block)?;
            if *height == 0 {
                return Err(Error::Invalid("cylinder height must be at least 1".into()));
            }
            let r = *radius as i32;
            check_volume(
                Cuboid::new(
                    base.offset(-r, 0, -r),
                    base.offset(r, *height as i32 - 1, r),
                ),
                "cylinder",
            )?;
            let cells = cylinder_cells(*base, *radius, *height, *hollow);
            Ok(Resolved {
                ops: mask_ops(&b, &cells),
                regions: vec![Region::Cells(b, cells)],
            })
        }
        Shape::Line { from, to, block } => {
            let b = parse_block(block)?;
            let cells = line_cells(*from, *to);
            Ok(Resolved {
                ops: mask_ops(&b, &cells),
                regions: vec![Region::Cells(b, cells)],
            })
        }
        Shape::Blocks { blocks } => {
            // Last placement at a position wins; group by block in first-seen order.
            let mut at: HashMap<BlockPos, usize> = HashMap::new();
            for (i, p) in blocks.iter().enumerate() {
                at.insert(p.pos, i);
            }
            let mut order: Vec<String> = Vec::new();
            let mut groups: HashMap<String, Vec<BlockPos>> = HashMap::new();
            for (i, p) in blocks.iter().enumerate() {
                if at[&p.pos] != i {
                    continue;
                }
                if !groups.contains_key(&p.block) {
                    order.push(p.block.clone());
                }
                groups.entry(p.block.clone()).or_default().push(p.pos);
            }
            let mut ops = Vec::new();
            let mut regions = Vec::new();
            for name in order {
                let b = parse_block(&name)?;
                let cells = groups.remove(&name).unwrap_or_default();
                ops.extend(mask_ops(&b, &cells));
                regions.push(Region::Cells(b, cells));
            }
            Ok(Resolved { ops, regions })
        }
    }
}

/// Compile shapes into commands for the given edition. Commands carry no leading slash.
pub fn compile(edition: Edition, shapes: &[Shape]) -> Result<Plan, Error> {
    let mut commands = Vec::new();
    let mut blocks = 0;
    for shape in shapes {
        let r = resolve(shape)?;
        commands.extend(r.ops.iter().map(|op| render_op(edition, op)));
        blocks += r.regions.iter().map(Region::count).sum::<u64>();
    }
    Ok(Plan { commands, blocks })
}

/// Up to `max` positions spread evenly over everything the shapes set, each with the block
/// expected there after the whole plan ran (later shapes override earlier ones).
pub fn samples(shapes: &[Shape], max: usize) -> Result<Vec<(BlockPos, BlockState)>, Error> {
    let resolved: Vec<Resolved> = shapes.iter().map(resolve).collect::<Result<_, _>>()?;
    let total: u64 = resolved
        .iter()
        .flat_map(|r| &r.regions)
        .map(Region::count)
        .sum();
    if total == 0 || max == 0 {
        return Ok(Vec::new());
    }
    let want = (max as u64).min(total);
    // Global indices to sample, evenly spaced.
    let picks: Vec<u64> = (0..want).map(|i| i * total / want).collect();
    let mut positions: Vec<BlockPos> = Vec::with_capacity(picks.len());
    let mut base = 0u64;
    let mut pi = 0;
    for region in resolved.iter().flat_map(|r| &r.regions) {
        let n = region.count();
        while pi < picks.len() && picks[pi] < base + n {
            let local = picks[pi] - base;
            positions.push(match region {
                Region::Box(c, _) => c.cell(local),
                Region::Cells(_, cells) => cells[local as usize],
            });
            pi += 1;
        }
        base += n;
    }
    // Expected block: the last region (in shape order) that contains the position.
    let sets: Vec<Vec<Option<HashSet<BlockPos>>>> = resolved
        .iter()
        .map(|r| {
            r.regions
                .iter()
                .map(|reg| match reg {
                    Region::Cells(_, cells) => Some(cells.iter().copied().collect()),
                    Region::Box(..) => None,
                })
                .collect()
        })
        .collect();
    let mut out = Vec::with_capacity(positions.len());
    let mut seen = HashSet::new();
    for p in positions {
        if !seen.insert(p) {
            continue;
        }
        let mut expected = None;
        for (r, set) in resolved.iter().zip(&sets) {
            for (reg, s) in r.regions.iter().zip(set) {
                let hit = match (reg, s) {
                    (Region::Box(c, _), _) => c.contains(p),
                    (Region::Cells(..), Some(s)) => s.contains(&p),
                    (Region::Cells(..), None) => false,
                };
                if hit {
                    expected = Some(match reg {
                        Region::Box(_, b) | Region::Cells(b, _) => b.clone(),
                    });
                }
            }
        }
        if let Some(b) = expected {
            out.push((p, b));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::World;

    const BOTH: [Edition; 2] = [Edition::Java, Edition::Bedrock];

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// Parse a block argument back from either edition's syntax.
    fn parse_rendered(edition: Edition, tokens: &[&str]) -> (BlockState, usize) {
        match edition {
            Edition::Java => (BlockState::parse(tokens[0]).unwrap(), 1),
            Edition::Bedrock => {
                let mut b = BlockState::new(tokens[0]);
                if tokens.len() > 1 && tokens[1].starts_with('[') {
                    let inner = tokens[1].trim_start_matches('[').trim_end_matches(']');
                    for kv in inner.split(',') {
                        let (k, v) = kv.split_once('=').unwrap();
                        b.properties
                            .insert(k.trim_matches('"').into(), v.trim_matches('"').into());
                    }
                    (b, 2)
                } else {
                    (b, 1)
                }
            }
        }
    }

    /// Execute a plan against a World the way the game would.
    fn rasterize(edition: Edition, plan: &Plan) -> World {
        let w = World::new();
        let d = Dimension::Overworld;
        for cmd in &plan.commands {
            let t: Vec<&str> = cmd.split(' ').collect();
            let n = |i: usize| t[i].parse::<i32>().unwrap();
            match t[0] {
                "setblock" => {
                    let (b, _) = parse_rendered(edition, &t[4..]);
                    w.set_block(&d, p(n(1), n(2), n(3)), b);
                }
                "fill" => {
                    let c = Cuboid::new(p(n(1), n(2), n(3)), p(n(4), n(5), n(6)));
                    assert!(c.volume() <= MAX_FILL_VOLUME, "{cmd}");
                    let (b, used) = parse_rendered(edition, &t[7..]);
                    let mode = t.get(7 + used).copied().unwrap_or("replace");
                    for i in 0..c.volume() {
                        let q = c.cell(i);
                        let shell = c.interior().is_none_or(|ic| !ic.contains(q));
                        match (mode, shell) {
                            ("replace", _) | (_, true) => w.set_block(&d, q, b.clone()),
                            ("hollow", false) => w.set_block(&d, q, BlockState::air()),
                            ("outline", false) => {}
                            _ => panic!("mode {mode}"),
                        }
                    }
                }
                other => panic!("unexpected command {other}"),
            }
        }
        w
    }

    /// Compare the rasterized plan to the shape's direct voxelization over a bounding box.
    fn assert_matches(edition: Edition, shape: &Shape, expect: &HashMap<BlockPos, BlockState>) {
        let plan = compile(edition, std::slice::from_ref(shape)).unwrap();
        let w = rasterize(edition, &plan);
        let d = Dimension::Overworld;
        let positions: Vec<BlockPos> = expect.keys().copied().collect();
        let b = bbox(&positions).unwrap();
        let b = Cuboid {
            min: b.min.map(|v| v - 1),
            max: b.max.map(|v| v + 1),
        };
        for i in 0..b.volume() {
            let q = b.cell(i);
            let got = w
                .block_at(&d, q)
                .filter(|s| !s.is_air() || expect.contains_key(&q));
            assert_eq!(
                got.as_ref(),
                expect.get(&q),
                "{edition} at {q:?} for {shape:?}"
            );
        }
        assert_eq!(plan.blocks as usize, expect.len());
    }

    fn mask(cells: Vec<BlockPos>, block: &str) -> HashMap<BlockPos, BlockState> {
        let b = BlockState::new(block);
        cells.into_iter().map(|c| (c, b.clone())).collect()
    }

    #[test]
    fn box_and_setblock_exact() {
        for e in BOTH {
            let stone = if e == Edition::Java {
                "minecraft:stone"
            } else {
                "stone"
            };
            let plan = compile(
                e,
                &[
                    Shape::Box {
                        from: p(2, 66, 2),
                        to: p(0, 64, 0),
                        block: "stone".into(),
                    },
                    Shape::Box {
                        from: p(5, 5, 5),
                        to: p(5, 5, 5),
                        block: "stone".into(),
                    },
                ],
            )
            .unwrap();
            assert_eq!(
                plan.commands,
                vec![
                    format!("fill 0 64 0 2 66 2 {stone}"),
                    format!("setblock 5 5 5 {stone}")
                ]
            );
            assert_eq!(plan.blocks, 28);
        }
    }

    #[test]
    fn block_state_syntax() {
        let s = BlockState::parse("stone_slab[top_slot_bit=true,stone_slab_type=smooth_stone,n=3]")
            .unwrap();
        assert_eq!(
            render_block(Edition::Java, &s),
            "minecraft:stone_slab[n=3,stone_slab_type=smooth_stone,top_slot_bit=true]"
        );
        assert_eq!(
            render_block(Edition::Bedrock, &s),
            "stone_slab [\"n\"=3,\"stone_slab_type\"=\"smooth_stone\",\"top_slot_bit\"=true]"
        );
        let plan = compile(
            Edition::Bedrock,
            &[Shape::Box {
                from: p(0, 0, 0),
                to: p(1, 0, 0),
                block: "oak_log[pillar_axis=x]".into(),
            }],
        )
        .unwrap();
        assert_eq!(
            plan.commands,
            vec!["fill 0 0 0 1 0 0 oak_log [\"pillar_axis\"=\"x\"]"]
        );
        assert!(
            compile(
                Edition::Java,
                &[Shape::Line {
                    from: p(0, 0, 0),
                    to: p(1, 0, 0),
                    block: "stone[oops".into()
                }]
            )
            .is_err()
        );
    }

    #[test]
    fn hollow_box_native_modes() {
        let hb = |inner: Option<&str>| Shape::HollowBox {
            from: p(0, 0, 0),
            to: p(4, 4, 4),
            block: "glass".into(),
            inner: inner.map(Into::into),
        };
        let j = |s: Shape| compile(Edition::Java, &[s]).unwrap().commands;
        assert_eq!(
            j(hb(None)),
            vec!["fill 0 0 0 4 4 4 minecraft:glass outline"]
        );
        assert_eq!(
            j(hb(Some("air"))),
            vec!["fill 0 0 0 4 4 4 minecraft:glass hollow"]
        );
        assert_eq!(
            j(hb(Some("water"))),
            vec![
                "fill 0 0 0 4 4 4 minecraft:glass outline",
                "fill 1 1 1 3 3 3 minecraft:water"
            ]
        );
        assert_eq!(
            j(hb(Some("glass"))),
            vec!["fill 0 0 0 4 4 4 minecraft:glass"]
        );
        let b = compile(Edition::Bedrock, &[hb(None)]).unwrap();
        assert_eq!(b.commands, vec!["fill 0 0 0 4 4 4 glass outline"]);
        assert_eq!(b.blocks, 125 - 27);
        // Too thin for an interior: plain fill.
        let thin = Shape::HollowBox {
            from: p(0, 0, 0),
            to: p(4, 1, 4),
            block: "glass".into(),
            inner: None,
        };
        assert_eq!(j(thin), vec!["fill 0 0 0 4 1 4 minecraft:glass"]);
    }

    fn hollow_expect(c: Cuboid, outer: &str, inner: Option<&str>) -> HashMap<BlockPos, BlockState> {
        let mut m = HashMap::new();
        let ic = c.interior();
        for i in 0..c.volume() {
            let q = c.cell(i);
            if ic.is_some_and(|ic| ic.contains(q)) {
                if let Some(inner) = inner {
                    m.insert(q, BlockState::new(inner));
                }
            } else {
                m.insert(q, BlockState::new(outer));
            }
        }
        m
    }

    #[test]
    fn large_hollow_boxes_rasterize_and_respect_limit() {
        for e in BOTH {
            let c = Cuboid::new(p(0, 0, 0), p(49, 29, 49));
            for inner in [None, Some("air"), Some("dirt")] {
                let shape = Shape::HollowBox {
                    from: p(0, 0, 0),
                    to: p(49, 29, 49),
                    block: "stone".into(),
                    inner: inner.map(Into::into),
                };
                let plan = compile(e, std::slice::from_ref(&shape)).unwrap();
                match inner {
                    None => assert_eq!(plan.commands.len(), 6),
                    Some(_) => assert_eq!(plan.commands.len(), 5),
                }
                if inner == Some("air") {
                    // Air is compared as a block here.
                    let w = rasterize(e, &plan);
                    let ex = hollow_expect(c, "stone", inner);
                    for (q, b) in ex {
                        assert_eq!(w.block_at(&Dimension::Overworld, q), Some(b));
                    }
                } else {
                    assert_matches(e, &shape, &hollow_expect(c, "stone", inner));
                }
            }
        }
    }

    #[test]
    fn split_respects_limit_and_is_tight() {
        let c = Cuboid::new(p(0, 0, 0), p(99, 9, 99));
        let parts = split(c);
        assert_eq!(parts.len(), 4);
        assert!(parts.iter().all(|c| c.volume() <= MAX_FILL_VOLUME));
        assert_eq!(parts.iter().map(Cuboid::volume).sum::<u64>(), c.volume());
        // A slab too large even one block thick.
        let c = Cuboid::new(p(0, 0, 0), p(299, 0, 299));
        let parts = split(c);
        assert!(parts.iter().all(|c| c.volume() <= MAX_FILL_VOLUME));
        assert_eq!(parts.iter().map(Cuboid::volume).sum::<u64>(), 90000);
        assert_eq!(parts.len(), 3);
        for e in BOTH {
            let plan = compile(
                e,
                &[Shape::Box {
                    from: p(0, 0, 0),
                    to: p(99, 9, 99),
                    block: "stone".into(),
                }],
            )
            .unwrap();
            assert_eq!(plan.commands.len(), 4);
            assert_eq!(plan.blocks, 100_000);
            let w = rasterize(e, &plan);
            assert_eq!(
                w.block_at(&Dimension::Overworld, p(99, 9, 99)),
                Some(BlockState::new("stone"))
            );
        }
    }

    #[test]
    fn spheres_and_cylinders_rasterize_exactly() {
        for e in BOTH {
            for (r, hollow) in [(0, false), (1, false), (3, true), (6, false), (8, true)] {
                let center = p(10, 70, -5);
                let s = Shape::Sphere {
                    center,
                    radius: r,
                    block: "stone".into(),
                    hollow,
                };
                assert_matches(e, &s, &mask(sphere_cells(center, r, hollow), "stone"));
                let base = p(-3, 60, 4);
                let c = Shape::Cylinder {
                    base,
                    radius: r,
                    height: 5,
                    block: "glass".into(),
                    hollow,
                };
                assert_matches(e, &c, &mask(cylinder_cells(base, r, 5, hollow), "glass"));
            }
        }
    }

    #[test]
    fn solid_cylinder_collapses_to_columns() {
        let plan = compile(
            Edition::Java,
            &[Shape::Cylinder {
                base: p(0, 0, 0),
                radius: 10,
                height: 20,
                block: "stone".into(),
                hollow: false,
            }],
        )
        .unwrap();
        // One box per staircase step; every box spans the full height.
        assert!(plan.commands.len() <= 12, "{}", plan.commands.len());
        assert!(
            plan.commands
                .iter()
                .all(|c| c.contains(" 0 ") && c.contains(" 19 "))
        );
    }

    #[test]
    fn sphere_command_counts_are_small() {
        let plan = compile(
            Edition::Java,
            &[Shape::Sphere {
                center: p(0, 0, 0),
                radius: 20,
                block: "stone".into(),
                hollow: false,
            }],
        )
        .unwrap();
        assert!(plan.commands.len() < 400, "{}", plan.commands.len());
    }

    #[test]
    fn lines() {
        let cells = line_cells(p(0, 0, 0), p(5, 2, -3));
        assert_eq!(cells.first(), Some(&p(0, 0, 0)));
        assert_eq!(cells.last(), Some(&p(5, 2, -3)));
        assert_eq!(cells.len(), 6);
        for e in BOTH {
            let s = Shape::Line {
                from: p(0, 64, 0),
                to: p(9, 64, 0),
                block: "stone".into(),
            };
            let plan = compile(e, std::slice::from_ref(&s)).unwrap();
            assert_eq!(plan.commands.len(), 1);
            assert!(plan.commands[0].starts_with("fill 0 64 0 9 64 0 "));
            let d = Shape::Line {
                from: p(0, 64, 0),
                to: p(7, 70, 3),
                block: "stone".into(),
            };
            assert_matches(e, &d, &mask(line_cells(p(0, 64, 0), p(7, 70, 3)), "stone"));
        }
    }

    #[test]
    fn explicit_blocks_merge() {
        let mut blocks = Vec::new();
        for x in 0..4 {
            for z in 0..3 {
                blocks.push(Placement {
                    pos: p(x, 64, z),
                    block: "stone".into(),
                });
            }
        }
        blocks.push(Placement {
            pos: p(10, 64, 10),
            block: "dirt".into(),
        });
        // Duplicate: last wins.
        blocks.push(Placement {
            pos: p(0, 64, 0),
            block: "gold_block".into(),
        });
        for e in BOTH {
            let s = Shape::Blocks {
                blocks: blocks.clone(),
            };
            let plan = compile(e, std::slice::from_ref(&s)).unwrap();
            assert_eq!(plan.blocks, 13);
            assert!(plan.commands.len() <= 4, "{:?}", plan.commands);
            assert!(
                plan.commands
                    .iter()
                    .any(|c| c.starts_with("setblock 10 64 10"))
            );
            let mut expect = HashMap::new();
            for pl in &blocks {
                expect.insert(pl.pos, BlockState::new(&pl.block));
            }
            assert_matches(e, &s, &expect);
        }
    }

    #[test]
    fn sparse_cover_fallback() {
        let cells = vec![
            p(0, 0, 0),
            p(1, 0, 0),
            p(5000, 3000, 5000),
            p(0, 0, 1),
            p(1, 0, 1),
        ];
        let boxes = cover_sparse(&cells);
        assert_eq!(boxes.len(), 2);
        let boxes = cover(&cells);
        assert_eq!(boxes.len(), 2);
    }

    #[test]
    fn samples_reflect_overrides() {
        let shapes = vec![
            Shape::Box {
                from: p(0, 0, 0),
                to: p(9, 0, 0),
                block: "stone".into(),
            },
            Shape::Box {
                from: p(5, 0, 0),
                to: p(9, 0, 0),
                block: "dirt".into(),
            },
        ];
        let s = samples(&shapes, 200).unwrap();
        assert_eq!(s.len(), 10);
        for (q, b) in s {
            let want = if q.x >= 5 {
                "minecraft:dirt"
            } else {
                "minecraft:stone"
            };
            assert_eq!(b.name, want);
        }
        let s = samples(&shapes, 3).unwrap();
        assert!(s.len() <= 3 && !s.is_empty());
    }

    #[test]
    fn oversized_shape_rejected() {
        assert!(
            compile(
                Edition::Java,
                &[Shape::Sphere {
                    center: p(0, 0, 0),
                    radius: 1000,
                    block: "stone".into(),
                    hollow: false
                }]
            )
            .is_err()
        );
    }
}
