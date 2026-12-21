//! Sponge Schematic files (`.schem`): gzip-compressed NBT, the format WorldEdit, FAWE, Litematica
//! converters and most schematic sites exchange.
//!
//! Specification: <https://github.com/SpongePowered/Schematic-Specification> (`versions/
//! schematic-2.md` and `schematic-3.md`). What this module relies on:
//!
//! - Version 3: the root is a compound (name ignored, normally empty) holding one compound
//!   `Schematic` with `Version` (int, 3), `DataVersion` (int), optional `Metadata` (`Name`,
//!   `Author`, `Date` as epoch milliseconds), `Width`/`Height`/`Length` (shorts read as unsigned,
//!   the x/y/z size), optional `Offset` (int[3]), and `Blocks`: `Palette` (compound: block state
//!   string to int index), `Data` (byte array of unsigned LEB128 varints, one palette index per
//!   block) and optional `BlockEntities` (list). `Entities` (list) and `Biomes` are optional.
//! - Version 2 (and the close version 1): the same fields directly in the root compound
//!   (normally named `Schematic`), with `Palette`, `BlockData` and `BlockEntities` (version 1:
//!   `TileEntities`) at the top level; `PaletteMax` is informational.
//! - Block index of (x, y, z) relative to the schematic's minimum corner: `x + z * Width + y *
//!   Width * Length`. Palette keys are `namespace:name[key=value,...]`.
//!
//! Reading accepts gzip (any deflate block type, several members) or raw NBT, versions 1 to 3.
//! Writing produces version 3 with gzip at flate2's default level, no block entities, entities
//! or biomes, and `Offset` `[0, 0, 0]`. Legacy MCEdit `.schematic` files (numeric block ids) and
//! palette-less version 2 files (global ids) are refused with an explanation.

use crate::BlockState;
use crate::nbt::{self, Value};
use std::collections::HashMap;
use std::io::{Read, Write};

/// Largest compressed file read.
pub const MAX_FILE_BYTES: u64 = 32 << 20;
/// Largest decompressed NBT accepted (a gzip bomb guard).
pub const MAX_NBT_BYTES: u64 = 256 << 20;

/// A structure: a box of block states plus counts of what the file carried besides blocks.
#[derive(Debug, Clone, PartialEq)]
pub struct Schematic {
    /// Size along x, y, z (Width, Height, Length).
    pub size: [u32; 3],
    /// The file's `Offset` (a paste hint; not used by this crate's paste anchor).
    pub offset: [i32; 3],
    /// Minecraft data version the blocks were saved with (0 if the file had none).
    pub data_version: i32,
    /// Format version read (1, 2 or 3).
    pub format_version: i32,
    pub name: Option<String>,
    pub author: Option<String>,
    /// Epoch milliseconds.
    pub date: Option<i64>,
    /// Distinct block states; `blocks` indexes it.
    pub palette: Vec<BlockState>,
    /// One palette index per block, `x + z * size[0] + y * size[0] * size[2]`.
    pub blocks: Vec<u32>,
    /// Block entities in the file (chest contents, sign text, ...): counted, not kept.
    pub block_entities: usize,
    /// Entities in the file: counted, not kept.
    pub entities: usize,
}

impl Schematic {
    /// Number of blocks in the box.
    pub fn volume(&self) -> u64 {
        self.size.iter().map(|&v| v as u64).product()
    }

    pub fn index(&self, x: u32, y: u32, z: u32) -> usize {
        (x + z * self.size[0]) as usize + y as usize * (self.size[0] * self.size[2]) as usize
    }

    /// Block at a position relative to the minimum corner.
    pub fn block(&self, x: u32, y: u32, z: u32) -> &BlockState {
        &self.palette[self.blocks[self.index(x, y, z)] as usize]
    }

    /// Blocks that are not air.
    pub fn solid_count(&self) -> u64 {
        let air: Vec<bool> = self.palette.iter().map(BlockState::is_air).collect();
        self.blocks.iter().filter(|&&i| !air[i as usize]).count() as u64
    }

    /// Build from a block function over a box (palette in first-seen order).
    pub fn from_fn(size: [u32; 3], mut f: impl FnMut(u32, u32, u32) -> BlockState) -> Schematic {
        let mut palette: Vec<BlockState> = Vec::new();
        let mut lookup: HashMap<BlockState, u32> = HashMap::new();
        let mut blocks = Vec::with_capacity(size.iter().map(|&v| v as usize).product());
        for y in 0..size[1] {
            for z in 0..size[2] {
                for x in 0..size[0] {
                    let b = f(x, y, z);
                    let i = match lookup.get(&b) {
                        Some(&i) => i,
                        None => {
                            let i = palette.len() as u32;
                            lookup.insert(b.clone(), i);
                            palette.push(b);
                            i
                        }
                    };
                    blocks.push(i);
                }
            }
        }
        Schematic {
            size,
            offset: [0; 3],
            data_version: 0,
            format_version: 3,
            name: None,
            author: None,
            date: None,
            palette,
            blocks,
            block_entities: 0,
            entities: 0,
        }
    }
}

fn varints(data: &[i8], count: usize) -> Result<Vec<u32>, String> {
    let mut out = Vec::with_capacity(count);
    let mut value: u32 = 0;
    let mut shift = 0;
    for &b in data {
        let b = b as u8;
        if shift >= 32 {
            return Err("block data has a varint longer than 5 bytes".into());
        }
        value |= ((b & 0x7f) as u32) << shift;
        if b & 0x80 == 0 {
            out.push(value);
            value = 0;
            shift = 0;
        } else {
            shift += 7;
        }
    }
    if shift != 0 {
        return Err("block data ends inside a varint".into());
    }
    if out.len() != count {
        return Err(format!(
            "block data has {} entries; Width * Height * Length is {count}",
            out.len()
        ));
    }
    Ok(out)
}

fn write_varints(values: &[u32]) -> Vec<i8> {
    let mut out = Vec::with_capacity(values.len());
    for &v in values {
        let mut v = v;
        loop {
            if v < 0x80 {
                out.push(v as u8 as i8);
                break;
            }
            out.push(((v & 0x7f) as u8 | 0x80) as i8);
            v >>= 7;
        }
    }
    out
}

fn decompress(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::MultiGzDecoder::new(bytes)
            .take(MAX_NBT_BYTES + 1)
            .read_to_end(&mut out)
            .map_err(|e| format!("gzip: {e}"))?;
        if out.len() as u64 > MAX_NBT_BYTES {
            return Err(format!(
                "decompresses to more than {MAX_NBT_BYTES} bytes; refusing"
            ));
        }
        Ok(out)
    } else {
        Ok(bytes.to_vec())
    }
}

fn field<'a>(c: &'a Value, key: &str) -> Result<&'a Value, String> {
    c.get(key).ok_or_else(|| format!("missing field {key}"))
}

fn int(c: &Value, key: &str) -> Result<i64, String> {
    field(c, key)?
        .as_i64()
        .ok_or_else(|| format!("field {key} is not an integer"))
}

fn list_len(c: &Value, key: &str) -> usize {
    match c.get(key) {
        Some(Value::List(_, items)) => items.len(),
        _ => 0,
    }
}

/// Decode a `.schem` file (gzip or raw NBT).
pub fn read(bytes: &[u8]) -> Result<Schematic, String> {
    let raw = decompress(bytes)?;
    let (_, root, _) = nbt::read_named(&raw).map_err(|e| format!("nbt: {e}"))?;
    if !matches!(root, Value::Compound(_)) {
        return Err("the root tag is not a compound".into());
    }
    // Version 3 nests everything in `Schematic`; versions 1 and 2 use the root.
    let s = match root.get("Schematic") {
        Some(inner @ Value::Compound(_)) => inner,
        _ => &root,
    };
    if s.get("Version").is_none()
        && s.get("Blocks")
            .is_some_and(|b| matches!(b, Value::ByteArray(_)))
    {
        return Err(
            "this is a legacy MCEdit .schematic (numeric block ids from before 1.13); only \
             Sponge .schem files are supported"
                .into(),
        );
    }
    let version = int(s, "Version")? as i32;
    let size = [
        int(s, "Width")? as u16 as u32,
        int(s, "Height")? as u16 as u32,
        int(s, "Length")? as u16 as u32,
    ];
    let offset = match s.get("Offset") {
        Some(Value::IntArray(a)) if a.len() == 3 => [a[0], a[1], a[2]],
        _ => [0; 3],
    };
    let data_version = s.get("DataVersion").and_then(Value::as_i64).unwrap_or(0) as i32;
    let (container, data_key, be_key) = match version {
        3 => (field(s, "Blocks")?, "Data", "BlockEntities"),
        2 => (s, "BlockData", "BlockEntities"),
        1 => (s, "BlockData", "TileEntities"),
        v => {
            return Err(format!(
                "schematic format version {v} is not supported (1 to 3 are)"
            ));
        }
    };
    let Some(Value::Compound(entries)) = container.get("Palette") else {
        return Err(
            "the schematic has no block palette (it would need the global block id table of \
             its game version, which is not supported)"
                .into(),
        );
    };
    let mut by_index: HashMap<u32, BlockState> = HashMap::new();
    for (key, v) in entries {
        let i = v
            .as_i64()
            .filter(|i| (0..=u32::MAX as i64).contains(i))
            .ok_or_else(|| format!("palette entry {key:?} has no valid index"))?;
        let state = BlockState::parse(key)
            .ok_or_else(|| format!("palette entry {key:?} is not a block state"))?;
        if by_index.insert(i as u32, state).is_some() {
            return Err(format!("palette index {i} is used twice"));
        }
    }
    let volume = size.iter().map(|&v| v as usize).product::<usize>();
    let data = match container.get(data_key) {
        Some(Value::ByteArray(d)) => d,
        _ => return Err(format!("missing byte array {data_key}")),
    };
    let indices = varints(data, volume)?;
    // Renumber to a dense palette in the file's index order.
    let mut order: Vec<(u32, BlockState)> = by_index.into_iter().collect();
    order.sort_by_key(|(i, _)| *i);
    let remap: HashMap<u32, u32> = order
        .iter()
        .enumerate()
        .map(|(j, (i, _))| (*i, j as u32))
        .collect();
    let palette: Vec<BlockState> = order.into_iter().map(|(_, b)| b).collect();
    let blocks = indices
        .into_iter()
        .enumerate()
        .map(|(n, i)| {
            remap
                .get(&i)
                .copied()
                .ok_or_else(|| format!("block {n} uses palette index {i}, which the palette lacks"))
        })
        .collect::<Result<Vec<u32>, String>>()?;
    let meta = s.get("Metadata");
    let meta_str = |k: &str| {
        meta.and_then(|m| m.get(k))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    Ok(Schematic {
        size,
        offset,
        data_version,
        format_version: version,
        name: meta_str("Name"),
        author: meta_str("Author"),
        date: meta.and_then(|m| m.get("Date")).and_then(Value::as_i64),
        palette,
        blocks,
        block_entities: list_len(container, be_key),
        entities: list_len(s, "Entities"),
    })
}

/// Encode as a gzip-compressed version 3 `.schem`.
pub fn write(s: &Schematic) -> Result<Vec<u8>, String> {
    if s.size.iter().any(|&v| v == 0 || v > u16::MAX as u32) {
        return Err(format!("size {:?} is outside 1..=65535", s.size));
    }
    if s.blocks.len() as u64 != s.volume() {
        return Err("block count does not match the size".into());
    }
    let palette = Value::Compound(
        s.palette
            .iter()
            .enumerate()
            .map(|(i, b)| (b.to_string(), Value::Int(i as i32)))
            .collect(),
    );
    let mut metadata = Vec::new();
    if let Some(n) = &s.name {
        metadata.push(("Name".to_string(), Value::String(n.clone())));
    }
    if let Some(a) = &s.author {
        metadata.push(("Author".to_string(), Value::String(a.clone())));
    }
    if let Some(d) = s.date {
        metadata.push(("Date".to_string(), Value::Long(d)));
    }
    let mut schem = vec![
        ("Version".to_string(), Value::Int(3)),
        ("DataVersion".to_string(), Value::Int(s.data_version)),
    ];
    if !metadata.is_empty() {
        schem.push(("Metadata".into(), Value::Compound(metadata)));
    }
    schem.extend([
        ("Width".to_string(), Value::Short(s.size[0] as u16 as i16)),
        ("Height".to_string(), Value::Short(s.size[1] as u16 as i16)),
        ("Length".to_string(), Value::Short(s.size[2] as u16 as i16)),
        ("Offset".to_string(), Value::IntArray(s.offset.to_vec())),
        (
            "Blocks".to_string(),
            Value::Compound(vec![
                ("Palette".into(), palette),
                ("Data".into(), Value::ByteArray(write_varints(&s.blocks))),
            ]),
        ),
    ]);
    let root = Value::Compound(vec![("Schematic".into(), Value::Compound(schem))]);
    let mut raw = Vec::new();
    nbt::write_named(&mut raw, "", &root);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).map_err(|e| e.to_string())?;
    gz.finish().map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn gzip(raw: &[u8]) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(raw).unwrap();
        gz.finish().unwrap()
    }

    /// A 3x2x2 house corner: stone floor, a north-facing oak stair and an oak log on top.
    pub fn sample() -> Schematic {
        Schematic::from_fn([3, 2, 2], |x, y, z| match (x, y, z) {
            (_, 0, _) => BlockState::new("stone"),
            (0, 1, 0) => BlockState::new("oak_stairs")
                .with("facing", "north")
                .with("half", "bottom")
                .with("shape", "straight")
                .with("waterlogged", "false"),
            (2, 1, 1) => BlockState::new("oak_log").with("axis", "x"),
            _ => BlockState::air(),
        })
    }

    #[test]
    fn v3_round_trip_and_layout() {
        let mut s = sample();
        s.data_version = 5141;
        s.name = Some("corner".into());
        s.date = Some(1_766_000_000_000);
        let bytes = write(&s).unwrap();
        assert_eq!(&bytes[..2], &[0x1f, 0x8b]);
        let back = read(&bytes).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.block(0, 1, 0).name, "minecraft:oak_stairs");
        assert_eq!(back.block(2, 1, 1).properties["axis"], "x");
        assert_eq!(back.solid_count(), 8);

        // The NBT is laid out as the specification says.
        let raw = decompress(&bytes).unwrap();
        let (name, root, _) = nbt::read_named(&raw).unwrap();
        assert_eq!(name, "");
        let sc = root.get("Schematic").unwrap();
        assert_eq!(sc.get("Version"), Some(&Value::Int(3)));
        assert_eq!(sc.get("Width"), Some(&Value::Short(3)));
        assert_eq!(sc.get("Height"), Some(&Value::Short(2)));
        assert_eq!(sc.get("Length"), Some(&Value::Short(2)));
        let blocks = sc.get("Blocks").unwrap();
        let pal = blocks.get("Palette").unwrap();
        assert_eq!(pal.get("minecraft:stone"), Some(&Value::Int(0)));
        assert_eq!(pal.get("minecraft:air"), Some(&Value::Int(2)));
        assert!(
            pal.get(
                "minecraft:oak_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]"
            )
            .is_some()
        );
        // x + z*W + y*W*L: (0,1,0) is entry 6, the stair (palette 1).
        let Some(Value::ByteArray(d)) = blocks.get("Data") else {
            panic!()
        };
        assert_eq!(d.len(), 12);
        assert_eq!(d[6], 1);
        assert_eq!(d[11], 3);
    }

    #[test]
    fn writer_output_uses_dynamic_huffman_and_reader_handles_it() {
        // A large, varied structure so the encoder picks dynamic Huffman codes.
        let s = Schematic::from_fn([40, 20, 40], |x, y, z| {
            let names = ["stone", "dirt", "oak_planks", "glass", "air", "cobblestone"];
            BlockState::new(names[((x * 7 + y * 3 + z * 13 + x * z) % 6) as usize])
        });
        let bytes = write(&s).unwrap();
        // Gzip header is 10 bytes (no optional fields); then the first deflate block header:
        // BFINAL (1 bit), BTYPE (2 bits, 2 = dynamic Huffman).
        assert_eq!(bytes[3], 0, "no optional gzip header fields");
        assert_eq!((bytes[10] >> 1) & 3, 2, "first block is dynamic Huffman");
        assert_eq!(read(&bytes).unwrap(), s);
    }

    /// A version 2 file as WorldEdit 7.2 writes it: root compound `Schematic`, top-level
    /// `Palette`/`BlockData`/`BlockEntities`, a sparse palette index and a multi-byte varint.
    #[test]
    fn reads_version_2_by_hand() {
        let mut palette = vec![
            ("minecraft:air".to_string(), Value::Int(0)),
            (
                "minecraft:chest[facing=west,type=single,waterlogged=false]".into(),
                Value::Int(1),
            ),
        ];
        // Index 300 needs two varint bytes: 0xac 0x02.
        palette.push(("minecraft:gold_block".into(), Value::Int(300)));
        let data: Vec<i8> = [0u8, 1, 0xac, 0x02, 0, 0xac, 0x02, 0]
            .iter()
            .map(|&b| b as i8)
            .collect();
        let root = Value::Compound(vec![
            ("Version".into(), Value::Int(2)),
            ("DataVersion".into(), Value::Int(3953)),
            ("Width".into(), Value::Short(2)),
            ("Height".into(), Value::Short(3)),
            ("Length".into(), Value::Short(1)),
            ("Offset".into(), Value::IntArray(vec![-1, 0, -2])),
            ("PaletteMax".into(), Value::Int(301)),
            ("Palette".into(), Value::Compound(palette)),
            ("BlockData".into(), Value::ByteArray(data)),
            (
                "BlockEntities".into(),
                Value::list(vec![Value::Compound(vec![
                    ("Pos".into(), Value::IntArray(vec![1, 0, 0])),
                    ("Id".into(), Value::String("minecraft:chest".into())),
                ])]),
            ),
            (
                "Metadata".into(),
                Value::Compound(vec![("Name".into(), Value::String("v2".into()))]),
            ),
        ]);
        let mut raw = Vec::new();
        nbt::write_named(&mut raw, "Schematic", &root);
        // Uncompressed works too; gzip is the norm.
        for bytes in [gzip(&raw), raw.clone()] {
            let s = read(&bytes).unwrap();
            assert_eq!(s.format_version, 2);
            assert_eq!(s.size, [2, 3, 1]);
            assert_eq!(s.offset, [-1, 0, -2]);
            assert_eq!(s.data_version, 3953);
            assert_eq!(s.block_entities, 1);
            assert_eq!(s.name.as_deref(), Some("v2"));
            assert_eq!(s.block(1, 0, 0).name, "minecraft:chest");
            assert_eq!(s.block(0, 1, 0).name, "minecraft:gold_block");
            assert_eq!(s.block(0, 2, 0).name, "minecraft:gold_block");
            assert_eq!(s.block(1, 2, 0), &BlockState::air());
            assert_eq!(s.block(1, 1, 0), &BlockState::air());
            assert_eq!(s.palette.len(), 3);
        }
    }

    /// A version 3 file built by hand (not by our writer): name of the root and order of fields
    /// differ, entities and biomes present.
    #[test]
    fn reads_version_3_by_hand() {
        let root = Value::Compound(vec![(
            "Schematic".into(),
            Value::Compound(vec![
                ("DataVersion".into(), Value::Int(4189)),
                ("Version".into(), Value::Int(3)),
                ("Length".into(), Value::Short(1)),
                ("Height".into(), Value::Short(1)),
                ("Width".into(), Value::Short(2)),
                (
                    "Blocks".into(),
                    Value::Compound(vec![
                        (
                            "Palette".into(),
                            Value::Compound(vec![
                                ("minecraft:stone".into(), Value::Int(1)),
                                ("minecraft:dirt".into(), Value::Int(0)),
                            ]),
                        ),
                        ("Data".into(), Value::ByteArray(vec![1, 0])),
                        ("BlockEntities".into(), Value::List(nbt::TAG_END, vec![])),
                    ]),
                ),
                (
                    "Biomes".into(),
                    Value::Compound(vec![
                        (
                            "Palette".into(),
                            Value::Compound(vec![("minecraft:plains".into(), Value::Int(0))]),
                        ),
                        ("Data".into(), Value::ByteArray(vec![0, 0])),
                    ]),
                ),
                (
                    "Entities".into(),
                    Value::list(vec![Value::Compound(vec![
                        ("Pos".into(), Value::list(vec![Value::Double(0.5); 3])),
                        ("Id".into(), Value::String("minecraft:armor_stand".into())),
                    ])]),
                ),
            ]),
        )]);
        let mut raw = Vec::new();
        nbt::write_named(&mut raw, "", &root);
        let s = read(&gzip(&raw)).unwrap();
        assert_eq!(s.size, [2, 1, 1]);
        assert_eq!(s.block(0, 0, 0).name, "minecraft:stone");
        assert_eq!(s.block(1, 0, 0).name, "minecraft:dirt");
        assert_eq!(s.entities, 1);
        assert_eq!(s.block_entities, 0);
    }

    #[test]
    fn malformed_files_are_errors() {
        let ok = write(&sample()).unwrap();
        let raw = decompress(&ok).unwrap();
        for cut in [0, 1, 5, raw.len() / 2, raw.len() - 1] {
            assert!(read(&raw[..cut]).is_err(), "cut {cut}");
        }
        assert!(read(&ok[..ok.len() / 2]).is_err());
        let with = |fields: Vec<(&str, Value)>| {
            let root = Value::Compound(
                fields
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            );
            let mut raw = Vec::new();
            nbt::write_named(&mut raw, "Schematic", &root);
            read(&raw).unwrap_err()
        };
        let dims = || {
            vec![
                ("Width", Value::Short(1)),
                ("Height", Value::Short(1)),
                ("Length", Value::Short(2)),
            ]
        };
        let pal = || Value::Compound(vec![("minecraft:stone".into(), Value::Int(0))]);
        let mut f = dims();
        f.push(("Version", Value::Int(2)));
        f.push(("Palette", pal()));
        f.push(("BlockData", Value::ByteArray(vec![0])));
        assert!(with(f).contains("Width * Height * Length is 2"));
        let mut f = dims();
        f.push(("Version", Value::Int(2)));
        f.push(("Palette", pal()));
        f.push(("BlockData", Value::ByteArray(vec![0, 5])));
        assert!(with(f).contains("palette lacks"));
        let mut f = dims();
        f.push(("Version", Value::Int(2)));
        f.push(("BlockData", Value::ByteArray(vec![0, 0])));
        assert!(with(f).contains("no block palette"));
        let mut f = dims();
        f.push(("Version", Value::Int(4)));
        assert!(with(f).contains("version 4"));
        let mut f = dims();
        f.push(("Blocks", Value::ByteArray(vec![1, 1])));
        f.push(("Materials", Value::String("Alpha".into())));
        assert!(with(f).contains("legacy MCEdit"));
        let mut f = dims();
        f.push(("Version", Value::Int(2)));
        f.push(("Palette", pal()));
        f.push(("BlockData", Value::ByteArray(vec![0, -1])));
        assert!(with(f).contains("inside a varint"));
    }

    #[test]
    fn varint_codec() {
        let v = vec![0, 1, 127, 128, 300, 16384, u32::MAX];
        assert_eq!(varints(&write_varints(&v), v.len()).unwrap(), v);
        assert_eq!(write_varints(&[300]), vec![0xac_u8 as i8, 0x02]);
    }
}
