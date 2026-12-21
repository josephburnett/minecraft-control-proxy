//! Saved structures: a directory of `.schem` files, capturing a region of the world model into
//! one, and turning one into build shapes for pasting.
//!
//! **Names.** A structure's name is its file name without `.schem`. Names may not contain path
//! separators, NUL or control characters, may not start with a dot (so no `..` and no hidden
//! files) and are at most 100 characters; a trailing `.schem` is accepted and dropped. Anything
//! else a downloaded file is called by (spaces, brackets, capitals) works.
//!
//! **Paste order.** Blocks are placed in phases so that blocks needing support find it:
//!
//! 1. air from the file, when `skip_air` is off (clears the site first);
//! 2. everything not listed below (full blocks, stairs, slabs, glass, leaves, ...);
//! 3. blocks that fall (sand, gravel, concrete powder, anvils, ...), bottom layer first;
//! 4. blocks attached to or standing on others (torches, lanterns, ladders, vines, buttons,
//!    levers, signs, banners, carpets, pressure plates, rails, redstone, plants, candles, snow
//!    layers, ...), bottom layer first;
//! 5. two-block blocks (doors, beds, tall plants: anything with `half=lower/upper` or
//!    `part=foot/head`), one `setblock` per half with each half followed directly by its partner,
//!    so no other change lands between them;
//! 6. fluids (water, lava, bubble columns), last so they do not flow before the walls exist.
//!
//! Phases 1, 2, 3, 4 and 6 are merged into as few `/fill`s as the build compiler finds.

use crate::build::{Placement, Shape};
use crate::schematic::{self, Schematic};
use crate::transform::Transform;
use crate::{BlockPos, BlockState, Dimension, Error, World};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Largest structure saved or pasted (blocks in its box, air included).
pub const MAX_STRUCTURE_VOLUME: u64 = 1 << 20;

/// File extension of structure files.
pub const EXTENSION: &str = "schem";

/// Check and normalize a structure name (see the module documentation).
pub fn sanitize(name: &str) -> Result<String, Error> {
    let mut n = name.trim();
    if let Some(cut) = n
        .len()
        .checked_sub(6)
        .filter(|&i| i > 0 && n.is_char_boundary(i))
        && n[cut..].eq_ignore_ascii_case(".schem")
    {
        n = n[..cut].trim_end();
    }
    let bad = |why: &str| Err(Error::Invalid(format!("structure name {name:?} {why}")));
    if n.is_empty() {
        return bad("is empty");
    }
    if n.chars().count() > 100 {
        return bad("is longer than 100 characters");
    }
    if n.starts_with('.') {
        return bad("starts with a dot");
    }
    if let Some(c) = n
        .chars()
        .find(|c| matches!(c, '/' | '\\' | ':' | '\0') || c.is_control())
    {
        return bad(&format!("contains {c:?}"));
    }
    Ok(n.to_string())
}

/// The directory of structure files.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

/// One file in the store, as `structure_list` reports it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Entry {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<[u32; 3]>,
    /// Non-air blocks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocks: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub palette: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_version: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format_version: Option<i32>,
    #[serde(skip_serializing_if = "is_zero")]
    pub block_entities: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub entities: usize,
    pub bytes: u64,
    /// Why the file could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Store {
        Store { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path of a structure's file (the name is sanitized).
    pub fn path(&self, name: &str) -> Result<PathBuf, Error> {
        Ok(self.dir.join(format!("{}.{EXTENSION}", sanitize(name)?)))
    }

    /// Write a structure; refuses to replace an existing file unless `overwrite`.
    pub fn save(&self, name: &str, s: &Schematic, overwrite: bool) -> Result<PathBuf, Error> {
        let path = self.path(name)?;
        let bytes = schematic::write(s).map_err(Error::Invalid)?;
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| Error::Io(format!("{}: {e}", self.dir.display())))?;
        if !overwrite && path.exists() {
            return Err(Error::Invalid(format!(
                "structure {:?} exists ({}); pass overwrite to replace it",
                sanitize(name)?,
                path.display()
            )));
        }
        // Write beside it and rename, so a failed write never leaves half a file.
        let tmp = path.with_extension("schem.tmp");
        std::fs::write(&tmp, &bytes).map_err(|e| Error::Io(format!("{}: {e}", tmp.display())))?;
        std::fs::rename(&tmp, &path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        Ok(path)
    }

    fn read_file(path: &Path) -> Result<Schematic, String> {
        let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
        if meta.len() > schematic::MAX_FILE_BYTES {
            return Err(format!(
                "file is {} bytes; the limit is {}",
                meta.len(),
                schematic::MAX_FILE_BYTES
            ));
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        schematic::read(&bytes)
    }

    /// Read a structure by name.
    pub fn load(&self, name: &str) -> Result<Schematic, Error> {
        let wanted = sanitize(name)?;
        // The listed file of that name (any case of the extension), else the canonical path.
        let path = match self.files().into_iter().find(|(n, _)| *n == wanted) {
            Some((_, p)) => p,
            None => self.path(name)?,
        };
        if !path.exists() {
            let known: Vec<String> = self.names().into_iter().take(30).collect();
            return Err(Error::Invalid(format!(
                "no structure {:?} in {}; structures: {}",
                sanitize(name)?,
                self.dir.display(),
                if known.is_empty() {
                    "none".to_string()
                } else {
                    known.join(", ")
                }
            )));
        }
        Store::read_file(&path).map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))
    }

    fn files(&self) -> Vec<(String, PathBuf)> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<(String, PathBuf)> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
            })
            .filter_map(|p| {
                let stem = p.file_stem()?.to_str()?.to_string();
                // Only files a name can address.
                (sanitize(&stem).ok()? == stem).then_some((stem, p))
            })
            .collect();
        out.sort();
        out
    }

    /// Names of the structures in the directory.
    pub fn names(&self) -> Vec<String> {
        self.files().into_iter().map(|(n, _)| n).collect()
    }

    /// Every structure with its size and counts (unreadable files carry an error).
    pub fn list(&self) -> Vec<Entry> {
        self.files()
            .into_iter()
            .map(|(name, path)| {
                let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                match Store::read_file(&path) {
                    Ok(s) => Entry {
                        name,
                        size: Some(s.size),
                        blocks: Some(s.solid_count()),
                        palette: Some(s.palette.len()),
                        data_version: Some(s.data_version),
                        format_version: Some(s.format_version),
                        block_entities: s.block_entities,
                        entities: s.entities,
                        bytes,
                        error: None,
                    },
                    Err(e) => Entry {
                        name,
                        size: None,
                        blocks: None,
                        palette: None,
                        data_version: None,
                        format_version: None,
                        block_entities: 0,
                        entities: 0,
                        bytes,
                        error: Some(e),
                    },
                }
            })
            .collect()
    }
}

/// Copy the inclusive box between two corners out of the world model. Fails if any block is
/// not loaded or unknown to the registry, or the box is larger than [`MAX_STRUCTURE_VOLUME`].
pub fn capture(
    world: &World,
    dimension: &Dimension,
    a: BlockPos,
    b: BlockPos,
) -> Result<Schematic, Error> {
    let min = BlockPos::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z));
    let max = BlockPos::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z));
    let size = [
        (max.x as i64 - min.x as i64 + 1) as u64,
        (max.y as i64 - min.y as i64 + 1) as u64,
        (max.z as i64 - min.z as i64 + 1) as u64,
    ];
    let volume: u64 = size.iter().product();
    if volume > MAX_STRUCTURE_VOLUME {
        return Err(Error::Invalid(format!(
            "the box is {}x{}x{} = {volume} blocks; the limit is {MAX_STRUCTURE_VOLUME}",
            size[0], size[1], size[2]
        )));
    }
    let size = size.map(|v| v as u32);
    let mut unloaded: Option<BlockPos> = None;
    let mut unknown: Option<(BlockPos, BlockState)> = None;
    let s = Schematic::from_fn(size, |x, y, z| {
        let p = min.offset(x as i32, y as i32, z as i32);
        match world.block_at(dimension, p) {
            Some(b) if b.name == "minecraft:unknown" => {
                unknown.get_or_insert((p, b));
                BlockState::air()
            }
            Some(b) => b,
            None => {
                unloaded.get_or_insert(p);
                BlockState::air()
            }
        }
    });
    if let Some(p) = unloaded {
        return Err(Error::Precondition(format!(
            "block {} {} {} is not loaded (outside the loaded chunks or the world's height); \
             go closer or save a smaller box",
            p.x, p.y, p.z
        )));
    }
    if let Some((p, b)) = unknown {
        return Err(Error::Precondition(format!(
            "block {} {} {} is {b}, a state the proxy's block data does not know",
            p.x, p.y, p.z
        )));
    }
    Ok(s)
}

/// Placement phase of a block (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Phase {
    Air,
    Solid,
    Falling,
    Attached,
    Pair,
    Fluid,
}

fn short(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

const FALLING: &[&str] = &[
    "sand",
    "red_sand",
    "gravel",
    "suspicious_sand",
    "suspicious_gravel",
    "anvil",
    "chipped_anvil",
    "damaged_anvil",
    "dragon_egg",
    "scaffolding",
];

const ATTACHED_EXACT: &[&str] = &[
    "ladder",
    "vine",
    "lever",
    "redstone_wire",
    "repeater",
    "comparator",
    "tripwire",
    "tripwire_hook",
    "lantern",
    "soul_lantern",
    "bell",
    "snow",
    "cocoa",
    "sugar_cane",
    "cactus",
    "bamboo",
    "bamboo_sapling",
    "kelp",
    "kelp_plant",
    "seagrass",
    "sea_pickle",
    "lily_pad",
    "glow_lichen",
    "sculk_vein",
    "resin_clump",
    "pointed_dripstone",
    "big_dripleaf",
    "big_dripleaf_stem",
    "spore_blossom",
    "hanging_roots",
    "pale_hanging_moss",
    "cave_vines",
    "cave_vines_plant",
    "weeping_vines",
    "weeping_vines_plant",
    "twisting_vines",
    "twisting_vines_plant",
    "pink_petals",
    "wildflowers",
    "leaf_litter",
    "frogspawn",
    "turtle_egg",
    "fire",
    "soul_fire",
    "dandelion",
    "poppy",
    "blue_orchid",
    "allium",
    "azure_bluet",
    "oxeye_daisy",
    "cornflower",
    "lily_of_the_valley",
    "wither_rose",
    "torchflower",
    "open_eyeblossom",
    "closed_eyeblossom",
    "short_grass",
    "fern",
    "dead_bush",
    "bush",
    "firefly_bush",
    "short_dry_grass",
    "tall_dry_grass",
    "crimson_fungus",
    "warped_fungus",
    "crimson_roots",
    "warped_roots",
    "nether_sprouts",
    "wheat",
    "carrots",
    "potatoes",
    "beetroots",
    "melon_stem",
    "pumpkin_stem",
    "attached_melon_stem",
    "attached_pumpkin_stem",
    "sweet_berry_bush",
    "nether_wart",
    "torchflower_crop",
    "pitcher_crop",
    "mangrove_propagule",
    "chorus_plant",
    "chorus_flower",
    "amethyst_cluster",
    "candle",
    "end_rod",
    "lightning_rod",
    "chain",
    "iron_chain",
];

const ATTACHED_SUFFIX: &[&str] = &[
    "torch",
    "_lantern",
    "_button",
    "_sign",
    "_banner",
    "_carpet",
    "_pressure_plate",
    "rail",
    "_sapling",
    "_tulip",
    "_mushroom",
    "_candle",
    "_amethyst_bud",
    "_coral",
    "_coral_fan",
    "_chain",
];

/// Which phase a block is placed in.
pub fn phase(b: &BlockState) -> Phase {
    if b.is_air() {
        return Phase::Air;
    }
    let n = short(&b.name);
    if matches!(n, "water" | "lava" | "bubble_column") {
        return Phase::Fluid;
    }
    let half = b.properties.get("half").map(String::as_str);
    let part = b.properties.get("part").map(String::as_str);
    if matches!(half, Some("lower" | "upper")) || matches!(part, Some("foot" | "head")) {
        return Phase::Pair;
    }
    if FALLING.contains(&n) || n.ends_with("_concrete_powder") {
        return Phase::Falling;
    }
    if ATTACHED_EXACT.contains(&n) || ATTACHED_SUFFIX.iter().any(|s| n.ends_with(s)) {
        return Phase::Attached;
    }
    Phase::Solid
}

/// The other half of a two-block block, if the state says where it is.
fn partner(pos: BlockPos, b: &BlockState) -> Option<BlockPos> {
    match b.properties.get("half").map(String::as_str) {
        Some("lower") => return Some(pos.offset(0, 1, 0)),
        Some("upper") => return Some(pos.offset(0, -1, 0)),
        _ => {}
    }
    let (dx, dz) = match b.properties.get("facing").map(String::as_str)? {
        "north" => (0, -1),
        "south" => (0, 1),
        "east" => (1, 0),
        "west" => (-1, 0),
        _ => return None,
    };
    // Beds: the head is one block from the foot in the facing direction.
    match b.properties.get("part").map(String::as_str)? {
        "foot" => Some(pos.offset(dx, 0, dz)),
        "head" => Some(pos.offset(-dx, 0, -dz)),
        _ => None,
    }
}

/// What pasting a structure will do.
#[derive(Debug, Clone, PartialEq)]
pub struct PastePlan {
    /// Shapes in placement order, for [`crate::build::compile`].
    pub shapes: Vec<Shape>,
    /// Blocks placed (air included when `skip_air` is off).
    pub placed: u64,
    /// Air in the file left out (`skip_air`).
    pub skipped_air: u64,
    /// The box the structure occupies after the transform: minimum and maximum corner.
    pub min: BlockPos,
    pub max: BlockPos,
    /// Blocks per phase, for the report.
    pub phases: BTreeMap<String, u64>,
}

fn placements(cells: &[(BlockPos, &BlockState)]) -> Shape {
    Shape::Blocks {
        blocks: cells
            .iter()
            .map(|(pos, b)| Placement {
                pos: *pos,
                block: b.to_string(),
            })
            .collect(),
    }
}

/// Plan a paste: the structure transformed, with its minimum corner at `origin`.
pub fn plan(
    s: &Schematic,
    t: Transform,
    origin: BlockPos,
    skip_air: bool,
) -> Result<PastePlan, Error> {
    if s.volume() > MAX_STRUCTURE_VOLUME {
        return Err(Error::Invalid(format!(
            "the structure is {}x{}x{} = {} blocks; the limit is {MAX_STRUCTURE_VOLUME}",
            s.size[0],
            s.size[1],
            s.size[2],
            s.volume()
        )));
    }
    let tsize = t.size(s.size);
    let palette: Vec<BlockState> = s.palette.iter().map(|b| t.block(b)).collect();
    let phases_of: Vec<Phase> = palette.iter().map(phase).collect();
    let mut by_phase: HashMap<Phase, Vec<(BlockPos, &BlockState)>> = HashMap::new();
    let mut skipped_air = 0;
    for y in 0..s.size[1] {
        for z in 0..s.size[2] {
            for x in 0..s.size[0] {
                let i = s.blocks[s.index(x, y, z)] as usize;
                let ph = phases_of[i];
                if ph == Phase::Air && skip_air {
                    skipped_air += 1;
                    continue;
                }
                let (tx, ty, tz) = t.position(s.size, (x, y, z));
                let pos = origin.offset(tx as i32, ty as i32, tz as i32);
                by_phase.entry(ph).or_default().push((pos, &palette[i]));
            }
        }
    }
    let mut shapes = Vec::new();
    let mut phases = BTreeMap::new();
    let mut placed = 0;
    for ph in [
        Phase::Air,
        Phase::Solid,
        Phase::Falling,
        Phase::Attached,
        Phase::Pair,
        Phase::Fluid,
    ] {
        let Some(mut cells) = by_phase.remove(&ph) else {
            continue;
        };
        placed += cells.len() as u64;
        phases.insert(format!("{ph:?}").to_lowercase(), cells.len() as u64);
        match ph {
            Phase::Falling | Phase::Attached => {
                // Bottom layer first: each layer is one shape.
                cells.sort_by_key(|(p, _)| (p.y, p.z, p.x));
                for layer in cells.chunk_by(|a, b| a.0.y == b.0.y) {
                    shapes.push(placements(layer));
                }
            }
            Phase::Pair => {
                cells.sort_by_key(|(p, _)| (p.y, p.z, p.x));
                let at: HashMap<BlockPos, &BlockState> = cells.iter().copied().collect();
                let mut done: HashSet<BlockPos> = HashSet::new();
                for &(pos, b) in &cells {
                    if !done.insert(pos) {
                        continue;
                    }
                    shapes.push(placements(&[(pos, b)]));
                    if let Some(q) = partner(pos, b)
                        && let Some(pb) = at.get(&q)
                        && done.insert(q)
                    {
                        shapes.push(placements(&[(q, pb)]));
                    }
                }
            }
            _ => shapes.push(placements(&cells)),
        }
    }
    let max = origin.offset(
        tsize[0] as i32 - 1,
        tsize[1] as i32 - 1,
        tsize[2] as i32 - 1,
    );
    Ok(PastePlan {
        shapes,
        placed,
        skipped_air,
        min: origin,
        max,
        phases,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build;
    use crate::transform::Mirror;
    use crate::{Edition, World};

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "mcbridge-structures-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn names_are_sanitized() {
        assert_eq!(sanitize("house").unwrap(), "house");
        assert_eq!(sanitize(" house.schem ").unwrap(), "house");
        assert_eq!(sanitize("House.SCHEM").unwrap(), "House");
        assert_eq!(sanitize("My House (1)").unwrap(), "My House (1)");
        assert_eq!(sanitize("tower.v2").unwrap(), "tower.v2");
        // A multi-byte name whose last six bytes do not start on a character boundary.
        assert_eq!(sanitize("ééééé").unwrap(), "ééééé");
        assert_eq!(sanitize("маяк.schem").unwrap(), "маяк");
        for bad in [
            "",
            "   ",
            ".schem",
            "../x",
            "..",
            ".",
            ".hidden",
            "a/b",
            "a\\b",
            "/etc/passwd",
            "c:x",
            "a\0b",
            "a\nb",
        ] {
            assert!(sanitize(bad).is_err(), "{bad:?}");
        }
        assert!(sanitize(&"x".repeat(101)).is_err());
        let store = Store::new("/srv/s");
        assert_eq!(
            store.path("a.schem").unwrap(),
            PathBuf::from("/srv/s/a.schem")
        );
        assert!(store.path("../../a").is_err());
    }

    #[test]
    fn store_saves_lists_loads_and_protects_files() {
        let dir = tmpdir("store");
        let store = Store::new(dir.join("nested"));
        assert!(store.list().is_empty());
        let s = crate::schematic::tests::sample();
        let path = store.save("corner", &s, false).unwrap();
        assert!(path.ends_with("nested/corner.schem"));
        assert!(store.save("corner", &s, false).is_err());
        store.save("corner", &s, true).unwrap();
        // A file dropped in by hand with a name the tools did not choose.
        std::fs::copy(&path, dir.join("nested/Downloaded Tower (2).SCHEM")).unwrap();
        std::fs::write(dir.join("nested/broken.schem"), b"not nbt").unwrap();
        std::fs::write(dir.join("nested/notes.txt"), b"x").unwrap();
        std::fs::write(dir.join("nested/.hidden.schem"), b"x").unwrap();
        let list = store.list();
        let names: Vec<&str> = list.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Downloaded Tower (2)", "broken", "corner"]);
        assert_eq!(list[2].size, Some([3, 2, 2]));
        assert_eq!(list[2].blocks, Some(8));
        assert!(list[1].error.is_some());
        assert_eq!(store.load("Downloaded Tower (2)").unwrap(), s);
        let e = store.load("missing").unwrap_err().to_string();
        assert!(
            e.contains("structures: Downloaded Tower (2), broken, corner"),
            "{e}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn house_world() -> (World, Dimension) {
        let w = World::new();
        let d = Dimension::Overworld;
        for x in 0..4 {
            for z in 0..3 {
                w.set_block(&d, p(x, 64, z), BlockState::new("stone"));
                for y in 65..67 {
                    w.set_block(&d, p(x, y, z), BlockState::air());
                }
            }
        }
        w.set_block(
            &d,
            p(1, 65, 0),
            BlockState::new("oak_door")
                .with("facing", "north")
                .with("half", "lower")
                .with("hinge", "left"),
        );
        w.set_block(
            &d,
            p(1, 66, 0),
            BlockState::new("oak_door")
                .with("facing", "north")
                .with("half", "upper")
                .with("hinge", "left"),
        );
        w.set_block(&d, p(3, 65, 2), BlockState::new("torch"));
        w.set_block(&d, p(0, 65, 2), BlockState::new("sand"));
        w.set_block(&d, p(2, 65, 2), BlockState::new("water").with("level", "0"));
        (w, d)
    }

    #[test]
    fn capture_requires_loaded_blocks() {
        let (w, d) = house_world();
        let s = capture(&w, &d, p(3, 66, 2), p(0, 64, 0)).unwrap();
        assert_eq!(s.size, [4, 3, 3]);
        assert_eq!(s.block(0, 0, 0).name, "minecraft:stone");
        assert_eq!(s.block(1, 1, 0).properties["half"], "lower");
        let e = capture(&w, &d, p(0, 64, 0), p(0, 64, 40)).unwrap_err();
        assert!(e.to_string().contains("0 64 16 is not loaded"), "{e}");
        assert!(capture(&w, &d, p(0, 0, 0), p(200, 200, 200)).is_err());
        w.set_block(
            &d,
            p(0, 66, 0),
            BlockState::new("minecraft:unknown").with("state_id", "9"),
        );
        assert!(capture(&w, &d, p(0, 64, 0), p(3, 66, 2)).is_err());
    }

    #[test]
    fn phases() {
        let b = BlockState::new;
        assert_eq!(phase(&b("air")), Phase::Air);
        assert_eq!(phase(&b("stone")), Phase::Solid);
        assert_eq!(phase(&b("oak_stairs").with("half", "top")), Phase::Solid);
        assert_eq!(phase(&b("oak_trapdoor").with("half", "top")), Phase::Solid);
        assert_eq!(phase(&b("red_mushroom_block")), Phase::Solid);
        assert_eq!(phase(&b("sand")), Phase::Falling);
        assert_eq!(phase(&b("lime_concrete_powder")), Phase::Falling);
        for a in [
            "torch",
            "wall_torch",
            "soul_wall_torch",
            "lantern",
            "ladder",
            "oak_button",
            "oak_wall_sign",
            "white_carpet",
            "rail",
            "powered_rail",
            "oak_sapling",
            "red_tulip",
            "red_mushroom",
            "white_candle",
            "brain_coral_fan",
        ] {
            assert_eq!(phase(&b(a)), Phase::Attached, "{a}");
        }
        assert_eq!(phase(&b("oak_door").with("half", "lower")), Phase::Pair);
        assert_eq!(phase(&b("red_bed").with("part", "head")), Phase::Pair);
        assert_eq!(phase(&b("sunflower").with("half", "upper")), Phase::Pair);
        assert_eq!(phase(&b("water")), Phase::Fluid);
    }

    #[test]
    fn paste_plan_orders_phases_and_pairs() {
        let (w, d) = house_world();
        let s = capture(&w, &d, p(0, 64, 0), p(3, 66, 2)).unwrap();
        let plan_ = plan(&s, Transform::default(), p(100, 70, 100), true).unwrap();
        assert_eq!(plan_.min, p(100, 70, 100));
        assert_eq!(plan_.max, p(103, 72, 102));
        assert_eq!(plan_.placed, 12 + 2 + 3);
        assert_eq!(plan_.skipped_air, 36 - 17);
        let compiled = build::compile(Edition::Java, &plan_.shapes).unwrap();
        let c = &compiled.commands;
        let pos = |needle: &str| c.iter().position(|x| x.contains(needle)).unwrap();
        assert!(
            c[0].starts_with("fill 100 70 100 103 70 102 minecraft:stone"),
            "{c:?}"
        );
        assert!(pos("sand") < pos("torch"));
        assert!(pos("torch") < pos("half=lower"));
        // The upper half directly follows the lower.
        assert_eq!(pos("half=upper"), pos("half=lower") + 1);
        assert_eq!(pos("water"), c.len() - 1);
        assert_eq!(plan_.phases["pair"], 2);

        // Without skip_air the site is cleared first.
        let full = plan(&s, Transform::default(), p(0, 0, 0), false).unwrap();
        assert_eq!(full.placed, 36);
        let compiled = build::compile(Edition::Java, &full.shapes).unwrap();
        assert!(compiled.commands[0].contains("minecraft:air"));

        // Rotated 90: the 4x3 footprint becomes 3x4 and the door faces east.
        let t = Transform::new(90, Mirror::None).unwrap();
        let r = plan(&s, t, p(0, 0, 0), true).unwrap();
        assert_eq!(r.max, p(2, 2, 3));
        let compiled = build::compile(Edition::Java, &r.shapes).unwrap();
        // Door at (1, _, 0) moves to (2, _, 1).
        assert!(
            compiled.commands.iter().any(|c| c.starts_with(
                "setblock 2 1 1 minecraft:oak_door[facing=east,half=lower,hinge=left]"
            )),
            "{:?}",
            compiled.commands
        );
    }

    #[test]
    fn pairs_beds() {
        let bed = |part: &str| {
            BlockState::new("red_bed")
                .with("facing", "east")
                .with("part", part)
        };
        let s = Schematic::from_fn([2, 1, 2], |x, _, z| match (x, z) {
            (0, 0) => bed("foot"),
            (1, 0) => bed("head"),
            (0, 1) => bed("head"), // a lone head with no foot: still placed
            _ => BlockState::new("stone"),
        });
        let pl = plan(&s, Transform::default(), p(0, 0, 0), true).unwrap();
        let compiled = build::compile(Edition::Java, &pl.shapes).unwrap();
        let c = &compiled.commands;
        let foot = c.iter().position(|x| x.contains("part=foot")).unwrap();
        assert!(c[foot + 1].starts_with("setblock 1 0 0 ") && c[foot + 1].contains("part=head"));
        assert_eq!(c.iter().filter(|x| x.contains("red_bed")).count(), 3);
    }
}
