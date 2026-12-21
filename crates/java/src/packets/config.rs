//! Configuration state.
//!
//! Everything in configuration is relayed raw. Decoded here: registry data (dimension heights
//! for chunk decoding, chat type and biome registries), known packs, client information, the
//! finish handshake, keep-alives and disconnects.

use super::{
    ClientInfo, CookieKey, CookiePayload, KeepAliveId, Packet, PluginMessage, Reason,
    ids::configuration::{clientbound as cb, serverbound as sb},
    marker_packet, wrapper_packet,
};
use crate::codec::{Reader, Result, Writer};
use crate::nbt;
use uuid::Uuid;

wrapper_packet!(
    /// S->C `cookie_request` (configuration).
    CookieRequest(CookieKey) = cb::COOKIE_REQUEST
);
wrapper_packet!(
    /// S->C `custom_payload` (configuration).
    CustomPayloadClientbound(PluginMessage) = cb::CUSTOM_PAYLOAD
);
wrapper_packet!(
    /// S->C `disconnect` (configuration).
    Disconnect(Reason) = cb::DISCONNECT
);
marker_packet!(
    /// S->C `finish_configuration`. The client answers with [`FinishConfigurationAck`].
    FinishConfiguration = cb::FINISH_CONFIGURATION
);
wrapper_packet!(
    /// S->C `keep_alive` (configuration).
    KeepAliveClientbound(KeepAliveId) = cb::KEEP_ALIVE
);
marker_packet!(
    /// S->C `reset_chat`.
    ResetChat = cb::RESET_CHAT
);

/// S->C `ping` (configuration).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ping {
    pub id: i32,
}

impl Packet for Ping {
    const ID: i32 = cb::PING;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Ping { id: r.i32()? })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.i32(self.id);
    }
}

/// One registry entry; `data` is `None` when it comes from a known pack.
#[derive(Debug, Clone, PartialEq)]
pub struct RegistryEntry {
    pub id: String,
    pub data: Option<nbt::Value>,
}

/// S->C `registry_data`: one synchronized registry. Entry order defines numeric ids.
#[derive(Debug, Clone, PartialEq)]
pub struct RegistryData {
    pub registry: String,
    pub entries: Vec<RegistryEntry>,
}

/// Height range of a dimension type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DimensionType {
    pub name: String,
    pub min_y: i32,
    pub height: i32,
}

impl DimensionType {
    /// Number of 16-block sections in a chunk column.
    pub fn section_count(&self) -> usize {
        (self.height.max(0) as usize).div_ceil(16)
    }

    /// Section y of the lowest section.
    pub fn min_section_y(&self) -> i32 {
        self.min_y.div_euclid(16)
    }

    /// Vanilla 26.3 dimension types (from the server jar's data pack), used when the registry
    /// entry carries no NBT because the client already has the `minecraft:core` pack.
    pub fn vanilla(name: &str) -> Option<DimensionType> {
        let (min_y, height) = match name {
            "minecraft:overworld" | "minecraft:overworld_caves" => (-64, 384),
            "minecraft:the_nether" | "minecraft:the_end" => (0, 256),
            _ => return None,
        };
        Some(DimensionType {
            name: name.to_owned(),
            min_y,
            height,
        })
    }
}

impl RegistryData {
    pub const DIMENSION_TYPE: &'static str = "minecraft:dimension_type";
    pub const CHAT_TYPE: &'static str = "minecraft:chat_type";
    pub const WORLD_CLOCK: &'static str = "minecraft:world_clock";
    pub const BIOME: &'static str = "minecraft:worldgen/biome";

    /// Entry names in id order.
    pub fn names(&self) -> Vec<&str> {
        self.entries.iter().map(|e| e.id.as_str()).collect()
    }

    /// For a `minecraft:dimension_type` registry: height ranges in id order. Entries without
    /// NBT use the vanilla values; entries that are neither fall back to the overworld's range
    /// and are reported in the second value.
    pub fn dimension_types(&self) -> (Vec<DimensionType>, Vec<String>) {
        let mut unknown = Vec::new();
        let types = self
            .entries
            .iter()
            .map(|e| {
                let from_nbt = e.data.as_ref().and_then(|d| {
                    Some(DimensionType {
                        name: e.id.clone(),
                        min_y: d.get("min_y")?.as_i64()? as i32,
                        height: d.get("height")?.as_i64()? as i32,
                    })
                });
                from_nbt
                    .or_else(|| DimensionType::vanilla(&e.id))
                    .unwrap_or_else(|| {
                        unknown.push(e.id.clone());
                        DimensionType {
                            name: e.id.clone(),
                            min_y: -64,
                            height: 384,
                        }
                    })
            })
            .collect();
        (types, unknown)
    }
}

impl Packet for RegistryData {
    const ID: i32 = cb::REGISTRY_DATA;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let registry = r.identifier()?;
        let entries = r.array_of(usize::MAX, |r| {
            Ok(RegistryEntry {
                id: r.identifier()?,
                data: r.option(nbt::read_network)?,
            })
        })?;
        Ok(RegistryData { registry, entries })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.identifier(&self.registry)
            .array_of(&self.entries, |w, e| {
                w.identifier(&e.id).option(&e.data, nbt::write_network);
            });
    }
}

/// A data pack known to both sides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownPack {
    pub namespace: String,
    pub id: String,
    pub version: String,
}

fn read_packs(r: &mut Reader<'_>, max: usize) -> Result<Vec<KnownPack>> {
    r.array_of(max, |r| {
        Ok(KnownPack {
            namespace: r.string(32767)?,
            id: r.string(32767)?,
            version: r.string(32767)?,
        })
    })
}

fn write_packs(w: &mut Writer, packs: &[KnownPack]) {
    w.array_of(packs, |w, p| {
        w.string(&p.namespace).string(&p.id).string(&p.version);
    });
}

/// S->C `select_known_packs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectKnownPacksClientbound {
    pub packs: Vec<KnownPack>,
}

impl Packet for SelectKnownPacksClientbound {
    const ID: i32 = cb::SELECT_KNOWN_PACKS;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SelectKnownPacksClientbound {
            packs: read_packs(r, usize::MAX)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        write_packs(w, &self.packs);
    }
}

/// S->C `code_of_conduct`. The server waits for [`AcceptCodeOfConduct`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeOfConduct {
    pub text: String,
}

impl Packet for CodeOfConduct {
    const ID: i32 = cb::CODE_OF_CONDUCT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(CodeOfConduct {
            text: r.string(32767)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.string(&self.text);
    }
}

wrapper_packet!(
    /// C->S `client_information` (configuration).
    ClientInformation(ClientInfo) = sb::CLIENT_INFORMATION
);
wrapper_packet!(
    /// C->S `cookie_response` (configuration).
    CookieResponse(CookiePayload) = sb::COOKIE_RESPONSE
);
wrapper_packet!(
    /// C->S `custom_payload` (configuration).
    CustomPayloadServerbound(PluginMessage) = sb::CUSTOM_PAYLOAD
);
marker_packet!(
    /// C->S `finish_configuration` (Acknowledge Finish Configuration): switches to play.
    FinishConfigurationAck = sb::FINISH_CONFIGURATION
);
wrapper_packet!(
    /// C->S `keep_alive` (configuration).
    KeepAliveServerbound(KeepAliveId) = sb::KEEP_ALIVE
);
marker_packet!(
    /// C->S `accept_code_of_conduct`.
    AcceptCodeOfConduct = sb::ACCEPT_CODE_OF_CONDUCT
);

/// C->S `pong` (configuration).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pong {
    pub id: i32,
}

impl Packet for Pong {
    const ID: i32 = sb::PONG;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Pong { id: r.i32()? })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.i32(self.id);
    }
}

/// C->S `resource_pack` (Resource Pack Response).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourcePackResponse {
    pub uuid: Uuid,
    /// 0 loaded, 1 declined, 2 failed, 3 accepted, 4 downloaded, 5 invalid URL, 6 reload failed,
    /// 7 discarded.
    pub result: i32,
}

impl Packet for ResourcePackResponse {
    const ID: i32 = sb::RESOURCE_PACK;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ResourcePackResponse {
            uuid: r.uuid()?,
            result: r.varint()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.uuid(&self.uuid).varint(self.result);
    }
}

/// C->S `select_known_packs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectKnownPacksServerbound {
    pub packs: Vec<KnownPack>,
}

impl Packet for SelectKnownPacksServerbound {
    const ID: i32 = sb::SELECT_KNOWN_PACKS;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SelectKnownPacksServerbound {
            packs: read_packs(r, 64)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        write_packs(w, &self.packs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::Text;
    use crate::packets::test_util::round_trip;
    use nbt::Value as N;

    fn client_info() -> ClientInfo {
        ClientInfo {
            locale: "en_us".into(),
            view_distance: 12,
            chat_mode: 0,
            chat_colors: true,
            skin_parts: 0x7f,
            main_hand: 1,
            text_filtering: false,
            allow_server_listings: true,
            particle_status: 0,
        }
    }

    #[test]
    fn round_trips() {
        round_trip(&CookieRequest(CookieKey("a:b".into())));
        round_trip(&CustomPayloadClientbound(PluginMessage {
            channel: "minecraft:brand".into(),
            data: vec![7, b'v', b'a', b'n', b'i', b'l', b'l', b'a'],
        }));
        round_trip(&Disconnect(Reason(Text::literal("bye"))));
        round_trip(&FinishConfiguration);
        round_trip(&KeepAliveClientbound(KeepAliveId(42)));
        round_trip(&ResetChat);
        round_trip(&Ping { id: -3 });
        round_trip(&SelectKnownPacksClientbound {
            packs: vec![KnownPack {
                namespace: "minecraft".into(),
                id: "core".into(),
                version: "26.3".into(),
            }],
        });
        round_trip(&CodeOfConduct {
            text: "be nice".into(),
        });
        round_trip(&ClientInformation(client_info()));
        round_trip(&CookieResponse(CookiePayload {
            key: "a:b".into(),
            payload: None,
        }));
        round_trip(&CustomPayloadServerbound(PluginMessage {
            channel: "minecraft:brand".into(),
            data: vec![],
        }));
        round_trip(&FinishConfigurationAck);
        round_trip(&KeepAliveServerbound(KeepAliveId(42)));
        round_trip(&AcceptCodeOfConduct);
        round_trip(&Pong { id: 1 });
        round_trip(&ResourcePackResponse {
            uuid: Uuid::from_u128(1),
            result: 3,
        });
        round_trip(&SelectKnownPacksServerbound { packs: vec![] });
    }

    #[test]
    fn dimension_types() {
        let p = RegistryData {
            registry: RegistryData::DIMENSION_TYPE.into(),
            entries: vec![
                RegistryEntry {
                    id: "minecraft:overworld".into(),
                    data: None,
                },
                RegistryEntry {
                    id: "custom:tall".into(),
                    data: Some(N::Compound(vec![
                        ("min_y".into(), N::Int(-128)),
                        ("height".into(), N::Int(512)),
                    ])),
                },
                RegistryEntry {
                    id: "minecraft:the_nether".into(),
                    data: None,
                },
                RegistryEntry {
                    id: "custom:mystery".into(),
                    data: None,
                },
            ],
        };
        round_trip(&p);
        let (types, unknown) = p.dimension_types();
        assert_eq!(types[0].section_count(), 24);
        assert_eq!(types[0].min_section_y(), -4);
        assert_eq!((types[1].min_y, types[1].height), (-128, 512));
        assert_eq!(types[2].section_count(), 16);
        assert_eq!(unknown, vec!["custom:mystery".to_string()]);
        assert_eq!(p.names()[1], "custom:tall");
    }
}
