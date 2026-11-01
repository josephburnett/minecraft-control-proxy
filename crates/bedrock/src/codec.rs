//! Little-endian wire primitives used by the Bedrock protocol.
//!
//! [`Reader`] is a bounds-checked cursor over a byte slice: every read returns a [`Result`] and never
//! panics, so decoders built on it are total. [`Writer`] appends to a `Vec<u8>`.
//!
//! Conventions follow gophertunnel `minecraft/protocol/reader.go` / `writer.go`:
//! - fixed-width integers and floats are little endian;
//! - `varuint32`/`varuint64` are LEB128; `varint32`/`varint64` are zigzag LEB128;
//! - strings and byte arrays are prefixed with a varuint32 length;
//! - `BlockPos` is three varint32 (gophertunnel 1.63 `BlockPos`), `UBlockPos` is varint32,
//!   varuint32, varint32 (the form Mojang documents as `NetworkBlockPosition`);
//! - UUIDs are two little-endian u64 halves (most significant half first), i.e. each 8-byte half
//!   of the RFC 4122 byte form is reversed on the wire.

use std::fmt;

/// Decode error. Carries enough context to log; the proxy never needs to branch on details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Needed `need` more bytes at offset `at`.
    Eof { need: usize, at: usize },
    /// A varint did not terminate within its maximum width.
    VarIntOverflow { at: usize },
    /// Structurally invalid value.
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Eof { need, at } => {
                write!(f, "unexpected end of data: need {need} bytes at {at}")
            }
            Error::VarIntOverflow { at } => write!(f, "varint overflow at {at}"),
            Error::Invalid(s) => write!(f, "invalid data: {s}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Shorthand for an [`Error::Invalid`].
pub fn invalid<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(msg.into()))
}

/// Three-component float vector as sent on the wire (f32).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Vec3 {
        Vec3 { x, y, z }
    }
}

impl From<Vec3> for mccore::types::Vec3 {
    fn from(v: Vec3) -> Self {
        mccore::types::Vec3::new(v.x as f64, v.y as f64, v.z as f64)
    }
}

/// Two-component float vector (f32).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

/// Block position as sent on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos { x, y, z }
    }
}

impl From<BlockPos> for mccore::types::BlockPos {
    fn from(p: BlockPos) -> Self {
        mccore::types::BlockPos::new(p.x, p.y, p.z)
    }
}

impl From<mccore::types::BlockPos> for BlockPos {
    fn from(p: mccore::types::BlockPos) -> Self {
        BlockPos::new(p.x, p.y, p.z)
    }
}

/// Upper bound for any length prefix we are willing to honour before even checking the remaining
/// input; lengths are additionally checked against the remaining bytes.
pub const MAX_LEN: usize = 64 * 1024 * 1024;

/// Bounds-checked little-endian cursor.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

macro_rules! read_le {
    ($name:ident, $t:ty) => {
        #[inline]
        pub fn $name(&mut self) -> Result<$t> {
            let b = self.take(std::mem::size_of::<$t>())?;
            Ok(<$t>::from_le_bytes(b.try_into().expect("length checked")))
        }
    };
}

macro_rules! read_be {
    ($name:ident, $t:ty) => {
        #[inline]
        pub fn $name(&mut self) -> Result<$t> {
            let b = self.take(std::mem::size_of::<$t>())?;
            Ok(<$t>::from_be_bytes(b.try_into().expect("length checked")))
        }
    };
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, pos: 0 }
    }

    /// Current offset from the start of the buffer.
    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// The unread tail, without consuming it.
    pub fn peek_rest(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    /// Consume and return everything left.
    pub fn rest(&mut self) -> &'a [u8] {
        let r = &self.buf[self.pos..];
        self.pos = self.buf.len();
        r
    }

    /// Consume exactly `n` bytes.
    #[inline]
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.remaining() {
            return Err(Error::Eof {
                need: n - self.remaining(),
                at: self.pos,
            });
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.take(n).map(|_| ())
    }

    /// Validate a length prefix against the remaining input, assuming each element needs at least
    /// `min_elem` bytes. Guards allocation sizes on malformed input.
    pub fn check_len(&self, len: usize, min_elem: usize) -> Result<usize> {
        if len > MAX_LEN || (min_elem > 0 && len.saturating_mul(min_elem) > self.remaining()) {
            return Err(Error::Eof {
                need: len.saturating_mul(min_elem),
                at: self.pos,
            });
        }
        Ok(len)
    }

    #[inline]
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }

    /// Any non-zero byte is `true` (gophertunnel accepts only 0/1; we are lenient on read).
    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    read_le!(u16, u16);
    read_le!(i16, i16);
    read_le!(u32, u32);
    read_le!(i32, i32);
    read_le!(u64, u64);
    read_le!(i64, i64);
    read_le!(f32, f32);
    read_le!(f64, f64);
    read_be!(u16_be, u16);
    read_be!(i32_be, i32);
    read_be!(u32_be, u32);
    read_be!(u64_be, u64);

    pub fn varu32(&mut self) -> Result<u32> {
        let start = self.pos;
        let mut v: u32 = 0;
        for shift in (0..35).step_by(7) {
            let b = self.u8()?;
            v |= ((b & 0x7f) as u32) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(Error::VarIntOverflow { at: start })
    }

    pub fn vari32(&mut self) -> Result<i32> {
        let u = self.varu32()?;
        Ok(((u >> 1) as i32) ^ -((u & 1) as i32))
    }

    pub fn varu64(&mut self) -> Result<u64> {
        let start = self.pos;
        let mut v: u64 = 0;
        for shift in (0..70).step_by(7) {
            let b = self.u8()?;
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(Error::VarIntOverflow { at: start })
    }

    pub fn vari64(&mut self) -> Result<i64> {
        let u = self.varu64()?;
        Ok(((u >> 1) as i64) ^ -((u & 1) as i64))
    }

    /// A varuint32 length checked against the remaining input (`min_elem` bytes per element).
    pub fn len_prefix(&mut self, min_elem: usize) -> Result<usize> {
        let n = self.varu32()? as usize;
        self.check_len(n, min_elem)
    }

    /// varuint32-prefixed bytes.
    pub fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = self.varu32()? as usize;
        self.take(n)
    }

    /// u32 LE prefixed bytes (used in a few login/skin fields).
    pub fn bytes_u32(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    /// varuint32-prefixed UTF-8 string. Invalid UTF-8 is replaced lossily: the wire value is still
    /// forwarded byte for byte by the relay, so this only affects observation.
    pub fn string(&mut self) -> Result<String> {
        Ok(String::from_utf8_lossy(self.bytes()?).into_owned())
    }

    /// u16 LE prefixed string (`StringUTF` in gophertunnel).
    pub fn string_u16(&mut self) -> Result<String> {
        let n = self.u16()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }

    pub fn vec3(&mut self) -> Result<Vec3> {
        Ok(Vec3 {
            x: self.f32()?,
            y: self.f32()?,
            z: self.f32()?,
        })
    }

    pub fn vec2(&mut self) -> Result<Vec2> {
        Ok(Vec2 {
            x: self.f32()?,
            y: self.f32()?,
        })
    }

    /// Three varint32 (gophertunnel `BlockPos`).
    pub fn block_pos(&mut self) -> Result<BlockPos> {
        Ok(BlockPos {
            x: self.vari32()?,
            y: self.vari32()?,
            z: self.vari32()?,
        })
    }

    /// varint32, varuint32, varint32 (Mojang `NetworkBlockPosition`).
    pub fn ublock_pos(&mut self) -> Result<BlockPos> {
        Ok(BlockPos {
            x: self.vari32()?,
            y: self.varu32()? as i32,
            z: self.vari32()?,
        })
    }

    /// UUID in gophertunnel's wire order (each 8-byte half reversed).
    pub fn uuid(&mut self) -> Result<uuid::Uuid> {
        let b = self.take(16)?;
        let mut out = [0u8; 16];
        for i in 0..8 {
            out[i] = b[7 - i];
            out[8 + i] = b[15 - i];
        }
        Ok(uuid::Uuid::from_bytes(out))
    }
}

/// Little-endian writer.
#[derive(Debug, Clone, Default)]
pub struct Writer {
    pub buf: Vec<u8>,
}

macro_rules! write_le {
    ($name:ident, $t:ty) => {
        #[inline]
        pub fn $name(&mut self, v: $t) {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
    };
}

macro_rules! write_be {
    ($name:ident, $t:ty) => {
        #[inline]
        pub fn $name(&mut self, v: $t) {
            self.buf.extend_from_slice(&v.to_be_bytes());
        }
    };
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    pub fn with_capacity(n: usize) -> Writer {
        Writer {
            buf: Vec::with_capacity(n),
        }
    }

    pub fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn i8(&mut self, v: i8) {
        self.buf.push(v as u8);
    }

    pub fn bool(&mut self, v: bool) {
        self.buf.push(v as u8);
    }

    write_le!(u16, u16);
    write_le!(i16, i16);
    write_le!(u32, u32);
    write_le!(i32, i32);
    write_le!(u64, u64);
    write_le!(i64, i64);
    write_le!(f32, f32);
    write_le!(f64, f64);
    write_be!(u16_be, u16);
    write_be!(i32_be, i32);
    write_be!(u32_be, u32);
    write_be!(u64_be, u64);

    pub fn raw(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    pub fn varu32(&mut self, mut v: u32) {
        while v >= 0x80 {
            self.buf.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.buf.push(v as u8);
    }

    pub fn vari32(&mut self, v: i32) {
        self.varu32(((v << 1) ^ (v >> 31)) as u32);
    }

    pub fn varu64(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.buf.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.buf.push(v as u8);
    }

    pub fn vari64(&mut self, v: i64) {
        self.varu64(((v << 1) ^ (v >> 63)) as u64);
    }

    pub fn bytes(&mut self, b: &[u8]) {
        self.varu32(b.len() as u32);
        self.raw(b);
    }

    pub fn bytes_u32(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.raw(b);
    }

    pub fn string(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    pub fn string_u16(&mut self, s: &str) {
        self.u16(s.len() as u16);
        self.raw(s.as_bytes());
    }

    pub fn vec3(&mut self, v: Vec3) {
        self.f32(v.x);
        self.f32(v.y);
        self.f32(v.z);
    }

    pub fn vec2(&mut self, v: Vec2) {
        self.f32(v.x);
        self.f32(v.y);
    }

    pub fn block_pos(&mut self, p: BlockPos) {
        self.vari32(p.x);
        self.vari32(p.y);
        self.vari32(p.z);
    }

    pub fn ublock_pos(&mut self, p: BlockPos) {
        self.vari32(p.x);
        self.varu32(p.y as u32);
        self.vari32(p.z);
    }

    pub fn uuid(&mut self, u: &uuid::Uuid) {
        let b = u.as_bytes();
        for i in 0..8 {
            self.buf.push(b[7 - i]);
        }
        for i in 0..8 {
            self.buf.push(b[15 - i]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_round_trip() {
        let u32s = [0u32, 1, 127, 128, 300, 16384, u32::MAX];
        let i32s = [0i32, 1, -1, 63, -64, 64, i32::MAX, i32::MIN];
        let u64s = [0u64, 1, 1 << 35, u64::MAX];
        let i64s = [0i64, -1, 1, i64::MAX, i64::MIN];
        let mut w = Writer::new();
        u32s.iter().for_each(|&v| w.varu32(v));
        i32s.iter().for_each(|&v| w.vari32(v));
        u64s.iter().for_each(|&v| w.varu64(v));
        i64s.iter().for_each(|&v| w.vari64(v));
        let mut r = Reader::new(w.as_slice());
        for &v in &u32s {
            assert_eq!(r.varu32().unwrap(), v);
        }
        for &v in &i32s {
            assert_eq!(r.vari32().unwrap(), v);
        }
        for &v in &u64s {
            assert_eq!(r.varu64().unwrap(), v);
        }
        for &v in &i64s {
            assert_eq!(r.vari64().unwrap(), v);
        }
        assert!(r.is_empty());
    }

    #[test]
    fn known_encodings() {
        let mut w = Writer::new();
        w.varu32(300);
        w.vari32(-1);
        w.vari32(1);
        assert_eq!(w.as_slice(), &[0xac, 0x02, 0x01, 0x02]);
    }

    #[test]
    fn overflow_and_eof() {
        let bad = [0xff; 6];
        assert!(matches!(
            Reader::new(&bad).varu32(),
            Err(Error::VarIntOverflow { .. })
        ));
        assert!(matches!(
            Reader::new(&[0x80]).varu32(),
            Err(Error::Eof { .. })
        ));
        assert!(Reader::new(&[5, b'a']).string().is_err());
        assert!(Reader::new(&[1, 2]).u32().is_err());
    }

    #[test]
    fn primitives_round_trip() {
        let id = uuid::Uuid::parse_str("00112233-4455-6677-8899-aabbccddeeff").unwrap();
        let mut w = Writer::new();
        w.string("héllo");
        w.bytes(&[1, 2, 3]);
        w.vec3(Vec3::new(1.5, -2.0, 3.25));
        w.block_pos(BlockPos::new(-5, -64, 7));
        w.ublock_pos(BlockPos::new(-5, 64, 7));
        w.uuid(&id);
        w.bool(true);
        w.f64(1.25);
        w.u16(0xbeef);
        w.string_u16("x");
        let mut r = Reader::new(w.as_slice());
        assert_eq!(r.string().unwrap(), "héllo");
        assert_eq!(r.bytes().unwrap(), &[1, 2, 3]);
        assert_eq!(r.vec3().unwrap(), Vec3::new(1.5, -2.0, 3.25));
        assert_eq!(r.block_pos().unwrap(), BlockPos::new(-5, -64, 7));
        assert_eq!(r.ublock_pos().unwrap(), BlockPos::new(-5, 64, 7));
        assert_eq!(r.uuid().unwrap(), id);
        assert!(r.bool().unwrap());
        assert_eq!(r.f64().unwrap(), 1.25);
        assert_eq!(r.u16().unwrap(), 0xbeef);
        assert_eq!(r.string_u16().unwrap(), "x");
        assert!(r.is_empty());
    }

    #[test]
    fn uuid_wire_order() {
        let id = uuid::Uuid::parse_str("00112233-4455-6677-8899-aabbccddeeff").unwrap();
        let mut w = Writer::new();
        w.uuid(&id);
        assert_eq!(
            w.as_slice(),
            &[
                0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x00, 0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa,
                0x99, 0x88
            ]
        );
    }
}
