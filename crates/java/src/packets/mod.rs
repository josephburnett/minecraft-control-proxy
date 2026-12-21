//! Typed packets.
//!
//! A packet buffer is `VarInt id | fields` (what [`crate::frame`] yields). Every struct here
//! implements [`Packet`]: `decode` is total (returns an error on malformed input, never
//! panics) and `encode` produces the exact wire form, so decoded packets round-trip.
//!
//! Packets are named by internal ids ([`ids`]); [`Packet::decode_for`] and
//! [`Packet::encode_for`] translate to and from a [`Version`]'s wire ids. The layouts are those
//! of every bundled version unless a type says otherwise.
//!
//! The relay never depends on these decoders: it forwards the original bytes and decodes a copy
//! of watched packets. Packets not listed here are relayed raw; [`ids`] names every id.
//!
//! Field layouts follow https://minecraft.wiki/w/Java_Edition_protocol/Packets (26.3) and were
//! spot-checked against the 26.3 server's (unobfuscated) codecs.

pub mod config;
pub mod handshake;
pub mod login;
pub mod play;
pub mod slot;
pub mod status;

pub use crate::packet_ids as ids;

use crate::codec::{Error, Reader, Result, Writer};
use crate::nbt;
use crate::version::Version;
use uuid::Uuid;

/// A packet with a fixed internal id in its connection state and direction.
pub trait Packet: Sized {
    /// Internal id ([`ids`]).
    const ID: i32;
    /// Connection state and direction.
    const SPACE: Space;

    /// Decode the fields (after the id).
    fn decode_body(r: &mut Reader<'_>) -> Result<Self>;

    /// Encode the fields (after the id).
    fn encode_body(&self, w: &mut Writer);

    /// Decode a whole packet buffer. Trailing bytes are tolerated (forward compatibility for
    /// observation); use [`Packet::decode_exact`] to reject them.
    fn decode(packet: &[u8]) -> Result<Self> {
        let mut r = Reader::new(packet);
        let id = r.varint()?;
        if id != Self::ID {
            return Err(Error::UnexpectedId {
                expected: Self::ID,
                got: id,
            });
        }
        Self::decode_body(&mut r)
    }

    /// Decode a whole packet buffer, requiring every byte to be consumed.
    fn decode_exact(packet: &[u8]) -> Result<Self> {
        let mut r = Reader::new(packet);
        let id = r.varint()?;
        if id != Self::ID {
            return Err(Error::UnexpectedId {
                expected: Self::ID,
                got: id,
            });
        }
        let p = Self::decode_body(&mut r)?;
        r.finish()?;
        Ok(p)
    }

    /// Encode as a whole packet buffer (`VarInt id | fields`) with the internal id, which is
    /// the wire id of [`crate::version::oldest`]. Sessions use [`Packet::encode_for`].
    fn encode(&self) -> Vec<u8> {
        let mut w = Writer::with_capacity(32);
        w.varint(Self::ID);
        self.encode_body(&mut w);
        w.into_inner()
    }

    /// Decode a packet buffer carrying `v`'s wire id (trailing bytes tolerated). Version-specific
    /// registries (data component types) come from `v`.
    fn decode_for(v: &'static Version, packet: &[u8]) -> Result<Self> {
        let mut r = Reader::with_version(packet, v);
        let wire = r.varint()?;
        if v.internal_id(Self::SPACE, wire) != Self::ID {
            return Err(Error::UnexpectedId {
                expected: v.wire_id(Self::SPACE, Self::ID).unwrap_or(-1),
                got: wire,
            });
        }
        Self::decode_body(&mut r)
    }

    /// Encode with `v`'s wire id and layouts. Fails when `v` has no such packet.
    fn encode_for(&self, v: &'static Version) -> Result<Vec<u8>> {
        let Some(wire) = v.wire_id(Self::SPACE, Self::ID) else {
            return Err(Error::NotInVersion {
                packet: internal_name(Self::SPACE, Self::ID).unwrap_or("?"),
                version: v.name(),
            });
        };
        let mut w = Writer::with_version(32, v);
        w.varint(wire);
        self.encode_body(&mut w);
        Ok(w.into_inner())
    }
}

/// The packet id at the front of a packet buffer.
pub fn packet_id(packet: &[u8]) -> Result<i32> {
    Reader::new(packet).varint()
}

/// Split a packet buffer into id and field bytes.
pub fn split_id(packet: &[u8]) -> Result<(i32, &[u8])> {
    let mut r = Reader::new(packet);
    let id = r.varint()?;
    Ok((id, r.rest()))
}

/// Connection state (of one direction of a connection).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Handshake,
    Status,
    Login,
    Configuration,
    Play,
}

/// Direction of travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Client to server.
    Serverbound = 0,
    /// Server to client.
    Clientbound = 1,
}

/// A connection state and direction: the scope of a packet id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Space {
    pub state: State,
    pub direction: Direction,
}

impl Space {
    /// Number of distinct spaces.
    pub const COUNT: usize = 10;

    pub const fn new(state: State, direction: Direction) -> Space {
        Space { state, direction }
    }

    /// Dense index (`0..COUNT`).
    #[inline]
    pub const fn index(self) -> usize {
        self.state as usize * 2 + self.direction as usize
    }
}

/// Internal names of a state and direction, by internal id.
pub fn internal_names(space: Space) -> &'static [&'static str] {
    use Direction::*;
    match (space.state, space.direction) {
        (State::Handshake, Serverbound) => ids::handshake::serverbound::NAMES,
        (State::Handshake, Clientbound) => &[],
        (State::Status, Serverbound) => ids::status::serverbound::NAMES,
        (State::Status, Clientbound) => ids::status::clientbound::NAMES,
        (State::Login, Serverbound) => ids::login::serverbound::NAMES,
        (State::Login, Clientbound) => ids::login::clientbound::NAMES,
        (State::Configuration, Serverbound) => ids::configuration::serverbound::NAMES,
        (State::Configuration, Clientbound) => ids::configuration::clientbound::NAMES,
        (State::Play, Serverbound) => ids::play::serverbound::NAMES,
        (State::Play, Clientbound) => ids::play::clientbound::NAMES,
    }
}

/// Resource name of an internal packet id (`minecraft:system_chat`), for logging.
pub fn internal_name(space: Space, id: i32) -> Option<&'static str> {
    usize::try_from(id)
        .ok()
        .and_then(|i| internal_names(space).get(i).copied())
}

/// Resource name of a packet id (`minecraft:system_chat`) in the internal numbering.
pub fn packet_name(state: State, dir: Direction, id: i32) -> Option<&'static str> {
    internal_name(Space::new(state, dir), id)
}

/// A text component as carried in configuration/play packets (network NBT).
#[derive(Debug, Clone, PartialEq)]
pub struct Text(pub nbt::Value);

impl Text {
    /// A plain literal (encoded as a String tag, as vanilla does for unstyled text).
    pub fn literal(s: impl Into<String>) -> Text {
        Text(nbt::Value::String(s.into()))
    }

    /// Flattened plain text ([`crate::version::latest`]'s translations).
    pub fn plain(&self) -> String {
        crate::text::plain_from_nbt(&self.0)
    }

    /// Flattened plain text with a version's translations.
    pub fn plain_in(&self, lang: &crate::text::Lang) -> String {
        lang.plain_from_nbt(&self.0)
    }

    pub fn read(r: &mut Reader<'_>) -> Result<Text> {
        nbt::read_network(r).map(Text)
    }

    pub fn write(&self, w: &mut Writer) {
        nbt::write_network(w, &self.0);
    }
}

/// Game profile property (`textures` and its signature, usually).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}

impl Property {
    pub fn read(r: &mut Reader<'_>) -> Result<Property> {
        Ok(Property {
            name: r.string(64)?,
            value: r.string(32767)?,
            signature: r.option(|r| r.string(1024))?,
        })
    }

    pub fn write(&self, w: &mut Writer) {
        w.string(&self.name)
            .string(&self.value)
            .option(&self.signature, |w, s| {
                w.string(s);
            });
    }

    pub fn read_list(r: &mut Reader<'_>) -> Result<Vec<Property>> {
        r.array_of(16, Property::read)
    }

    pub fn write_list(w: &mut Writer, props: &[Property]) {
        w.array_of(props, |w, p| p.write(w));
    }
}

/// Game Profile: UUID, name, properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameProfile {
    pub uuid: Uuid,
    pub name: String,
    pub properties: Vec<Property>,
}

impl GameProfile {
    pub fn read(r: &mut Reader<'_>) -> Result<GameProfile> {
        Ok(GameProfile {
            uuid: r.uuid()?,
            name: r.string(16)?,
            properties: Property::read_list(r)?,
        })
    }

    pub fn write(&self, w: &mut Writer) {
        w.uuid(&self.uuid).string(&self.name);
        Property::write_list(w, &self.properties);
    }
}

/// Define a packet with no fields.
macro_rules! marker_packet {
    ($(#[$m:meta])* $name:ident = $ids:ident :: $id:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct $name;

        impl $crate::packets::Packet for $name {
            const ID: i32 = $ids::$id;
            const SPACE: $crate::packets::Space = $ids::SPACE;
            fn decode_body(_r: &mut $crate::codec::Reader<'_>) -> $crate::codec::Result<Self> {
                Ok($name)
            }
            fn encode_body(&self, _w: &mut $crate::codec::Writer) {}
        }
    };
}

/// Define a packet whose fields are a shared type with `read`/`write` methods.
macro_rules! wrapper_packet {
    ($(#[$m:meta])* $name:ident($inner:ty) = $ids:ident :: $id:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name(pub $inner);

        impl $crate::packets::Packet for $name {
            const ID: i32 = $ids::$id;
            const SPACE: $crate::packets::Space = $ids::SPACE;
            fn decode_body(r: &mut $crate::codec::Reader<'_>) -> $crate::codec::Result<Self> {
                <$inner>::read(r).map($name)
            }
            fn encode_body(&self, w: &mut $crate::codec::Writer) {
                self.0.write(w)
            }
        }
    };
}

pub(crate) use marker_packet;
pub(crate) use wrapper_packet;

/// Keep-alive id (configuration and play, both directions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepAliveId(pub i64);

impl KeepAliveId {
    pub fn read(r: &mut Reader<'_>) -> Result<KeepAliveId> {
        r.i64().map(KeepAliveId)
    }
    pub fn write(&self, w: &mut Writer) {
        w.i64(self.0);
    }
}

/// Cookie request key (login, configuration, play).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieKey(pub String);

impl CookieKey {
    pub fn read(r: &mut Reader<'_>) -> Result<CookieKey> {
        r.identifier().map(CookieKey)
    }
    pub fn write(&self, w: &mut Writer) {
        w.identifier(&self.0);
    }
}

/// Cookie response (login, configuration, play).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookiePayload {
    pub key: String,
    pub payload: Option<Vec<u8>>,
}

impl CookiePayload {
    pub fn read(r: &mut Reader<'_>) -> Result<CookiePayload> {
        Ok(CookiePayload {
            key: r.identifier()?,
            payload: r.option(|r| r.byte_array(5120).map(<[u8]>::to_vec))?,
        })
    }
    pub fn write(&self, w: &mut Writer) {
        w.identifier(&self.key).option(&self.payload, |w, p| {
            w.byte_array(p);
        });
    }
}

/// Plugin message: channel and the rest of the packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginMessage {
    pub channel: String,
    pub data: Vec<u8>,
}

impl PluginMessage {
    pub fn read(r: &mut Reader<'_>) -> Result<PluginMessage> {
        Ok(PluginMessage {
            channel: r.identifier()?,
            data: r.take_rest().to_vec(),
        })
    }
    pub fn write(&self, w: &mut Writer) {
        w.identifier(&self.channel).bytes(&self.data);
    }
}

/// Client settings (configuration and play `client_information`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInfo {
    pub locale: String,
    pub view_distance: i8,
    /// 0 enabled, 1 commands only, 2 hidden.
    pub chat_mode: i32,
    pub chat_colors: bool,
    pub skin_parts: u8,
    /// 0 left, 1 right.
    pub main_hand: i32,
    pub text_filtering: bool,
    pub allow_server_listings: bool,
    /// 0 all, 1 decreased, 2 minimal.
    pub particle_status: i32,
}

impl ClientInfo {
    pub fn read(r: &mut Reader<'_>) -> Result<ClientInfo> {
        Ok(ClientInfo {
            locale: r.string(16)?,
            view_distance: r.i8()?,
            chat_mode: r.varint()?,
            chat_colors: r.bool()?,
            skin_parts: r.u8()?,
            main_hand: r.varint()?,
            text_filtering: r.bool()?,
            allow_server_listings: r.bool()?,
            particle_status: r.varint()?,
        })
    }
    pub fn write(&self, w: &mut Writer) {
        w.string(&self.locale)
            .i8(self.view_distance)
            .varint(self.chat_mode)
            .bool(self.chat_colors)
            .u8(self.skin_parts)
            .varint(self.main_hand)
            .bool(self.text_filtering)
            .bool(self.allow_server_listings)
            .varint(self.particle_status);
    }
}

/// Disconnect reason as an NBT text component (configuration and play).
#[derive(Debug, Clone, PartialEq)]
pub struct Reason(pub Text);

impl Reason {
    pub fn read(r: &mut Reader<'_>) -> Result<Reason> {
        Text::read(r).map(Reason)
    }
    pub fn write(&self, w: &mut Writer) {
        self.0.write(w)
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::Packet;
    use std::fmt::Debug;

    /// Encode, decode exactly, compare, and check that every truncation fails cleanly.
    pub fn round_trip<P: Packet + PartialEq + Debug>(p: &P) -> Vec<u8> {
        let bytes = p.encode();
        let back = P::decode_exact(&bytes).unwrap_or_else(|e| panic!("{p:?}: {e}"));
        assert_eq!(&back, p);
        assert_eq!(back.encode(), bytes);
        for cut in 1..bytes.len() {
            // Truncated input must never panic; it may decode if the tail is optional data.
            let _ = P::decode_exact(&bytes[..cut]);
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(
            packet_name(
                State::Play,
                Direction::Clientbound,
                ids::play::clientbound::SYSTEM_CHAT
            ),
            Some("minecraft:system_chat")
        );
        assert_eq!(ids::play::clientbound::SYSTEM_CHAT, 0x7c);
        assert_eq!(ids::play::serverbound::CHAT_COMMAND, 0x07);
        assert_eq!(packet_name(State::Login, Direction::Serverbound, 99), None);
        assert_eq!(split_id(&[0x7c, 1, 2]).unwrap(), (0x7c, &[1u8, 2][..]));
    }
}
