//! Java NBT: big-endian, Modified UTF-8 strings. Shared by the Java protocol (network NBT in
//! packets) and the structure files the tools read and write (named-root NBT).
//!
//! Two root forms exist: the classic named root (type, name, payload; used in files) and the
//! network form used since 1.20.2 (type, payload, no name). Text components additionally allow
//! any tag type at the network root (usually String or Compound). [`read_network`] /
//! [`write_network`] handle the network form; [`read_named`] / [`write_named`] the classic one.
//! Readers take a byte slice and return the value with the number of bytes it used, so callers
//! with their own cursor (the Java codec) advance it by that much.

use std::fmt;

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

/// Why NBT failed to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Eof { needed: usize, remaining: usize },
    NegativeLength(i32),
    InvalidUtf8,
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Eof { needed, remaining } => {
                write!(
                    f,
                    "unexpected end of nbt: needed {needed}, {remaining} left"
                )
            }
            Error::NegativeLength(n) => write!(f, "negative nbt length {n}"),
            Error::InvalidUtf8 => write!(f, "invalid modified utf-8 in nbt"),
            Error::Invalid(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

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

/// Big-endian cursor over a slice.
struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.remaining() {
            return Err(Error::Eof {
                needed: n,
                remaining: self.remaining(),
            });
        }
        let b = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(b)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.bytes(N)?);
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }
    fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.array()?))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }
    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.array()?))
    }
    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_be_bytes(self.array()?))
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_be_bytes(self.array()?))
    }
}

fn read_string(r: &mut Cursor<'_>) -> Result<String> {
    let n = r.u16()? as usize;
    decode_mutf8(r.bytes(n)?)
}

fn write_string(w: &mut Vec<u8>, s: &str) {
    let b = encode_mutf8(s);
    // Java refuses strings longer than 65535 encoded bytes; truncation would corrupt data,
    // so clamp the prefix and let the receiver reject it rather than mis-frame the stream.
    let n = b.len().min(u16::MAX as usize);
    w.extend_from_slice(&(n as u16).to_be_bytes());
    w.extend_from_slice(&b[..n]);
}

fn array_len(r: &mut Cursor<'_>, elem: usize) -> Result<usize> {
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

fn read_payload(r: &mut Cursor<'_>, tag: u8, depth: usize) -> Result<Value> {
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

fn write_payload(w: &mut Vec<u8>, v: &Value) {
    match v {
        Value::End => {}
        Value::Byte(x) => w.push(*x as u8),
        Value::Short(x) => w.extend_from_slice(&x.to_be_bytes()),
        Value::Int(x) => w.extend_from_slice(&x.to_be_bytes()),
        Value::Long(x) => w.extend_from_slice(&x.to_be_bytes()),
        Value::Float(x) => w.extend_from_slice(&x.to_be_bytes()),
        Value::Double(x) => w.extend_from_slice(&x.to_be_bytes()),
        Value::ByteArray(b) => {
            w.extend_from_slice(&(b.len() as i32).to_be_bytes());
            w.extend(b.iter().map(|&x| x as u8));
        }
        Value::String(s) => write_string(w, s),
        Value::List(t, items) => {
            let t = if items.is_empty() {
                *t
            } else {
                items[0].tag_type()
            };
            w.push(t);
            w.extend_from_slice(&(items.len() as i32).to_be_bytes());
            for x in items {
                write_payload(w, x);
            }
        }
        Value::Compound(entries) => {
            for (k, x) in entries {
                w.push(x.tag_type());
                write_string(w, k);
                write_payload(w, x);
            }
            w.push(TAG_END);
        }
        Value::IntArray(a) => {
            w.extend_from_slice(&(a.len() as i32).to_be_bytes());
            for x in a {
                w.extend_from_slice(&x.to_be_bytes());
            }
        }
        Value::LongArray(a) => {
            w.extend_from_slice(&(a.len() as i32).to_be_bytes());
            for x in a {
                w.extend_from_slice(&x.to_be_bytes());
            }
        }
    }
}

/// Read a network NBT value from the start of `buf`: tag type then payload, no root name.
/// `TAG_END` yields [`Value::End`]. Returns the value and the bytes it used.
pub fn read_network(buf: &[u8]) -> Result<(Value, usize)> {
    let mut r = Cursor { buf, pos: 0 };
    let t = r.u8()?;
    if t > TAG_LONG_ARRAY {
        return Err(Error::Invalid(format!("nbt tag type {t}")));
    }
    let v = read_payload(&mut r, t, 0)?;
    Ok((v, r.pos))
}

/// Append a network NBT value.
pub fn write_network(w: &mut Vec<u8>, v: &Value) {
    w.push(v.tag_type());
    write_payload(w, v);
}

/// Read a classic named root from the start of `buf`: tag type, name, payload. Returns the
/// name, the value and the bytes used.
pub fn read_named(buf: &[u8]) -> Result<(String, Value, usize)> {
    let mut r = Cursor { buf, pos: 0 };
    let t = r.u8()?;
    if t == TAG_END {
        return Ok((String::new(), Value::End, 1));
    }
    if t > TAG_LONG_ARRAY {
        return Err(Error::Invalid(format!("nbt tag type {t}")));
    }
    let name = read_string(&mut r)?;
    let v = read_payload(&mut r, t, 0)?;
    Ok((name, v, r.pos))
}

/// Append a classic named root.
pub fn write_named(w: &mut Vec<u8>, name: &str, v: &Value) {
    w.push(v.tag_type());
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
        let mut w = Vec::new();
        write_network(&mut w, &v);
        w.push(0xaa); // trailing byte is not consumed
        let (got, used) = read_network(&w).unwrap();
        assert_eq!(got, v);
        assert_eq!(used, w.len() - 1);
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
        let (name, v, used) = read_named(bytes).unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(name, "hello world");
        assert_eq!(v.get("name").unwrap().as_str(), Some("Bananrama"));
        let mut w = Vec::new();
        write_named(&mut w, &name, &v);
        assert_eq!(w, bytes);
    }

    #[test]
    fn network_string_root_and_end() {
        // Text components may be a bare string tag at the root.
        let bytes = [0x08, 0x00, 0x02, b'h', b'i'];
        assert_eq!(
            read_network(&bytes).unwrap(),
            (Value::String("hi".into()), 5)
        );
        assert_eq!(read_network(&[0]).unwrap(), (Value::End, 1));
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
        let mut w = Vec::new();
        write_network(&mut w, &sample());
        for cut in 0..w.len() {
            assert!(read_network(&w[..cut]).is_err());
        }
        assert!(read_network(&[13]).is_err());
        // Huge array length with no data.
        assert!(read_network(&[12, 0x7f, 0xff, 0xff, 0xff]).is_err());
        // Deep nesting is bounded.
        let mut deep = vec![];
        for _ in 0..600 {
            deep.extend_from_slice(&[TAG_LIST, 0, 0, 0, 1]);
        }
        let mut b = vec![TAG_LIST];
        b.extend_from_slice(&deep[1..]);
        assert!(read_network(&b).is_err());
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
