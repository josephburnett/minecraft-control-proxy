//! Bedrock game packets for protocol 2225 (1.26.60).
//!
//! Field order and wire types are ported from gophertunnel v1.63.0
//! (`minecraft/protocol/packet/*.go`, `minecraft/protocol/*.go`). Where Mojang's documentation at
//! <https://mojang.github.io/bedrock-protocol-docs/latest/> differs, gophertunnel wins and the
//! difference is noted next to the field.
//!
//! Every packet implements [`Packet`]: `decode` takes the packet *body* (after the varuint32
//! header, see [`split_header`]) and must consume it exactly; `encode` writes the body. Decoding
//! is total: malformed input yields an error, never a panic. Decoders never mutate or keep
//! references to the input, so the relay can forward the original bytes untouched.
//!
//! Lossless round trips: wherever a field's wire value is not fully determined by its decoded
//! meaning (for example the redundant "legacy" type bytes protocol 2225 added next to variant
//! indices, or raw item user data that can only be interpreted with the shield item id), the raw
//! value is kept so `encode(decode(x)) == x` byte for byte.

pub mod entity;
pub mod handshake;
pub mod ids;
pub mod inventory;
pub mod player;
pub mod start_game;
pub mod types;
pub mod world;

pub use entity::*;
pub use handshake::*;
pub use inventory::*;
pub use player::*;
pub use start_game::*;
pub use types::*;
pub use world::*;

use crate::codec::{Reader, Result, Writer, invalid};

/// A typed game packet.
pub trait Packet: Sized {
    /// Packet id (low 10 bits of the header).
    const ID: u32;

    /// Decode the body from a reader positioned at its start. Implementations read exactly the
    /// packet's fields; [`Packet::decode`] checks nothing is left over.
    fn read(r: &mut Reader<'_>) -> Result<Self>;

    /// Encode the body (no header).
    fn encode(&self, w: &mut Writer);

    /// Decode a packet body; trailing bytes are an error (as in gophertunnel).
    fn decode(body: &[u8]) -> Result<Self> {
        let mut r = Reader::new(body);
        let p = Self::read(&mut r)?;
        if !r.is_empty() {
            return invalid(format!(
                "packet {:#x}: {} unread bytes",
                Self::ID,
                r.remaining()
            ));
        }
        Ok(p)
    }

    /// Decode a packet body, ignoring trailing bytes. Useful for observation when a server sends
    /// a newer revision with fields appended.
    fn decode_prefix(body: &[u8]) -> Result<Self> {
        Self::read(&mut Reader::new(body))
    }

    /// Body bytes.
    fn to_body(&self) -> Vec<u8> {
        let mut w = Writer::new();
        self.encode(&mut w);
        w.into_inner()
    }
}

/// Packet header: id plus sender/target sub-client ids (split-screen; 0 for the main client).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Header {
    pub id: u32,
    pub sender_sub_client: u8,
    pub target_sub_client: u8,
}

impl Header {
    pub fn new(id: u32) -> Header {
        Header {
            id,
            ..Header::default()
        }
    }

    pub fn encode(&self, w: &mut Writer) {
        w.varu32(
            (self.id & 0x3ff)
                | ((self.sender_sub_client as u32 & 3) << 10)
                | ((self.target_sub_client as u32 & 3) << 12),
        );
    }

    pub fn read(r: &mut Reader<'_>) -> Result<Header> {
        let v = r.varu32()?;
        Ok(Header {
            id: v & 0x3ff,
            sender_sub_client: ((v >> 10) & 3) as u8,
            target_sub_client: ((v >> 12) & 3) as u8,
        })
    }
}

/// Split one packet (as found in a batch) into its header and body.
pub fn split_header(packet: &[u8]) -> Result<(Header, &[u8])> {
    let mut r = Reader::new(packet);
    let h = Header::read(&mut r)?;
    Ok((h, r.rest()))
}

/// Header (sub-clients 0) + body, ready to put in a batch.
pub fn encode_packet<P: Packet>(p: &P) -> Vec<u8> {
    let mut w = Writer::with_capacity(64);
    Header::new(P::ID).encode(&mut w);
    p.encode(&mut w);
    w.into_inner()
}

/// Decode a packet including its header; errors if the id does not match `P::ID`.
pub fn decode_packet<P: Packet>(packet: &[u8]) -> Result<P> {
    let (h, body) = split_header(packet)?;
    if h.id != P::ID {
        return invalid(format!("expected packet {:#x}, got {:#x}", P::ID, h.id));
    }
    P::decode(body)
}

// ---- shared helpers -------------------------------------------------------------------------

/// varuint32-length-prefixed list. `min_elem` is the minimum encoded size of one element, used to
/// reject absurd lengths before allocating.
pub(crate) fn read_vec<'a, T>(
    r: &mut Reader<'a>,
    min_elem: usize,
    mut f: impl FnMut(&mut Reader<'a>) -> Result<T>,
) -> Result<Vec<T>> {
    let n = r.len_prefix(min_elem)?;
    let mut v = Vec::with_capacity(n.min(1024));
    for _ in 0..n {
        v.push(f(r)?);
    }
    Ok(v)
}

pub(crate) fn write_vec<T>(w: &mut Writer, v: &[T], mut f: impl FnMut(&mut Writer, &T)) {
    w.varu32(v.len() as u32);
    for x in v {
        f(w, x);
    }
}

/// u32 LE length-prefixed list.
pub(crate) fn read_vec_u32<'a, T>(
    r: &mut Reader<'a>,
    min_elem: usize,
    mut f: impl FnMut(&mut Reader<'a>) -> Result<T>,
) -> Result<Vec<T>> {
    let n = r.u32()? as usize;
    let n = r.check_len(n, min_elem)?;
    let mut v = Vec::with_capacity(n.min(1024));
    for _ in 0..n {
        v.push(f(r)?);
    }
    Ok(v)
}

pub(crate) fn write_vec_u32<T>(w: &mut Writer, v: &[T], mut f: impl FnMut(&mut Writer, &T)) {
    w.u32(v.len() as u32);
    for x in v {
        f(w, x);
    }
}

/// gophertunnel `Optional[T]`: a bool followed by the value when set.
pub(crate) fn read_opt<'a, T>(
    r: &mut Reader<'a>,
    f: impl FnOnce(&mut Reader<'a>) -> Result<T>,
) -> Result<Option<T>> {
    if r.bool()? { Ok(Some(f(r)?)) } else { Ok(None) }
}

pub(crate) fn write_opt<T>(w: &mut Writer, v: &Option<T>, f: impl FnOnce(&mut Writer, &T)) {
    match v {
        Some(x) => {
            w.bool(true);
            f(w, x);
        }
        None => w.bool(false),
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;

    /// encode -> decode -> equal, encode(decode) bytes equal, and every strict prefix of the
    /// encoding decodes without panicking (and, for non-empty bodies, fails).
    pub fn round_trip<P: Packet + PartialEq + std::fmt::Debug>(p: &P) {
        let bytes = p.to_body();
        let back = P::decode(&bytes).unwrap_or_else(|e| panic!("decode {p:?}: {e}"));
        assert_eq!(&back, p);
        assert_eq!(back.to_body(), bytes);
        for cut in 0..bytes.len() {
            assert!(
                P::decode(&bytes[..cut]).is_err(),
                "prefix {cut}/{} of {:#x} decoded",
                bytes.len(),
                P::ID
            );
        }
        // With a header too.
        let full = encode_packet(p);
        assert_eq!(decode_packet::<P>(&full).unwrap(), back);
        // Trailing garbage is rejected by decode but accepted by decode_prefix.
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(P::decode(&longer).is_err());
        assert_eq!(P::decode_prefix(&longer).unwrap(), back);
    }

    /// Feed pseudo-random bytes; only checks for panics.
    pub fn fuzz<P: Packet>(seed: u64) {
        let mut x = seed | 1;
        for len in 0..200usize {
            let mut buf = Vec::with_capacity(len);
            for _ in 0..len {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                buf.push(x as u8);
            }
            let _ = P::decode(&buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_bits() {
        let h = Header {
            id: ids::PLAYER_AUTH_INPUT,
            sender_sub_client: 1,
            target_sub_client: 2,
        };
        let mut w = Writer::new();
        h.encode(&mut w);
        let mut r = Reader::new(w.as_slice());
        assert_eq!(Header::read(&mut r).unwrap(), h);
        assert_eq!(ids::name(ids::START_GAME), Some("StartGame"));
        assert_eq!(ids::CAMERA_INSTRUCTION, 300);
        assert_eq!(ids::REQUEST_NETWORK_SETTINGS, 193);
    }
}

#[cfg(test)]
mod packet_tests;
