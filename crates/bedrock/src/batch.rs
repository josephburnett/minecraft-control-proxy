//! Game packet batches (gophertunnel `minecraft/protocol/packet/encoder.go` / `decoder.go`).
//!
//! A RakNet payload carrying game data is a batch:
//!
//! ```text
//! 0xFE  [encrypted: ( [compression byte] payload ) ++ 8-byte trailer]
//! ```
//!
//! - Before `NetworkSettings` there is no compression byte and no compression.
//! - After `NetworkSettings` every batch starts with an algorithm byte: `0x00` raw deflate,
//!   `0x01` snappy (block format), `0xFF` uncompressed. Senders use `0xFF` when the uncompressed
//!   payload is shorter than the negotiated threshold. `NetworkSettings` itself carries the algorithm
//!   as u16 (0, 1, 0xFFFF); with 0xFFFF every batch still has the `0xFF` byte.
//! - After the encryption handshake, everything after `0xFE` is encrypted (see [`crate::crypto`]).
//! - The (decompressed) payload is a sequence of varuint32-length-prefixed packets. Each packet starts
//!   with a varuint32 header: id in bits 0-9, sender subclient in bits 10-11, target subclient in
//!   bits 12-13.
//!
//! Decoding keeps packets as slices of one buffer so the relay can forward original bytes.
//!
//! NetherNet frames messages itself and encrypts with DTLS, so on NetherNet there is no `0xFE`
//! header (go-nethernet `Conn.BatchHeader` returns nil) and no Minecraft encryption
//! (`DisableEncryption`); see [`BatchEncoder::set_header`] / [`BatchDecoder::set_header`].

use crate::codec::{Error, Reader, Result, Writer, invalid};
use crate::crypto::{Decryptor, Encryptor};
use std::io::Read;

pub const HEADER: u8 = 0xFE;

/// gophertunnel rejects batches with more packets than this when reading from a client.
pub const MAX_PACKETS_IN_BATCH: usize = 812;

/// Default decompressed size limit (gophertunnel `DefaultMaxDecompressedLen`).
pub const DEFAULT_MAX_DECOMPRESSED: usize = 16 * 1024 * 1024;

/// Compression algorithm negotiated by `NetworkSettings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    Flate,
    Snappy,
    None,
}

impl Compression {
    /// From the `NetworkSettings.CompressionAlgorithm` u16.
    pub fn from_settings_id(id: u16) -> Option<Compression> {
        match id {
            0 => Some(Compression::Flate),
            1 => Some(Compression::Snappy),
            0xffff => Some(Compression::None),
            _ => None,
        }
    }

    pub fn settings_id(self) -> u16 {
        match self {
            Compression::Flate => 0,
            Compression::Snappy => 1,
            Compression::None => 0xffff,
        }
    }

    /// The per-batch algorithm byte.
    pub fn byte(self) -> u8 {
        match self {
            Compression::Flate => 0x00,
            Compression::Snappy => 0x01,
            Compression::None => 0xff,
        }
    }

    pub fn from_byte(b: u8) -> Option<Compression> {
        match b {
            0x00 => Some(Compression::Flate),
            0x01 => Some(Compression::Snappy),
            0xff => Some(Compression::None),
            _ => None,
        }
    }
}

/// Packet header (the leading varuint32 of every packet).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PacketHeader {
    pub id: u32,
    pub sender_subclient: u8,
    pub target_subclient: u8,
}

impl PacketHeader {
    pub fn new(id: u32) -> PacketHeader {
        PacketHeader {
            id,
            ..Default::default()
        }
    }

    pub fn encode(&self, w: &mut Writer) {
        w.varu32(
            (self.id & 0x3ff)
                | ((self.sender_subclient as u32 & 3) << 10)
                | ((self.target_subclient as u32 & 3) << 12),
        );
    }

    pub fn decode(r: &mut Reader<'_>) -> Result<PacketHeader> {
        let v = r.varu32()?;
        Ok(PacketHeader {
            id: v & 0x3ff,
            sender_subclient: ((v >> 10) & 3) as u8,
            target_subclient: ((v >> 12) & 3) as u8,
        })
    }
}

/// Packet id and header length of a packet (the hot-path peek).
pub fn peek_id(packet: &[u8]) -> Result<(u32, usize)> {
    let mut r = Reader::new(packet);
    let h = PacketHeader::decode(&mut r)?;
    Ok((h.id, r.position()))
}

/// Split a decompressed batch payload into packets (each including its header).
pub fn split_packets(payload: &[u8]) -> Result<Vec<&[u8]>> {
    let mut out = Vec::new();
    let mut r = Reader::new(payload);
    while !r.is_empty() {
        let n = r.varu32()? as usize;
        if n == 0 {
            return invalid("empty packet in batch");
        }
        out.push(r.take(n)?);
    }
    Ok(out)
}

/// Append length-prefixed packets to `out`.
pub fn join_packets<P: AsRef<[u8]>>(packets: &[P], out: &mut Vec<u8>) {
    let mut w = Writer {
        buf: std::mem::take(out),
    };
    for p in packets {
        w.bytes(p.as_ref());
    }
    *out = w.buf;
}

fn compress(c: Compression, data: &[u8]) -> Result<Vec<u8>> {
    match c {
        Compression::None => Ok(data.to_vec()),
        Compression::Flate => {
            use std::io::Write;
            let mut e = flate2::write::DeflateEncoder::new(
                Vec::with_capacity(data.len() / 2 + 64),
                flate2::Compression::new(6),
            );
            e.write_all(data)
                .and_then(|_| e.finish())
                .map_err(|e| Error::Invalid(format!("deflate: {e}")))
        }
        Compression::Snappy => snap::raw::Encoder::new()
            .compress_vec(data)
            .map_err(|e| Error::Invalid(format!("snappy: {e}"))),
    }
}

fn decompress(c: Compression, data: &[u8], limit: usize) -> Result<Vec<u8>> {
    match c {
        Compression::None => {
            if data.len() > limit {
                return invalid(format!("batch size {} exceeds limit {limit}", data.len()));
            }
            Ok(data.to_vec())
        }
        Compression::Flate => {
            let mut out = Vec::with_capacity((data.len() * 2).clamp(1024, limit.max(1024)));
            flate2::read::DeflateDecoder::new(data)
                .take(limit as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| Error::Invalid(format!("inflate: {e}")))?;
            if out.len() > limit {
                return invalid(format!("decompressed batch exceeds limit {limit}"));
            }
            Ok(out)
        }
        Compression::Snappy => {
            let n = snap::raw::decompress_len(data)
                .map_err(|e| Error::Invalid(format!("snappy: {e}")))?;
            if n > limit {
                return invalid(format!("decompressed batch {n} exceeds limit {limit}"));
            }
            snap::raw::Decoder::new()
                .decompress_vec(data)
                .map_err(|e| Error::Invalid(format!("snappy: {e}")))
        }
    }
}

/// Outgoing framing state for one leg.
pub struct BatchEncoder {
    /// Write the `0xFE` header (false on NetherNet).
    header: bool,
    /// `None` until `NetworkSettings` has been sent/received on this leg.
    compression: Option<Compression>,
    threshold: usize,
    encryptor: Option<Encryptor>,
}

impl Default for BatchEncoder {
    fn default() -> Self {
        BatchEncoder::new()
    }
}

impl BatchEncoder {
    pub fn new() -> BatchEncoder {
        BatchEncoder {
            header: true,
            compression: None,
            threshold: 0,
            encryptor: None,
        }
    }

    /// Whether frames start with the `0xFE` header (default true; false on NetherNet).
    pub fn set_header(&mut self, on: bool) {
        self.header = on;
    }

    /// Enable compression after `NetworkSettings`. Payloads shorter than `threshold` are sent with
    /// the `0xFF` (none) byte.
    pub fn enable_compression(&mut self, c: Compression, threshold: usize) {
        self.compression = Some(c);
        self.threshold = threshold;
    }

    pub fn enable_encryption(&mut self, e: Encryptor) {
        self.encryptor = Some(e);
    }

    pub fn compression(&self) -> Option<Compression> {
        self.compression
    }

    pub fn is_encrypted(&self) -> bool {
        self.encryptor.is_some()
    }

    /// Frame packets (each including its header) into one RakNet payload.
    pub fn encode<P: AsRef<[u8]>>(&mut self, packets: &[P]) -> Result<Vec<u8>> {
        let total: usize = packets.iter().map(|p| p.as_ref().len() + 5).sum();
        let mut payload = Vec::with_capacity(total);
        join_packets(packets, &mut payload);
        self.encode_payload(&payload)
    }

    /// Frame an already length-prefixed payload.
    pub fn encode_payload(&mut self, payload: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(payload.len() + 16);
        let start = usize::from(self.header);
        if self.header {
            out.push(HEADER);
        }
        match self.compression {
            None => out.extend_from_slice(payload),
            Some(c) => {
                let c = if payload.len() < self.threshold {
                    Compression::None
                } else {
                    c
                };
                out.push(c.byte());
                if c == Compression::None {
                    out.extend_from_slice(payload);
                } else {
                    out.extend_from_slice(&compress(c, payload)?);
                }
            }
        }
        if let Some(enc) = &mut self.encryptor {
            let mut body = out.split_off(start);
            enc.encrypt(&mut body);
            out.extend_from_slice(&body);
        }
        Ok(out)
    }
}

/// Incoming framing state for one leg.
pub struct BatchDecoder {
    header: bool,
    compression: bool,
    max_decompressed: usize,
    decryptor: Option<Decryptor>,
}

impl Default for BatchDecoder {
    fn default() -> Self {
        BatchDecoder::new()
    }
}

/// A decoded batch: the payload buffer and the packet ranges inside it.
#[derive(Debug, Clone, Default)]
pub struct Batch {
    buf: Vec<u8>,
    ranges: Vec<(usize, usize)>,
    /// Algorithm byte the batch arrived with (`None` before `NetworkSettings`).
    pub compression: Option<Compression>,
}

impl Batch {
    /// Parse a decompressed payload held in `buf[offset..]`.
    fn from_payload(
        buf: Vec<u8>,
        offset: usize,
        compression: Option<Compression>,
    ) -> Result<Batch> {
        let mut ranges = Vec::new();
        let mut r = Reader::new(&buf[offset..]);
        while !r.is_empty() {
            let n = r.varu32()? as usize;
            if n == 0 {
                return invalid("empty packet in batch");
            }
            let start = offset + r.position();
            r.skip(n)?;
            ranges.push((start, start + n));
        }
        Ok(Batch {
            buf,
            ranges,
            compression,
        })
    }

    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<&[u8]> {
        self.ranges.get(i).map(|&(a, b)| &self.buf[a..b])
    }

    /// Packet slices (each including its header) in order.
    pub fn packets(&self) -> Vec<&[u8]> {
        self.ranges.iter().map(|&(a, b)| &self.buf[a..b]).collect()
    }

    pub fn iter(&self) -> impl Iterator<Item = &[u8]> {
        self.ranges.iter().map(|&(a, b)| &self.buf[a..b])
    }
}

impl BatchDecoder {
    pub fn new() -> BatchDecoder {
        BatchDecoder {
            header: true,
            compression: false,
            max_decompressed: DEFAULT_MAX_DECOMPRESSED,
            decryptor: None,
        }
    }

    /// Whether frames start with the `0xFE` header (default true; false on NetherNet).
    pub fn set_header(&mut self, on: bool) {
        self.header = on;
    }

    /// Expect the algorithm byte from now on. Any known algorithm is accepted per batch (the
    /// proxy is no stricter than the peer it relays for).
    pub fn enable_compression(&mut self, max_decompressed: usize) {
        self.compression = true;
        if max_decompressed > 0 {
            self.max_decompressed = max_decompressed;
        }
    }

    pub fn enable_encryption(&mut self, d: Decryptor) {
        self.decryptor = Some(d);
    }

    pub fn is_encrypted(&self) -> bool {
        self.decryptor.is_some()
    }

    /// Decode one RakNet payload. Takes ownership so uncompressed batches are not copied.
    pub fn decode(&mut self, mut frame: Vec<u8>) -> Result<Batch> {
        let h = usize::from(self.header);
        match frame.first() {
            Some(&HEADER) => {}
            Some(&b) if self.header => return invalid(format!("invalid batch header {b:#04x}")),
            Some(_) => {}
            None => return invalid("empty batch"),
        }
        let mut end = frame.len();
        if let Some(dec) = &mut self.decryptor {
            let n = dec
                .decrypt(&mut frame[h..])
                .map_err(|e| Error::Invalid(e.to_string()))?;
            end = h + n;
        }
        frame.truncate(end);
        if !self.compression {
            if frame.len() - h > self.max_decompressed {
                return invalid("batch exceeds size limit");
            }
            return Batch::from_payload(frame, h, None);
        }
        let Some(&alg) = frame.get(h) else {
            return invalid("missing compression algorithm byte");
        };
        let Some(c) = Compression::from_byte(alg) else {
            return invalid(format!("unknown compression algorithm {alg:#04x}"));
        };
        if c == Compression::None {
            if frame.len() - h - 1 > self.max_decompressed {
                return invalid("batch exceeds size limit");
            }
            return Batch::from_payload(frame, h + 1, Some(c));
        }
        let payload = decompress(c, &frame[h + 1..], self.max_decompressed)?;
        Batch::from_payload(payload, 0, Some(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::session_ciphers;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn sample() -> Vec<Vec<u8>> {
        vec![
            vec![0xc1, 0x01, 0, 0, 0x08, 0xb1],
            vec![0x09; 300],
            b"hello hello hello hello hello".to_vec(),
        ]
    }

    #[test]
    fn header_bits() {
        let mut w = Writer::new();
        PacketHeader {
            id: 0x9c,
            sender_subclient: 1,
            target_subclient: 2,
        }
        .encode(&mut w);
        let (id, n) = peek_id(w.as_slice()).unwrap();
        assert_eq!((id, n), (0x9c, w.len()));
        let h = PacketHeader::decode(&mut Reader::new(w.as_slice())).unwrap();
        assert_eq!((h.sender_subclient, h.target_subclient), (1, 2));
        assert!(peek_id(&[]).is_err());
        assert_eq!(peek_id(&[0x01, 0xff]).unwrap(), (1, 1));
    }

    #[test]
    fn pre_settings_round_trip() {
        let mut e = BatchEncoder::new();
        let mut d = BatchDecoder::new();
        let frame = e.encode(&sample()).unwrap();
        assert_eq!(frame[0], 0xfe);
        assert_eq!(frame[1], 6); // first length prefix, no compression byte
        let b = d.decode(frame).unwrap();
        assert_eq!(
            b.packets(),
            sample().iter().map(|p| &p[..]).collect::<Vec<_>>()
        );
        assert_eq!(b.compression, None);
    }

    #[test]
    fn all_algorithms_round_trip_with_threshold() {
        for c in [Compression::Flate, Compression::Snappy, Compression::None] {
            for threshold in [0usize, 1, 100_000] {
                let mut e = BatchEncoder::new();
                e.enable_compression(c, threshold);
                let mut d = BatchDecoder::new();
                d.enable_compression(0);
                let frame = e.encode(&sample()).unwrap();
                let expect_byte = if threshold > 1000 { 0xff } else { c.byte() };
                assert_eq!(frame[1], expect_byte, "{c:?} {threshold}");
                let b = d.decode(frame).unwrap();
                assert_eq!(b.len(), 3);
                assert_eq!(b.get(1).unwrap(), &sample()[1][..]);
                assert_eq!(b.packets()[2], &sample()[2][..]);
            }
        }
    }

    #[test]
    fn encrypted_round_trip() {
        let (enc_a, dec_a) = session_ciphers([3; 32]);
        let mut e = BatchEncoder::new();
        e.enable_compression(Compression::Flate, 1);
        e.enable_encryption(enc_a);
        let mut d = BatchDecoder::new();
        d.enable_compression(0);
        d.enable_encryption(dec_a);
        for _ in 0..3 {
            let frame = e.encode(&sample()).unwrap();
            let b = d.decode(frame).unwrap();
            assert_eq!(b.len(), 3);
        }
        let mut frame = e.encode(&sample()).unwrap();
        let last = frame.len() - 1;
        frame[last] ^= 1;
        assert!(d.decode(frame).is_err());
    }

    #[test]
    fn decodes_gophertunnel_frames() {
        // Produced by gophertunnel v1.63.0 packet.Encoder with threshold 0.
        let flate = hex("fe00001a00e5ff1768656c6c6f2068656c6c6f2068656c6c6f2068656c6c6f01010300");
        let snappy = hex("fe011a641768656c6c6f2068656c6c6f2068656c6c6f2068656c6c6f0101");
        for f in [flate, snappy] {
            let mut d = BatchDecoder::new();
            d.enable_compression(0);
            let b = d.decode(f).unwrap();
            assert_eq!(
                b.packets(),
                vec![&b"hello hello hello hello"[..], &[0x01][..]]
            );
        }
        // Encrypted frame (crypto vectors) with compression byte 0xFF.
        let key: [u8; 32] = hex("df8434824f185bb19521e33092c818b5043c8917d35b601af749db7cae02bd25")
            .try_into()
            .unwrap();
        let (_, dec) = session_ciphers(key);
        let mut d = BatchDecoder::new();
        d.enable_compression(0);
        d.enable_encryption(dec);
        let b = d
            .decode(hex("fe35e908107014a33a3d461167dd6f7764ecf3b399c1e1"))
            .unwrap();
        assert_eq!(b.packets(), vec![&b"hello"[..], &b"world!"[..]]);
    }

    #[test]
    fn malformed_batches() {
        let mut d = BatchDecoder::new();
        assert!(d.decode(vec![]).is_err());
        assert!(d.decode(vec![0xfd, 1, 1]).is_err());
        assert!(d.decode(vec![0xfe, 5, 1]).is_err());
        assert!(d.decode(vec![0xfe, 0]).is_err());
        d.enable_compression(0);
        assert!(d.decode(vec![0xfe]).is_err());
        assert!(d.decode(vec![0xfe, 0x07, 1]).is_err());
        assert!(d.decode(vec![0xfe, 0x00, 0xff, 0xff]).is_err());
        assert!(d.decode(vec![0xfe, 0x01, 0xff, 0xff, 0xff]).is_err());
        // Decompression bomb guard.
        let mut e = BatchEncoder::new();
        e.enable_compression(Compression::Flate, 0);
        let big = vec![vec![0u8; 100_000]];
        let frame = e.encode(&big).unwrap();
        let mut small = BatchDecoder::new();
        small.enable_compression(1000);
        assert!(small.decode(frame).is_err());
        // Every prefix of a valid frame is handled without panicking.
        let mut e = BatchEncoder::new();
        e.enable_compression(Compression::Snappy, 0);
        let frame = e.encode(&sample()).unwrap();
        for cut in 0..frame.len() {
            let _ = d.decode(frame[..cut].to_vec());
        }
    }

    #[test]
    fn headerless_frames_for_nethernet() {
        let mut e = BatchEncoder::new();
        e.set_header(false);
        let mut d = BatchDecoder::new();
        d.set_header(false);
        // Before NetworkSettings: the bare length-prefixed payload (as BDS sends over NetherNet).
        let frame = e.encode(&[vec![0x8f, 0x01, 1, 0]]).unwrap();
        assert_eq!(frame, vec![4, 0x8f, 0x01, 1, 0]);
        assert_eq!(
            d.decode(frame).unwrap().get(0).unwrap(),
            &[0x8f, 0x01, 1, 0]
        );
        // A first packet whose length byte happens to be 0xFE still decodes.
        let big = vec![vec![7u8; 0xfe]];
        let frame = e.encode(&big).unwrap();
        assert_eq!(frame[0], 0xfe);
        assert_eq!(d.decode(frame).unwrap().get(0).unwrap(), &big[0][..]);
        for c in [Compression::Flate, Compression::Snappy, Compression::None] {
            e.enable_compression(c, 0);
            d.enable_compression(0);
            let frame = e.encode(&sample()).unwrap();
            assert_eq!(frame[0], c.byte());
            assert_eq!(d.decode(frame).unwrap().len(), 3);
        }
        assert!(d.decode(vec![]).is_err());
    }

    #[test]
    fn split_and_join() {
        let mut buf = Vec::new();
        join_packets(&sample(), &mut buf);
        assert_eq!(split_packets(&buf).unwrap().len(), 3);
        assert!(split_packets(&buf[..buf.len() - 1]).is_err());
    }
}
