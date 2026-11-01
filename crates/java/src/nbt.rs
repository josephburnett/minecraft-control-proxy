//! Java NBT: big-endian, Modified UTF-8 strings.
//!
//! Two root forms exist: the classic named root (type, name, payload; used in files) and the
//! network form used since 1.20.2 (type, payload, no name). Text components additionally allow
//! any tag type at the network root (usually String or Compound). [`read_network`] /
//! [`write_network`] handle the network form; [`read_named`] / [`write_named`] the classic one.

use crate::codec::{Error, Reader, Result, Writer};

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

/// Vanilla's nesting limit.
pub const MAX_DEPTH: usize = 512;

/// An NBT value. Compounds keep their entry order so re-encoding is byte-exact.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Only valid as a network root ("no value").
    End,
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    /// Element tag type and elements (all of that type). Empty lists usually carry `TAG_END`.
    List(u8, Vec<Value>),
    Compound(Vec<(String, Value)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Value {
    pub fn tag_type(&self) -> u8 {
        match self {
            Value::End => TAG_END,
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

    /// Build a list, inferring the element type from the first element.
    pub fn list(items: Vec<Value>) -> Value {
        let t = items.first().map(Value::tag_type).unwrap_or(TAG_END);
        Value::List(t, items)
    }

    /// Compound field lookup (first match).
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Compound(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// Any integral tag widened to i64.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Value::Byte(v) => Some(v as i64),
            Value::Short(v) => Some(v as i64),
            Value::Int(v) => Some(v as i64),
            Value::Long(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Value::Float(v) => Some(v as f64),
            Value::Double(v) => Some(v),
            _ => self.as_i64().map(|v| v as f64),
        }
    }

    /// Convert to JSON (what text components and registry entries look like in data packs).
    /// Bytes become numbers; arrays become JSON arrays.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value as J;
        match self {
            Value::End => J::Null,
            Value::Byte(v) => J::from(*v),
            Value::Short(v) => J::from(*v),
            Value::Int(v) => J::from(*v),
            Value::Long(v) => J::from(*v),
            Value::Float(v) => J::from(*v as f64),
            Value::Double(v) => J::from(*v),
            Value::ByteArray(v) => J::Array(v.iter().map(|b| J::from(*b)).collect()),
            Value::String(s) => J::String(s.clone()),
            Value::List(_, items) => J::Array(items.iter().map(Value::to_json).collect()),
            Value::Compound(entries) => J::Object(
                entries
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_json()))
                    .collect(),
            ),
            Value::IntArray(v) => J::Array(v.iter().map(|b| J::from(*b)).collect()),
            Value::LongArray(v) => J::Array(v.iter().map(|b| J::from(*b)).collect()),
        }
    }
}

/// Decode Java's Modified UTF-8 (CESU-8 with `C0 80` for NUL).
pub fn decode_mutf8(b: &[u8]) -> Result<String> {
    // Fast path: plain ASCII without NUL.
    if b.iter().all(|&c| c != 0 && c < 0x80) {
        return String::from_utf8(b.to_vec()).map_err(|_| Error::InvalidUtf8);
    }
    let mut units: Vec<u16> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c & 0x80 == 0 {
            if c == 0 {
                return Err(Error::InvalidUtf8);
            }
            units.push(c as u16);
            i += 1;
        } else if c & 0xe0 == 0xc0 {
            let c2 = *b.get(i + 1).ok_or(Error::InvalidUtf8)?;
            if c2 & 0xc0 != 0x80 {
                return Err(Error::InvalidUtf8);
            }
            units.push((((c & 0x1f) as u16) << 6) | (c2 & 0x3f) as u16);
            i += 2;
        } else if c & 0xf0 == 0xe0 {
            let c2 = *b.get(i + 1).ok_or(Error::InvalidUtf8)?;
            let c3 = *b.get(i + 2).ok_or(Error::InvalidUtf8)?;
            if c2 & 0xc0 != 0x80 || c3 & 0xc0 != 0x80 {
                return Err(Error::InvalidUtf8);
            }
            units.push(
                (((c & 0x0f) as u16) << 12) | (((c2 & 0x3f) as u16) << 6) | (c3 & 0x3f) as u16,
            );
            i += 3;
        } else {
            return Err(Error::InvalidUtf8);
        }
    }
    String::from_utf16(&units).map_err(|_| Error::InvalidUtf8)
}

/// Encode as Java's Modified UTF-8.
pub fn encode_mutf8(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for u in s.encode_utf16() {
        match u {
            1..=0x7f => out.push(u as u8),
            0 | 0x80..=0x7ff => {
                out.push(0xc0 | (u >> 6) as u8);
                out.push(0x80 | (u & 0x3f) as u8);
            }
            _ => {
                out.push(0xe0 | (u >> 12) as u8);
                out.push(0x80 | ((u >> 6) & 0x3f) as u8);
                out.push(0x80 | (u & 0x3f) as u8);
            }
        }
    }
    out
}

fn read_string(r: &mut Reader<'_>) -> Result<String> {
    let n = r.u16()? as usize;
    decode_mutf8(r.bytes(n)?)
}

fn write_string(w: &mut Writer, s: &str) {
    let b = encode_mutf8(s);
    // Java refuses strings longer than 65535 encoded bytes; truncation would corrupt data,
    // so clamp the prefix and let the receiver reject it rather than mis-frame the stream.
    w.u16(b.len().min(u16::MAX as usize) as u16);
    w.bytes(&b[..b.len().min(u16::MAX as usize)]);
}

fn array_len(r: &mut Reader<'_>, elem: usize) -> Result<usize> {
    let n = r.i32()?;
    if n < 0 {
        return Err(Error::NegativeLength(n));
    }
    let n = n as usize;
    if n.saturating_mul(elem) > r.remaining() {
        return Err(Error::Eof {
            needed: n.saturating_mul(elem),
            remaining: r.remaining(),
        });
    }
    Ok(n)
}

fn read_payload(r: &mut Reader<'_>, tag: u8, depth: usize) -> Result<Value> {
    if depth > MAX_DEPTH {
        return Err(Error::Invalid("nbt nested too deeply".into()));
    }
    Ok(match tag {
        TAG_END => Value::End,
        TAG_BYTE => Value::Byte(r.i8()?),
        TAG_SHORT => Value::Short(r.i16()?),
        TAG_INT => Value::Int(r.i32()?),
        TAG_LONG => Value::Long(r.i64()?),
        TAG_FLOAT => Value::Float(r.f32()?),
        TAG_DOUBLE => Value::Double(r.f64()?),
        TAG_BYTE_ARRAY => {
            let n = array_len(r, 1)?;
            Value::ByteArray(r.bytes(n)?.iter().map(|&b| b as i8).collect())
        }
        TAG_STRING => Value::String(read_string(r)?),
        TAG_LIST => {
            let elem = r.u8()?;
            if elem > TAG_LONG_ARRAY {
                return Err(Error::Invalid(format!("nbt list element type {elem}")));
            }
            let n = array_len(r, if elem == TAG_END { 0 } else { 1 })?;
            if elem == TAG_END && n > 0 {
                return Err(Error::Invalid("nbt list of TAG_End with elements".into()));
            }
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                items.push(read_payload(r, elem, depth + 1)?);
            }
            Value::List(elem, items)
        }
        TAG_COMPOUND => {
            let mut entries = Vec::new();
            loop {
                let t = r.u8()?;
                if t == TAG_END {
                    break;
                }
                if t > TAG_LONG_ARRAY {
                    return Err(Error::Invalid(format!("nbt tag type {t}")));
                }
                let name = read_string(r)?;
                entries.push((name, read_payload(r, t, depth + 1)?));
            }
            Value::Compound(entries)
        }
        TAG_INT_ARRAY => {
            let n = array_len(r, 4)?;
            Value::IntArray((0..n).map(|_| r.i32()).collect::<Result<_>>()?)
        }
        TAG_LONG_ARRAY => {
            let n = array_len(r, 8)?;
            Value::LongArray((0..n).map(|_| r.i64()).collect::<Result<_>>()?)
        }
        t => return Err(Error::Invalid(format!("nbt tag type {t}"))),
    })
}

fn write_payload(w: &mut Writer, v: &Value) {
    match v {
        Value::End => {}
        Value::Byte(x) => {
            w.i8(*x);
        }
        Value::Short(x) => {
            w.i16(*x);
        }
        Value::Int(x) => {
            w.i32(*x);
        }
        Value::Long(x) => {
            w.i64(*x);
        }
        Value::Float(x) => {
            w.f32(*x);
        }
        Value::Double(x) => {
            w.f64(*x);
        }
        Value::ByteArray(b) => {
            w.i32(b.len() as i32);
            for x in b {
                w.i8(*x);
            }
        }
        Value::String(s) => write_string(w, s),
        Value::List(t, items) => {
            let t = if items.is_empty() {
                *t
            } else {
                items[0].tag_type()
            };
            w.u8(t);
            w.i32(items.len() as i32);
            for x in items {
                write_payload(w, x);
            }
        }
        Value::Compound(entries) => {
            for (k, x) in entries {
                w.u8(x.tag_type());
                write_string(w, k);
                write_payload(w, x);
            }
            w.u8(TAG_END);
        }
        Value::IntArray(a) => {
            w.i32(a.len() as i32);
            for x in a {
                w.i32(*x);
            }
        }
        Value::LongArray(a) => {
            w.i32(a.len() as i32);
            for x in a {
                w.i64(*x);
            }
        }
    }
}

/// Read a network NBT value: tag type then payload, no root name. `TAG_END` yields
/// [`Value::End`].
pub fn read_network(r: &mut Reader<'_>) -> Result<Value> {
    let t = r.u8()?;
    if t > TAG_LONG_ARRAY {
        return Err(Error::Invalid(format!("nbt tag type {t}")));
    }
    read_payload(r, t, 0)
}

/// Skip a network NBT value.
pub fn skip_network(r: &mut Reader<'_>) -> Result<()> {
    read_network(r).map(|_| ())
}

pub fn write_network(w: &mut Writer, v: &Value) {
    w.u8(v.tag_type());
    write_payload(w, v);
}

/// Read a classic named root: tag type, name, payload.
pub fn read_named(r: &mut Reader<'_>) -> Result<(String, Value)> {
    let t = r.u8()?;
    if t == TAG_END {
        return Ok((String::new(), Value::End));
    }
    if t > TAG_LONG_ARRAY {
        return Err(Error::Invalid(format!("nbt tag type {t}")));
    }
    let name = read_string(r)?;
    Ok((name, read_payload(r, t, 0)?))
}

pub fn write_named(w: &mut Writer, name: &str, v: &Value) {
    w.u8(v.tag_type());
    if !matches!(v, Value::End) {
        write_string(w, name);
        write_payload(w, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        Value::Compound(vec![
            ("byte".into(), Value::Byte(-1)),
            ("short".into(), Value::Short(300)),
            ("int".into(), Value::Int(-70000)),
            ("long".into(), Value::Long(1 << 40)),
            ("float".into(), Value::Float(0.5)),
            ("double".into(), Value::Double(-1.25)),
            ("bytes".into(), Value::ByteArray(vec![1, -2, 3])),
            ("str".into(), Value::String("héllo\0😀".into())),
            (
                "list".into(),
                Value::list(vec![Value::Int(1), Value::Int(2)]),
            ),
            ("empty".into(), Value::List(TAG_END, vec![])),
            (
                "nested".into(),
                Value::Compound(vec![("x".into(), Value::String("y".into()))]),
            ),
            ("ints".into(), Value::IntArray(vec![1, -1])),
            ("longs".into(), Value::LongArray(vec![i64::MAX, i64::MIN])),
        ])
    }

    #[test]
    fn network_round_trip() {
        let v = sample();
        let mut w = Writer::new();
        write_network(&mut w, &v);
        let mut r = Reader::new(&w.buf);
        assert_eq!(read_network(&mut r).unwrap(), v);
        r.finish().unwrap();
        assert_eq!(
            v.get("nested").unwrap().get("x").unwrap().as_str(),
            Some("y")
        );
    }

    #[test]
    fn named_known_vector() {
        // The classic "hello world" test file: compound "hello world" { name: "Bananrama" }.
        let bytes: &[u8] = &[
            0x0a, 0x00, 0x0b, b'h', b'e', b'l', b'l', b'o', b' ', b'w', b'o', b'r', b'l', b'd',
            0x08, 0x00, 0x04, b'n', b'a', b'm', b'e', 0x00, 0x09, b'B', b'a', b'n', b'a', b'n',
            b'r', b'a', b'm', b'a', 0x00,
        ];
        let mut r = Reader::new(bytes);
        let (name, v) = read_named(&mut r).unwrap();
        assert_eq!(name, "hello world");
        assert_eq!(v.get("name").unwrap().as_str(), Some("Bananrama"));
        let mut w = Writer::new();
        write_named(&mut w, &name, &v);
        assert_eq!(w.buf, bytes);
    }

    #[test]
    fn network_string_root_and_end() {
        // Text components may be a bare string tag at the root.
        let bytes = [0x08, 0x00, 0x02, b'h', b'i'];
        assert_eq!(
            read_network(&mut Reader::new(&bytes)).unwrap(),
            Value::String("hi".into())
        );
        assert_eq!(read_network(&mut Reader::new(&[0])).unwrap(), Value::End);
    }

    #[test]
    fn mutf8() {
        assert_eq!(encode_mutf8("\0"), vec![0xc0, 0x80]);
        // U+1F600 is a surrogate pair, three bytes each.
        assert_eq!(encode_mutf8("😀"), vec![0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80]);
        for s in ["", "abc", "é", "\0x", "😀 ok", "日本語"] {
            assert_eq!(decode_mutf8(&encode_mutf8(s)).unwrap(), s);
        }
        assert!(decode_mutf8(&[0x00]).is_err());
        assert!(decode_mutf8(&[0xc3]).is_err());
    }

    #[test]
    fn malformed_is_error_not_panic() {
        let mut w = Writer::new();
        write_network(&mut w, &sample());
        for cut in 0..w.buf.len() {
            assert!(read_network(&mut Reader::new(&w.buf[..cut])).is_err());
        }
        assert!(read_network(&mut Reader::new(&[13])).is_err());
        // Huge array length with no data.
        assert!(read_network(&mut Reader::new(&[12, 0x7f, 0xff, 0xff, 0xff])).is_err());
        // Deep nesting is bounded.
        let mut deep = vec![];
        for _ in 0..600 {
            deep.extend_from_slice(&[TAG_LIST, 0, 0, 0, 1]);
        }
        let mut b = vec![TAG_LIST];
        b.extend_from_slice(&deep[1..]);
        assert!(read_network(&mut Reader::new(&b)).is_err());
    }

    #[test]
    fn to_json() {
        let v = Value::Compound(vec![
            ("text".into(), Value::String("a".into())),
            ("bold".into(), Value::Byte(1)),
        ]);
        assert_eq!(v.to_json(), serde_json::json!({"text": "a", "bold": 1}));
    }
}
