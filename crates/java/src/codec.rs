//! Primitive wire types of the Java protocol: VarInt/VarLong, strings, big-endian numbers,
//! positions, UUIDs, angles, bit sets, optionals and length-prefixed arrays.
//!
//! [`Reader`] is a bounds-checked cursor over a byte slice; every read returns an [`Error`]
//! instead of panicking on malformed input. [`Writer`] appends to a `Vec<u8>`.

use crate::version::Version;
use mccore::BlockPos;
use std::fmt;
use uuid::Uuid;

/// Maximum string length (in UTF-16 code units) the protocol allows anywhere.
pub const MAX_STRING_LEN: usize = 32767;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Needed more bytes than were left.
    Eof {
        needed: usize,
        remaining: usize,
    },
    /// VarInt longer than 5 bytes or VarLong longer than 10.
    VarIntTooLong,
    /// String or array exceeds its declared maximum.
    TooLong {
        what: &'static str,
        len: usize,
        max: usize,
    },
    /// Negative length prefix.
    NegativeLength(i32),
    InvalidUtf8,
    /// A value outside its allowed set (enum ordinal, boolean byte, tag type, ...).
    Invalid(String),
    /// The packet id did not match what the decoder expected.
    UnexpectedId {
        expected: i32,
        got: i32,
    },
    /// Decoding a whole packet left bytes unread.
    TrailingBytes(usize),
    /// A data component this crate cannot skip (see `packets::slot`).
    UnsupportedComponent(i32),
    /// zlib error or size mismatch.
    Compression(String),
    /// The packet does not exist in the session's version.
    NotInVersion {
        packet: &'static str,
        version: &'static str,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Eof { needed, remaining } => {
                write!(
                    f,
                    "unexpected end of data: needed {needed}, {remaining} left"
                )
            }
            Error::VarIntTooLong => write!(f, "varint too long"),
            Error::TooLong { what, len, max } => write!(f, "{what} too long: {len} > {max}"),
            Error::NegativeLength(n) => write!(f, "negative length {n}"),
            Error::InvalidUtf8 => write!(f, "invalid utf-8"),
            Error::Invalid(s) => write!(f, "invalid value: {s}"),
            Error::UnexpectedId { expected, got } => {
                write!(
                    f,
                    "unexpected packet id 0x{got:02x}, expected 0x{expected:02x}"
                )
            }
            Error::TrailingBytes(n) => write!(f, "{n} trailing bytes"),
            Error::UnsupportedComponent(id) => write!(f, "unsupported data component {id}"),
            Error::Compression(s) => write!(f, "compression: {s}"),
            Error::NotInVersion { packet, version } => {
                write!(f, "{packet} does not exist in {version}")
            }
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Number of bytes `v` takes as a VarInt.
pub fn varint_len(v: i32) -> usize {
    let v = v as u32;
    match v {
        0..=0x7f => 1,
        0x80..=0x3fff => 2,
        0x4000..=0x1f_ffff => 3,
        0x20_0000..=0xfff_ffff => 4,
        _ => 5,
    }
}

/// Outcome of reading a VarInt from a possibly incomplete buffer (used by framing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarIntPeek {
    /// Value and number of bytes it occupied.
    Complete(i32, usize),
    /// More bytes are needed.
    Incomplete,
}

/// Read a VarInt from the front of `buf` without consuming, distinguishing "need more bytes"
/// from "malformed".
pub fn peek_varint(buf: &[u8]) -> Result<VarIntPeek> {
    let mut value: u32 = 0;
    for i in 0..5 {
        let Some(&b) = buf.get(i) else {
            return Ok(VarIntPeek::Incomplete);
        };
        value |= ((b & 0x7f) as u32) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(VarIntPeek::Complete(value as i32, i + 1));
        }
    }
    Err(Error::VarIntTooLong)
}

/// Convert a wire angle (1/256 turn) to degrees in `[0, 360)`.
pub fn angle_to_degrees(a: u8) -> f32 {
    a as f32 * 360.0 / 256.0
}

/// Convert degrees to a wire angle, wrapping.
pub fn degrees_to_angle(d: f32) -> u8 {
    ((d * 256.0 / 360.0).floor() as i32 & 0xff) as u8
}

/// Pack a block position as the protocol's 64-bit Position.
pub fn pack_position(p: BlockPos) -> i64 {
    (((p.x as i64) & 0x3ff_ffff) << 38)
        | (((p.z as i64) & 0x3ff_ffff) << 12)
        | ((p.y as i64) & 0xfff)
}

/// Unpack a protocol Position.
pub fn unpack_position(v: i64) -> BlockPos {
    let x = (v >> 38) as i32;
    let y = ((v << 52) >> 52) as i32;
    let z = ((v << 26) >> 38) as i32;
    BlockPos::new(x, y, z)
}

/// Length of a string in UTF-16 code units (what the protocol's max lengths count).
fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// Bounds-checked cursor over a byte slice.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    version: &'static Version,
}

impl<'a> Reader<'a> {
    /// A reader whose version context is [`crate::version::oldest`].
    pub fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader::with_version(buf, crate::version::oldest())
    }

    /// A reader that resolves version-specific registries (data component types) in `version`.
    pub fn with_version(buf: &'a [u8], version: &'static Version) -> Reader<'a> {
        Reader {
            buf,
            pos: 0,
            version,
        }
    }

    /// The version this reader decodes for.
    pub fn version(&self) -> &'static Version {
        self.version
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// The unread rest without consuming it.
    pub fn rest(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    /// The bytes consumed between `start` (an earlier [`Reader::position`]) and now.
    pub fn since(&self, start: usize) -> &'a [u8] {
        &self.buf[start.min(self.pos)..self.pos]
    }

    /// Error unless everything has been read.
    pub fn finish(&self) -> Result<()> {
        match self.remaining() {
            0 => Ok(()),
            n => Err(Error::TrailingBytes(n)),
        }
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.remaining() {
            return Err(Error::Eof {
                needed: n,
                remaining: self.remaining(),
            });
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.bytes(n).map(|_| ())
    }

    /// Consume and return everything left.
    pub fn take_rest(&mut self) -> &'a [u8] {
        let s = &self.buf[self.pos..];
        self.pos = self.buf.len();
        s
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.bytes(N)?);
        Ok(a)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    pub fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }
    pub fn bool(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(Error::Invalid(format!("boolean byte {b}"))),
        }
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    pub fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.array()?))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.array()?))
    }
    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.array()?))
    }
    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.array()?))
    }
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_be_bytes(self.array()?))
    }
    pub fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_be_bytes(self.array()?))
    }

    pub fn varint(&mut self) -> Result<i32> {
        let mut value: u32 = 0;
        for i in 0..5 {
            let b = self.u8()?;
            value |= ((b & 0x7f) as u32) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(value as i32);
            }
        }
        Err(Error::VarIntTooLong)
    }

    pub fn varlong(&mut self) -> Result<i64> {
        let mut value: u64 = 0;
        for i in 0..10 {
            let b = self.u8()?;
            value |= ((b & 0x7f) as u64) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(value as i64);
            }
        }
        Err(Error::VarIntTooLong)
    }

    /// A non-negative VarInt length, also bounded by `max`.
    pub fn length(&mut self, what: &'static str, max: usize) -> Result<usize> {
        let n = self.varint()?;
        if n < 0 {
            return Err(Error::NegativeLength(n));
        }
        let n = n as usize;
        if n > max {
            return Err(Error::TooLong { what, len: n, max });
        }
        Ok(n)
    }

    /// An element count for an array whose elements take at least `min_elem_size` bytes; rejects
    /// counts that cannot possibly fit in the remaining input (protects allocations).
    pub fn count(&mut self, what: &'static str, max: usize, min_elem_size: usize) -> Result<usize> {
        let n = self.length(what, max)?;
        if n.saturating_mul(min_elem_size) > self.remaining() {
            return Err(Error::Eof {
                needed: n.saturating_mul(min_elem_size),
                remaining: self.remaining(),
            });
        }
        Ok(n)
    }

    /// String with a maximum length in UTF-16 code units (`max_chars`).
    pub fn string(&mut self, max_chars: usize) -> Result<String> {
        let n = self.length("string bytes", max_chars.saturating_mul(3))?;
        let s = std::str::from_utf8(self.bytes(n)?).map_err(|_| Error::InvalidUtf8)?;
        let chars = utf16_len(s);
        if chars > max_chars {
            return Err(Error::TooLong {
                what: "string",
                len: chars,
                max: max_chars,
            });
        }
        Ok(s.to_owned())
    }

    /// Identifier (string of at most 32767 chars). Not validated beyond that.
    pub fn identifier(&mut self) -> Result<String> {
        self.string(MAX_STRING_LEN)
    }

    pub fn uuid(&mut self) -> Result<Uuid> {
        let hi = self.u64()?;
        let lo = self.u64()?;
        Ok(Uuid::from_u64_pair(hi, lo))
    }

    pub fn block_pos(&mut self) -> Result<BlockPos> {
        Ok(unpack_position(self.i64()?))
    }

    /// Raw angle byte (1/256 turns); see [`angle_to_degrees`].
    pub fn angle(&mut self) -> Result<u8> {
        self.u8()
    }

    /// VarInt-length-prefixed byte array with a maximum length.
    pub fn byte_array(&mut self, max: usize) -> Result<&'a [u8]> {
        let n = self.length("byte array", max)?;
        self.bytes(n)
    }

    /// BitSet: VarInt count of longs, then the longs.
    pub fn bitset(&mut self) -> Result<Vec<u64>> {
        let n = self.count("bitset", usize::MAX, 8)?;
        (0..n).map(|_| self.u64()).collect()
    }

    /// BitSet as `ByteBufCodecs.BIT_SET` writes it (light masks): a VarInt-prefixed byte array
    /// (`BitSet.toByteArray`, little-endian), returned as longs like [`Reader::bitset`].
    pub fn bitset_bytes(&mut self) -> Result<Vec<u64>> {
        let bytes = self.byte_array(usize::MAX)?;
        Ok(bytes
            .chunks(8)
            .map(|c| {
                let mut b = [0u8; 8];
                b[..c.len()].copy_from_slice(c);
                u64::from_le_bytes(b)
            })
            .collect())
    }

    /// Fixed BitSet of `bits` bits: `ceil(bits / 8)` bytes.
    pub fn fixed_bitset(&mut self, bits: usize) -> Result<Vec<u8>> {
        Ok(self.bytes(bits.div_ceil(8))?.to_vec())
    }

    /// Prefixed Optional: boolean then the value if true.
    pub fn option<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<Option<T>> {
        if self.bool()? {
            Ok(Some(f(self)?))
        } else {
            Ok(None)
        }
    }

    /// Prefixed Array with a maximum count; each element takes at least one byte.
    pub fn array_of<T>(
        &mut self,
        max: usize,
        mut f: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let n = self.count("array", max, 1)?;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(f(self)?);
        }
        Ok(v)
    }
}

/// Appending writer. Like [`Reader`], it carries the version whose layouts it writes.
#[derive(Debug, Clone)]
pub struct Writer {
    pub buf: Vec<u8>,
    version: &'static Version,
}

impl Default for Writer {
    fn default() -> Writer {
        Writer::from_vec(Vec::new())
    }
}

impl Writer {
    /// A writer for [`crate::version::oldest`].
    pub fn new() -> Writer {
        Writer::default()
    }

    pub fn with_capacity(n: usize) -> Writer {
        Writer::from_vec(Vec::with_capacity(n))
    }

    /// Append to `buf`, for [`crate::version::oldest`].
    pub fn from_vec(buf: Vec<u8>) -> Writer {
        Writer {
            buf,
            version: crate::version::oldest(),
        }
    }

    /// A writer for `version`'s layouts.
    pub fn with_version(n: usize, version: &'static Version) -> Writer {
        Writer {
            buf: Vec::with_capacity(n),
            version,
        }
    }

    /// The version this writer encodes for.
    pub fn version(&self) -> &'static Version {
        self.version
    }

    pub fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(b);
        self
    }
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }
    pub fn i8(&mut self, v: i8) -> &mut Self {
        self.u8(v as u8)
    }
    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(v as u8)
    }
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }
    pub fn i16(&mut self, v: i16) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }
    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }
    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }
    pub fn f32(&mut self, v: f32) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }
    pub fn f64(&mut self, v: f64) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    pub fn varint(&mut self, v: i32) -> &mut Self {
        let mut v = v as u32;
        loop {
            if v & !0x7f == 0 {
                self.buf.push(v as u8);
                return self;
            }
            self.buf.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
    }

    pub fn varlong(&mut self, v: i64) -> &mut Self {
        let mut v = v as u64;
        loop {
            if v & !0x7f == 0 {
                self.buf.push(v as u8);
                return self;
            }
            self.buf.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
    }

    /// Length prefix for an array or byte string.
    pub fn length(&mut self, n: usize) -> &mut Self {
        self.varint(n as i32)
    }

    pub fn string(&mut self, s: &str) -> &mut Self {
        self.length(s.len());
        self.bytes(s.as_bytes())
    }

    pub fn identifier(&mut self, s: &str) -> &mut Self {
        self.string(s)
    }

    pub fn uuid(&mut self, u: &Uuid) -> &mut Self {
        let (hi, lo) = u.as_u64_pair();
        self.u64(hi).u64(lo)
    }

    pub fn block_pos(&mut self, p: BlockPos) -> &mut Self {
        self.i64(pack_position(p))
    }

    pub fn angle(&mut self, a: u8) -> &mut Self {
        self.u8(a)
    }

    pub fn byte_array(&mut self, b: &[u8]) -> &mut Self {
        self.length(b.len());
        self.bytes(b)
    }

    pub fn bitset(&mut self, longs: &[u64]) -> &mut Self {
        self.length(longs.len());
        for l in longs {
            self.u64(*l);
        }
        self
    }

    /// BitSet in the `ByteBufCodecs.BIT_SET` form (see [`Reader::bitset_bytes`]): little-endian
    /// bytes without trailing zero bytes, as `BitSet.toByteArray` produces.
    pub fn bitset_bytes(&mut self, longs: &[u64]) -> &mut Self {
        let mut bytes: Vec<u8> = longs.iter().flat_map(|l| l.to_le_bytes()).collect();
        while bytes.last() == Some(&0) {
            bytes.pop();
        }
        self.byte_array(&bytes)
    }

    /// Fixed BitSet bytes, padded or truncated to `ceil(bits / 8)`.
    pub fn fixed_bitset(&mut self, bits: usize, data: &[u8]) -> &mut Self {
        let n = bits.div_ceil(8);
        for i in 0..n {
            self.u8(data.get(i).copied().unwrap_or(0));
        }
        self
    }

    pub fn option<T>(&mut self, v: &Option<T>, f: impl FnOnce(&mut Self, &T)) -> &mut Self {
        match v {
            Some(x) => {
                self.bool(true);
                f(self, x);
            }
            None => {
                self.bool(false);
            }
        }
        self
    }

    pub fn array_of<T>(&mut self, items: &[T], mut f: impl FnMut(&mut Self, &T)) -> &mut Self {
        self.length(items.len());
        for x in items {
            f(self, x);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint_bytes(v: i32) -> Vec<u8> {
        let mut w = Writer::new();
        w.varint(v);
        w.into_inner()
    }

    #[test]
    fn varint_known_vectors() {
        // From the wiki's VarInt examples.
        let cases: &[(i32, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (2, &[0x02]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (255, &[0xff, 0x01]),
            (25565, &[0xdd, 0xc7, 0x01]),
            (2097151, &[0xff, 0xff, 0x7f]),
            (2147483647, &[0xff, 0xff, 0xff, 0xff, 0x07]),
            (-1, &[0xff, 0xff, 0xff, 0xff, 0x0f]),
            (-2147483648, &[0x80, 0x80, 0x80, 0x80, 0x08]),
        ];
        for (v, bytes) in cases {
            assert_eq!(varint_bytes(*v), *bytes, "encode {v}");
            assert_eq!(Reader::new(bytes).varint().unwrap(), *v, "decode {v}");
            assert_eq!(varint_len(*v), bytes.len());
            assert_eq!(
                peek_varint(bytes).unwrap(),
                VarIntPeek::Complete(*v, bytes.len())
            );
        }
        assert_eq!(peek_varint(&[0x80]).unwrap(), VarIntPeek::Incomplete);
        assert_eq!(
            peek_varint(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x01]),
            Err(Error::VarIntTooLong)
        );
        assert_eq!(
            Reader::new(&[0xff, 0xff, 0xff, 0xff, 0xff, 0x01]).varint(),
            Err(Error::VarIntTooLong)
        );
        assert!(matches!(
            Reader::new(&[0x80]).varint(),
            Err(Error::Eof { .. })
        ));
    }

    #[test]
    fn varlong_known_vectors() {
        let cases: &[(i64, &[u8])] = &[
            (0, &[0x00]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (2147483647, &[0xff, 0xff, 0xff, 0xff, 0x07]),
            (
                9223372036854775807,
                &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f],
            ),
            (
                -1,
                &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01],
            ),
            (
                -9223372036854775808,
                &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01],
            ),
        ];
        for (v, bytes) in cases {
            let mut w = Writer::new();
            w.varlong(*v);
            assert_eq!(w.buf, *bytes);
            assert_eq!(Reader::new(bytes).varlong().unwrap(), *v);
        }
    }

    #[test]
    fn position_known_vector() {
        // Wiki example: x=18357644, z=-20882616, y=831.
        let bits = "0100011000000111011000110010110000010101101101001000001100111111";
        let v = u64::from_str_radix(bits, 2).unwrap() as i64;
        let p = unpack_position(v);
        assert_eq!(p, BlockPos::new(18357644, 831, -20882616));
        assert_eq!(pack_position(p), v);
        for p in [
            BlockPos::new(0, 0, 0),
            BlockPos::new(-1, -64, -1),
            BlockPos::new(-33554432, -2048, 33554431),
            BlockPos::new(33554431, 2047, -33554432),
        ] {
            assert_eq!(unpack_position(pack_position(p)), p);
        }
    }

    #[test]
    fn primitives_round_trip() {
        let u = Uuid::from_u128(0x0123_4567_89ab_cdef_fedc_ba98_7654_3210);
        let mut w = Writer::new();
        w.bool(true)
            .i8(-5)
            .u16(65535)
            .i16(-2)
            .i32(-123456)
            .i64(i64::MIN)
            .f32(1.5)
            .f64(-2.25)
            .string("héllo §a")
            .uuid(&u)
            .angle(200)
            .byte_array(&[1, 2, 3])
            .bitset(&[1, 1 << 63])
            .fixed_bitset(20, &[0xff, 0x01])
            .option(&Some(7i32), |w, v| {
                w.varint(*v);
            })
            .option(&None::<i32>, |w, v| {
                w.varint(*v);
            })
            .array_of(&["a", "bc"], |w, s| {
                w.string(s);
            });
        let mut r = Reader::new(&w.buf);
        assert!(r.bool().unwrap());
        assert_eq!(r.i8().unwrap(), -5);
        assert_eq!(r.u16().unwrap(), 65535);
        assert_eq!(r.i16().unwrap(), -2);
        assert_eq!(r.i32().unwrap(), -123456);
        assert_eq!(r.i64().unwrap(), i64::MIN);
        assert_eq!(r.f32().unwrap(), 1.5);
        assert_eq!(r.f64().unwrap(), -2.25);
        assert_eq!(r.string(16).unwrap(), "héllo §a");
        assert_eq!(r.uuid().unwrap(), u);
        assert_eq!(r.angle().unwrap(), 200);
        assert_eq!(r.byte_array(3).unwrap(), &[1, 2, 3]);
        assert_eq!(r.bitset().unwrap(), vec![1, 1 << 63]);
        assert_eq!(r.fixed_bitset(20).unwrap(), vec![0xff, 0x01, 0x00]);
        assert_eq!(r.option(|r| r.varint()).unwrap(), Some(7));
        assert_eq!(r.option(|r| r.varint()).unwrap(), None);
        assert_eq!(
            r.array_of(10, |r| r.string(10)).unwrap(),
            vec!["a".to_string(), "bc".to_string()]
        );
        r.finish().unwrap();
    }

    #[test]
    fn string_limits_and_errors() {
        let mut w = Writer::new();
        w.string("abcdef");
        assert!(matches!(
            Reader::new(&w.buf).string(5),
            Err(Error::TooLong { .. })
        ));
        // Supplementary characters count as two UTF-16 units.
        let mut w = Writer::new();
        w.string("😀😀");
        assert!(Reader::new(&w.buf).string(4).is_ok());
        assert!(Reader::new(&w.buf).string(3).is_err());
        assert_eq!(
            Reader::new(&[0x02, 0xff, 0xfe]).string(10),
            Err(Error::InvalidUtf8)
        );
        assert!(matches!(
            Reader::new(&[0x05, b'a']).string(10),
            Err(Error::Eof { .. })
        ));
        assert_eq!(
            Reader::new(&[0x02]).bool(),
            Err(Error::Invalid("boolean byte 2".into()))
        );
        assert_eq!(
            Reader::new(&[0xff, 0xff, 0xff, 0xff, 0x0f]).byte_array(10),
            Err(Error::NegativeLength(-1))
        );
        // Array counts larger than the remaining input are rejected before allocating.
        assert!(
            Reader::new(&[0xff, 0xff, 0x7f])
                .array_of(usize::MAX, |r| r.u8())
                .is_err()
        );
    }

    #[test]
    fn angles() {
        assert_eq!(angle_to_degrees(64), 90.0);
        assert_eq!(degrees_to_angle(90.0), 64);
        assert_eq!(degrees_to_angle(-90.0), 192);
        assert_eq!(degrees_to_angle(360.0), 0);
    }

    #[test]
    fn byte_array_bitsets() {
        // Light masks of a 26.4.1 chunk: sky 0b110, block 0b10, empty sky 0b1, empty block 0b101.
        let wire = [1u8, 6, 1, 2, 1, 1, 1, 5, 0];
        let mut r = Reader::new(&wire);
        let masks: Vec<Vec<u64>> = (0..5).map(|_| r.bitset_bytes().unwrap()).collect();
        assert_eq!(masks, vec![vec![6], vec![2], vec![1], vec![5], vec![]]);
        let mut w = Writer::new();
        for m in &masks {
            w.bitset_bytes(m);
        }
        assert_eq!(w.buf, wire);
        let mut w = Writer::new();
        w.bitset_bytes(&[1 << 63, 0x1ff]);
        let mut r = Reader::new(&w.buf);
        assert_eq!(r.byte_array(64).unwrap().len(), 10);
        let mut r = Reader::new(&w.buf);
        assert_eq!(r.bitset_bytes().unwrap(), vec![1 << 63, 0x1ff]);
    }
}
