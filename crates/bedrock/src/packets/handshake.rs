//! Login-phase packets and other small session-control packets.

use super::{Packet, ids};
use crate::codec::{Reader, Result, Writer};

/// Client -> server, first packet: the client's protocol version (big-endian int32).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RequestNetworkSettings {
    pub client_protocol: i32,
}

impl Packet for RequestNetworkSettings {
    const ID: u32 = ids::REQUEST_NETWORK_SETTINGS;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(RequestNetworkSettings {
            client_protocol: r.i32_be()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.i32_be(self.client_protocol);
    }
}

/// Compression algorithm ids in NetworkSettings (u16). Note the batch prefix byte uses a
/// different mapping (0 zlib, 1 snappy, 0xff none); see `batch`.
pub mod compression {
    pub const FLATE: u16 = 0;
    pub const SNAPPY: u16 = 1;
    pub const NONE: u16 = 0xffff;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NetworkSettings {
    /// Minimum batch size to compress (1 = everything, 0 = disabled per gophertunnel docs).
    pub compression_threshold: u16,
    pub compression_algorithm: u16,
    pub client_throttle: bool,
    pub client_throttle_threshold: u8,
    pub client_throttle_scalar: f32,
}

impl Packet for NetworkSettings {
    const ID: u32 = ids::NETWORK_SETTINGS;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(NetworkSettings {
            compression_threshold: r.u16()?,
            compression_algorithm: r.u16()?,
            client_throttle: r.bool()?,
            client_throttle_threshold: r.u8()?,
            client_throttle_scalar: r.f32()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.u16(self.compression_threshold);
        w.u16(self.compression_algorithm);
        w.bool(self.client_throttle);
        w.u8(self.client_throttle_threshold);
        w.f32(self.client_throttle_scalar);
    }
}

/// Login: protocol (big-endian int32) plus the connection request bytes, parsed by
/// [`crate::login`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Login {
    pub client_protocol: i32,
    pub connection_request: Vec<u8>,
}

impl Packet for Login {
    const ID: u32 = ids::LOGIN;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Login {
            client_protocol: r.i32_be()?,
            connection_request: r.bytes()?.to_vec(),
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.i32_be(self.client_protocol);
        w.bytes(&self.connection_request);
    }
}

/// PlayStatus values.
pub mod play_status {
    pub const LOGIN_SUCCESS: i32 = 0;
    pub const LOGIN_FAILED_CLIENT: i32 = 1;
    pub const LOGIN_FAILED_SERVER: i32 = 2;
    pub const PLAYER_SPAWN: i32 = 3;
    pub const LOGIN_FAILED_INVALID_TENANT: i32 = 4;
    pub const LOGIN_FAILED_VANILLA_EDU: i32 = 5;
    pub const LOGIN_FAILED_EDU_VANILLA: i32 = 6;
    pub const LOGIN_FAILED_SERVER_FULL: i32 = 7;
    pub const LOGIN_FAILED_EDITOR_VANILLA: i32 = 8;
    pub const LOGIN_FAILED_VANILLA_EDITOR: i32 = 9;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayStatus {
    /// Big-endian int32.
    pub status: i32,
}

impl Packet for PlayStatus {
    const ID: u32 = ids::PLAY_STATUS;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PlayStatus {
            status: r.i32_be()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.i32_be(self.status);
    }
}

/// Server -> client: the handshake JWT (see [`crate::crypto`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ServerToClientHandshake {
    pub jwt: Vec<u8>,
}

impl Packet for ServerToClientHandshake {
    const ID: u32 = ids::SERVER_TO_CLIENT_HANDSHAKE;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ServerToClientHandshake {
            jwt: r.bytes()?.to_vec(),
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.bytes(&self.jwt);
    }
}

/// Client -> server, empty: encryption is now enabled on both sides.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClientToServerHandshake;

impl Packet for ClientToServerHandshake {
    const ID: u32 = ids::CLIENT_TO_SERVER_HANDSHAKE;
    fn read(_: &mut Reader<'_>) -> Result<Self> {
        Ok(ClientToServerHandshake)
    }
    fn encode(&self, _: &mut Writer) {}
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Disconnect {
    /// Disconnect reason enum (varint32).
    pub reason: i32,
    pub hide_disconnection_screen: bool,
    /// Only on the wire when the screen is not hidden.
    pub message: String,
    pub filtered_message: String,
}

impl Packet for Disconnect {
    const ID: u32 = ids::DISCONNECT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let reason = r.vari32()?;
        let hide = r.bool()?;
        let (message, filtered_message) = if hide {
            (String::new(), String::new())
        } else {
            (r.string()?, r.string()?)
        };
        Ok(Disconnect {
            reason,
            hide_disconnection_screen: hide,
            message,
            filtered_message,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.vari32(self.reason);
        w.bool(self.hide_disconnection_screen);
        if !self.hide_disconnection_screen {
            w.string(&self.message);
            w.string(&self.filtered_message);
        }
    }
}

/// ResourcePacksInfo: only used as the lockstep marker (first packet after login that is relayed
/// raw), so the body is kept opaque.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResourcePacksInfo {
    pub raw: Vec<u8>,
}

impl Packet for ResourcePacksInfo {
    const ID: u32 = ids::RESOURCE_PACKS_INFO;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ResourcePacksInfo {
            raw: r.rest().to_vec(),
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.raw(&self.raw);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClientCacheStatus {
    pub enabled: bool,
}

impl Packet for ClientCacheStatus {
    const ID: u32 = ids::CLIENT_CACHE_STATUS;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ClientCacheStatus { enabled: r.bool()? })
    }
    fn encode(&self, w: &mut Writer) {
        w.bool(self.enabled);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SetLocalPlayerAsInitialised {
    pub entity_runtime_id: u64,
}

impl Packet for SetLocalPlayerAsInitialised {
    const ID: u32 = ids::SET_LOCAL_PLAYER_AS_INITIALISED;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SetLocalPlayerAsInitialised {
            entity_runtime_id: r.varu64()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.varu64(self.entity_runtime_id);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{fuzz, round_trip};
    use super::*;

    #[test]
    fn round_trips() {
        round_trip(&RequestNetworkSettings {
            client_protocol: 2225,
        });
        round_trip(&NetworkSettings {
            compression_threshold: 1,
            compression_algorithm: compression::SNAPPY,
            client_throttle: false,
            client_throttle_threshold: 0,
            client_throttle_scalar: 0.0,
        });
        round_trip(&Login {
            client_protocol: 2225,
            connection_request: b"{\"chain\":[]}".to_vec(),
        });
        round_trip(&PlayStatus {
            status: play_status::PLAYER_SPAWN,
        });
        round_trip(&ServerToClientHandshake {
            jwt: b"a.b.c".to_vec(),
        });
        round_trip(&ClientToServerHandshake);
        round_trip(&Disconnect {
            reason: 3,
            hide_disconnection_screen: false,
            message: "bye".into(),
            filtered_message: String::new(),
        });
        round_trip(&Disconnect {
            reason: 0,
            hide_disconnection_screen: true,
            ..Disconnect::default()
        });
        round_trip(&ClientCacheStatus { enabled: true });
        round_trip(&SetLocalPlayerAsInitialised {
            entity_runtime_id: 12345,
        });
        let info = ResourcePacksInfo { raw: vec![1, 2, 3] };
        assert_eq!(ResourcePacksInfo::decode(&info.to_body()).unwrap(), info);
    }

    #[test]
    fn known_bytes() {
        assert_eq!(
            RequestNetworkSettings {
                client_protocol: 2225
            }
            .to_body(),
            vec![0, 0, 0x08, 0xb1]
        );
        fuzz::<Disconnect>(1);
        fuzz::<NetworkSettings>(2);
        fuzz::<Login>(3);
    }
}
