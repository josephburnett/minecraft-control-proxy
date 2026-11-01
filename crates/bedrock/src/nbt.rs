//! Bedrock NBT.
//!
//! Two encodings appear on the network:
//! - [`Encoding::Network`] ("network little endian"): `Int` and `Long` are zigzag varints, string
//!   lengths are varuint32, list/array lengths are zigzag varint32. Used for chunk palettes, item
//!   NBT, StartGame properties and most NBT inside packets.
//! - [`Encoding::LittleEndian`]: fixed-width little endian, u16 string lengths, i32 list/array
//!   lengths. Used in world saves and as the input of the block network id hash.
//!
//! Compounds keep their entries in wire order so re-encoding reproduces the original bytes.
//! A root tag is a tag type byte, a name (normally empty on Bedrock) and the payload.

use crate::codec::{Error, Reader, Result, Writer, invalid};

/// Maximum nesting depth accepted on decode (gophertunnel uses 512).
pub const MAX_DEPTH: usize = 512;

pub const TAG_END: u8 = 0;
pub const TAG_BYTE: u8 = 1;
pub const TAG_SHORT: u8 = 2;
pub const TAG_INT: u8 = 3;
pub const TAG_LONG: u8 = 4;
pub const TAG_FLOAT: u8 = 5;
pub const TAG_DOUBLE: u8 = 6;
pub const TAG_BYTE_ARRAY: u8 = 7;
pub const TAG_STRING: u8 = 8;
pub const TAG_LIST: u8 = 9;
pub const TAG_COMPOUND: u8 = 10;
pub const TAG_INT_ARRAY: u8 = 11;
pub const TAG_LONG_ARRAY: u8 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Network,
    LittleEndian,
}

/// Ordered compound.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Compound(pub Vec<(String, Value)>);

impl Compound {
    pub fn new() -> Compound {
        Compound(Vec::new())
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Insert or replace (keeps position on replace).
    pub fn insert(&mut self, key: impl Into<String>, value: Value) {
        let key = key.into();
        match self.0.iter_mut().find(|(k, _)| *k == key) {
            Some(e) => e.1 = value,
            None => self.0.push((key, value)),
        }
    }

    pub fn with(mut self, key: impl Into<String>, value: Value) -> Compound {
        self.insert(key, value);
        self
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.0.iter().map(|(k, v)| (k, v))
    }

    /// A copy with keys sorted (lexicographic by bytes), recursively for nested compounds.
    pub fn sorted(&self) -> Compound {
        let mut v: Vec<(String, Value)> = self
            .0
            .iter()
            .map(|(k, v)| {
                let v = match v {
                    Value::Compound(c) => Value::Compound(c.sorted()),
                    other => other.clone(),
                };
                (k.clone(), v)
            })
            .collect();
        v.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        Compound(v)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    /// Element tag type is kept so an empty list re-encodes identically.
    List(u8, Vec<Value>),
    Compound(Compound),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Value {
    pub fn tag(&self) -> u8 {
        match self {
            Value::Byte(_) => TAG_BYTE,
            Value::Short(_) => TAG_SHORT,
            Value::Int(_) => TAG_INT,
            Value::Long(_) => TAG_LONG,
            Value::Float(_) => TAG_FLOAT,
            Value::Double(_) => TAG_DOUBLE,
            Value::ByteArray(_) => TAG_BYTE_ARRAY,
            Value::String(_) => TAG_STRING,
            Value::List(..) => TAG_LIST,
            Value::Compound(_) => TAG_COMPOUND,
            Value::IntArray(_) => TAG_INT_ARRAY,
            Value::LongArray(_) => TAG_LONG_ARRAY,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_compound(&self) -> Option<&Compound> {
        match self {
            Value::Compound(c) => Some(c),
            _ => None,
        }
    }

    /// Integer view of Byte/Short/Int/Long.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Value::Byte(v) => Some(v as i64),
            Value::Short(v) => Some(v as i64),
            Value::Int(v) => Some(v as i64),
            Value::Long(v) => Some(v),
            _ => None,
        }
    }
}

/// Decode a root tag; returns its name and value.
pub fn read_root(r: &mut Reader<'_>, enc: Encoding) -> Result<(String, Value)> {
    let tag = r.u8()?;
    if tag == TAG_END {
        return invalid("nbt root is TAG_End");
    }
    let name = read_string(r, enc)?;
    let v = read_payload(r, enc, tag, 0)?;
    Ok((name, v))
}

/// Decode a root compound (the common case), discarding the root name.
pub fn read_compound(r: &mut Reader<'_>, enc: Encoding) -> Result<Compound> {
    match read_root(r, enc)?.1 {
        Value::Compound(c) => Ok(c),
        _ => invalid("nbt root is not a compound"),
    }
}

/// Decode from a byte slice; returns the value and the number of bytes consumed.
pub fn decode(data: &[u8], enc: Encoding) -> Result<(Compound, usize)> {
    let mut r = Reader::new(data);
    let c = read_compound(&mut r, enc)?;
    Ok((c, r.position()))
}

/// Skip one root tag without materializing it.
pub fn skip_root(r: &mut Reader<'_>, enc: Encoding) -> Result<()> {
    // Decoding is cheap enough; keeping one code path avoids skip/decode divergence.
    read_root(r, enc).map(|_| ())
}

pub fn write_root(w: &mut Writer, enc: Encoding, name: &str, v: &Value) {
    w.u8(v.tag());
    write_string(w, enc, name);
    write_payload(w, enc, v);
}

/// Encode a compound as an unnamed root.
pub fn write_compound(w: &mut Writer, enc: Encoding, c: &Compound) {
    w.u8(TAG_COMPOUND);
    write_string(w, enc, "");
    write_compound_payload(w, enc, c);
}

pub fn encode(c: &Compound, enc: Encoding) -> Vec<u8> {
    let mut w = Writer::new();
    write_compound(&mut w, enc, c);
    w.into_inner()
}

fn read_string(r: &mut Reader<'_>, enc: Encoding) -> Result<String> {
    match enc {
        Encoding::Network => r.string(),
        Encoding::LittleEndian => r.string_u16(),
    }
}

fn write_string(w: &mut Writer, enc: Encoding, s: &str) {
    match enc {
        Encoding::Network => w.string(s),
        Encoding::LittleEndian => w.string_u16(s),
    }
}

fn read_i32(r: &mut Reader<'_>, enc: Encoding) -> Result<i32> {
    match enc {
        Encoding::Network => r.vari32(),
        Encoding::LittleEndian => r.i32(),
    }
}

fn write_i32(w: &mut Writer, enc: Encoding, v: i32) {
    match enc {
        Encoding::Network => w.vari32(v),
        Encoding::LittleEndian => w.i32(v),
    }
}

fn read_i64(r: &mut Reader<'_>, enc: Encoding) -> Result<i64> {
    match enc {
        Encoding::Network => r.vari64(),
        Encoding::LittleEndian => r.i64(),
    }
}

fn write_i64(w: &mut Writer, enc: Encoding, v: i64) {
    match enc {
        Encoding::Network => w.vari64(v),
        Encoding::LittleEndian => w.i64(v),
    }
}

fn read_len(r: &mut Reader<'_>, enc: Encoding, min_elem: usize) -> Result<usize> {
    let n = read_i32(r, enc)?;
    if n < 0 {
        return invalid(format!("negative nbt length {n}"));
    }
    r.check_len(n as usize, min_elem)
}

fn read_payload(r: &mut Reader<'_>, enc: Encoding, tag: u8, depth: usize) -> Result<Value> {
    if depth > MAX_DEPTH {
        return invalid("nbt nesting too deep");
    }
    Ok(match tag {
        TAG_BYTE => Value::Byte(r.i8()?),
        TAG_SHORT => Value::Short(r.i16()?),
        TAG_INT => Value::Int(read_i32(r, enc)?),
        TAG_LONG => Value::Long(read_i64(r, enc)?),
        TAG_FLOAT => Value::Float(r.f32()?),
        TAG_DOUBLE => Value::Double(r.f64()?),
        TAG_BYTE_ARRAY => {
            let n = read_len(r, enc, 1)?;
            Value::ByteArray(r.take(n)?.to_vec())
        }
        TAG_STRING => Value::String(read_string(r, enc)?),
        TAG_LIST => {
            let elem = r.u8()?;
            let n = read_len(r, enc, if elem == TAG_END { 0 } else { 1 })?;
            if elem == TAG_END && n > 0 {
                return invalid("nbt list of TAG_End with elements");
            }
            let mut items = Vec::with_capacity(n.min(4096));
            for _ in 0..n {
                items.push(read_payload(r, enc, elem, depth + 1)?);
            }
            Value::List(elem, items)
        }
        TAG_COMPOUND => {
            let mut c = Compound::new();
            loop {
                let t = r.u8()?;
                if t == TAG_END {
                    break;
                }
                let name = read_string(r, enc)?;
                let v = read_payload(r, enc, t, depth + 1)?;
                c.0.push((name, v));
            }
            Value::Compound(c)
        }
        TAG_INT_ARRAY => {
            let n = read_len(r, enc, 1)?;
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(read_i32(r, enc)?);
            }
            Value::IntArray(v)
        }
        TAG_LONG_ARRAY => {
            let n = read_len(r, enc, 1)?;
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(read_i64(r, enc)?);
            }
            Value::LongArray(v)
        }
        other => return Err(Error::Invalid(format!("unknown nbt tag {other}"))),
    })
}

fn write_compound_payload(w: &mut Writer, enc: Encoding, c: &Compound) {
    for (k, v) in &c.0 {
        w.u8(v.tag());
        write_string(w, enc, k);
        write_payload(w, enc, v);
    }
    w.u8(TAG_END);
}

fn write_payload(w: &mut Writer, enc: Encoding, v: &Value) {
    match v {
        Value::Byte(x) => w.i8(*x),
        Value::Short(x) => w.i16(*x),
        Value::Int(x) => write_i32(w, enc, *x),
        Value::Long(x) => write_i64(w, enc, *x),
        Value::Float(x) => w.f32(*x),
        Value::Double(x) => w.f64(*x),
        Value::ByteArray(b) => {
            write_i32(w, enc, b.len() as i32);
            w.raw(b);
        }
        Value::String(s) => write_string(w, enc, s),
        Value::List(elem, items) => {
            // An empty list written by us with unknown type uses TAG_End like Mojang does.
            w.u8(*elem);
            write_i32(w, enc, items.len() as i32);
            for it in items {
                write_payload(w, enc, it);
            }
        }
        Value::Compound(c) => write_compound_payload(w, enc, c),
        Value::IntArray(a) => {
            write_i32(w, enc, a.len() as i32);
            a.iter().for_each(|x| write_i32(w, enc, *x));
        }
        Value::LongArray(a) => {
            write_i32(w, enc, a.len() as i32);
            a.iter().for_each(|x| write_i64(w, enc, *x));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Compound {
        Compound::new()
            .with("name", Value::String("minecraft:stone".into()))
            .with(
                "states",
                Value::Compound(
                    Compound::new()
                        .with("stone_type", Value::String("granite".into()))
                        .with("bit", Value::Byte(1)),
                ),
            )
            .with("version", Value::Int(18_100_737))
            .with("l", Value::Long(-1234567890123))
            .with("s", Value::Short(-3))
            .with("f", Value::Float(1.5))
            .with("d", Value::Double(-2.25))
            .with("ba", Value::ByteArray(vec![1, 2, 3]))
            .with("ia", Value::IntArray(vec![1, -2, 300]))
            .with("la", Value::LongArray(vec![i64::MIN, 0]))
            .with("empty", Value::List(TAG_END, vec![]))
            .with(
                "nested",
                Value::List(
                    TAG_LIST,
                    vec![
                        Value::List(TAG_INT, vec![Value::Int(1), Value::Int(2)]),
                        Value::List(
                            TAG_COMPOUND,
                            vec![Value::Compound(
                                Compound::new().with("x", Value::String("y".into())),
                            )],
                        ),
                    ],
                ),
            )
    }

    #[test]
    fn round_trip_both_encodings() {
        for enc in [Encoding::Network, Encoding::LittleEndian] {
            let c = sample();
            let bytes = encode(&c, enc);
            let (back, n) = decode(&bytes, enc).unwrap();
            assert_eq!(n, bytes.len());
            assert_eq!(back, c);
            assert_eq!(encode(&back, enc), bytes);
        }
    }

    #[test]
    fn network_known_bytes() {
        let c = Compound::new().with("a", Value::Int(-1));
        assert_eq!(encode(&c, Encoding::Network), vec![10, 0, 3, 1, b'a', 1, 0]);
        assert_eq!(
            encode(&c, Encoding::LittleEndian),
            vec![10, 0, 0, 3, 1, 0, b'a', 0xff, 0xff, 0xff, 0xff, 0]
        );
    }

    #[test]
    fn malformed_is_error() {
        let bytes = encode(&sample(), Encoding::Network);
        for cut in 0..bytes.len() {
            assert!(decode(&bytes[..cut], Encoding::Network).is_err());
        }
        // Huge list length.
        let bad = [10, 0, 9, 1, b'x', 1, 0xfe, 0xff, 0xff, 0xff, 0x07, 0];
        assert!(decode(&bad, Encoding::Network).is_err());
        // Unknown tag.
        assert!(decode(&[10, 0, 99, 0, 0], Encoding::Network).is_err());
    }

    #[test]
    fn sorted_is_recursive() {
        let c = Compound::new().with("b", Value::Byte(0)).with(
            "a",
            Value::Compound(
                Compound::new()
                    .with("z", Value::Byte(1))
                    .with("y", Value::Byte(2)),
            ),
        );
        let s = c.sorted();
        assert_eq!(s.0[0].0, "a");
        assert_eq!(s.0[0].1.as_compound().unwrap().0[0].0, "y");
    }
}
