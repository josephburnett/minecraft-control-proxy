//! Entity and player-list packets.

use super::types::{
    AbilityData, AttributeValue, EntityLink, EntityMetadata, EntityProperties, ItemInstance,
    PassengerOfBlockData, read_skin_raw,
};
use super::{Packet, ids, read_opt, read_vec, write_opt, write_vec};
use crate::codec::{Reader, Result, Vec3, Writer, invalid};

/// Data of a player-list "add" entry.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerListAdd {
    pub entity_unique_id: i64,
    pub username: String,
    pub xuid: String,
    pub playfab_id: String,
    pub platform_chat_id: String,
    /// Fixed-width int32.
    pub build_platform: i32,
    /// Serialized skin, carried opaquely (validated structurally while decoding).
    pub skin: Vec<u8>,
    pub teacher: bool,
    pub host: bool,
    pub sub_client: bool,
    /// Big-endian ARGB.
    pub player_colour: i32,
}

/// A player-list entry. Protocol 2225 sends the add/remove action per entry: a varuint32 variant
/// (1 = add, 0 = remove) followed by a redundant legacy action byte (0 = add, 1 = remove).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerListEntry {
    pub legacy_action: u8,
    pub uuid: uuid::Uuid,
    /// `Some` for add entries, `None` for remove entries.
    pub add: Option<PlayerListAdd>,
}

impl PlayerListEntry {
    pub fn add(uuid: uuid::Uuid, add: PlayerListAdd) -> PlayerListEntry {
        PlayerListEntry {
            legacy_action: 0,
            uuid,
            add: Some(add),
        }
    }

    pub fn remove(uuid: uuid::Uuid) -> PlayerListEntry {
        PlayerListEntry {
            legacy_action: 1,
            uuid,
            add: None,
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<PlayerListEntry> {
        let variant = r.varu32()?;
        let legacy_action = r.u8()?;
        if variant > 1 {
            return invalid(format!("player list entry variant {variant}"));
        }
        let uuid = r.uuid()?;
        let add = if variant == 1 {
            Some(PlayerListAdd {
                entity_unique_id: r.vari64()?,
                username: r.string()?,
                xuid: r.string()?,
                playfab_id: r.string()?,
                platform_chat_id: r.string()?,
                build_platform: r.i32()?,
                skin: read_skin_raw(r)?.to_vec(),
                teacher: r.bool()?,
                host: r.bool()?,
                sub_client: r.bool()?,
                player_colour: r.i32_be()?,
            })
        } else {
            None
        };
        Ok(PlayerListEntry {
            legacy_action,
            uuid,
            add,
        })
    }

    fn encode(&self, w: &mut Writer) {
        w.varu32(self.add.is_some() as u32);
        w.u8(self.legacy_action);
        w.uuid(&self.uuid);
        if let Some(a) = &self.add {
            w.vari64(a.entity_unique_id);
            w.string(&a.username);
            w.string(&a.xuid);
            w.string(&a.playfab_id);
            w.string(&a.platform_chat_id);
            w.i32(a.build_platform);
            w.raw(&a.skin);
            w.bool(a.teacher);
            w.bool(a.host);
            w.bool(a.sub_client);
            w.i32_be(a.player_colour);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerList {
    pub entries: Vec<PlayerListEntry>,
}

impl Packet for PlayerList {
    const ID: u32 = ids::PLAYER_LIST;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PlayerList {
            entries: read_vec(r, 18, PlayerListEntry::read)?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        write_vec(w, &self.entries, |w, e| e.encode(w));
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AddPlayer {
    pub uuid: uuid::Uuid,
    pub username: String,
    pub entity_runtime_id: u64,
    pub platform_chat_id: String,
    pub position: Vec3,
    pub velocity: Vec3,
    pub pitch: f32,
    pub yaw: f32,
    pub head_yaw: f32,
    pub held_item: ItemInstance,
    pub game_type: i32,
    pub metadata: EntityMetadata,
    pub properties: EntityProperties,
    /// Carries the entity unique id (`ability_data.entity_unique_id`).
    pub ability_data: AbilityData,
    pub links: Vec<EntityLink>,
    pub passenger_of_block: Option<PassengerOfBlockData>,
    pub device_id: String,
    /// Fixed-width int32.
    pub build_platform: i32,
}

impl Packet for AddPlayer {
    const ID: u32 = ids::ADD_PLAYER;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(AddPlayer {
            uuid: r.uuid()?,
            username: r.string()?,
            entity_runtime_id: r.varu64()?,
            platform_chat_id: r.string()?,
            position: r.vec3()?,
            velocity: r.vec3()?,
            pitch: r.f32()?,
            yaw: r.f32()?,
            head_yaw: r.f32()?,
            held_item: ItemInstance::read(r)?,
            game_type: r.vari32()?,
            metadata: EntityMetadata::read(r)?,
            properties: EntityProperties::read(r)?,
            ability_data: AbilityData::read(r)?,
            links: read_vec(r, 8, EntityLink::read)?,
            passenger_of_block: read_opt(r, PassengerOfBlockData::read)?,
            device_id: r.string()?,
            build_platform: r.i32()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.uuid(&self.uuid);
        w.string(&self.username);
        w.varu64(self.entity_runtime_id);
        w.string(&self.platform_chat_id);
        w.vec3(self.position);
        w.vec3(self.velocity);
        w.f32(self.pitch);
        w.f32(self.yaw);
        w.f32(self.head_yaw);
        self.held_item.encode(w);
        w.vari32(self.game_type);
        self.metadata.encode(w);
        self.properties.encode(w);
        self.ability_data.encode(w);
        write_vec(w, &self.links, |w, l| l.encode(w));
        write_opt(w, &self.passenger_of_block, |w, p| p.encode(w));
        w.string(&self.device_id);
        w.i32(self.build_platform);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AddActor {
    pub entity_unique_id: i64,
    pub entity_runtime_id: u64,
    /// Entity type identifier such as `minecraft:cow`.
    pub entity_type: String,
    pub position: Vec3,
    pub velocity: Vec3,
    pub pitch: f32,
    pub yaw: f32,
    pub head_yaw: f32,
    pub body_yaw: f32,
    pub attributes: Vec<AttributeValue>,
    pub metadata: EntityMetadata,
    pub properties: EntityProperties,
    pub links: Vec<EntityLink>,
    pub passenger_of_block: Option<PassengerOfBlockData>,
}

impl Packet for AddActor {
    const ID: u32 = ids::ADD_ACTOR;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(AddActor {
            entity_unique_id: r.vari64()?,
            entity_runtime_id: r.varu64()?,
            entity_type: r.string()?,
            position: r.vec3()?,
            velocity: r.vec3()?,
            pitch: r.f32()?,
            yaw: r.f32()?,
            head_yaw: r.f32()?,
            body_yaw: r.f32()?,
            attributes: read_vec(r, 13, AttributeValue::read)?,
            metadata: EntityMetadata::read(r)?,
            properties: EntityProperties::read(r)?,
            links: read_vec(r, 8, EntityLink::read)?,
            passenger_of_block: read_opt(r, PassengerOfBlockData::read)?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.vari64(self.entity_unique_id);
        w.varu64(self.entity_runtime_id);
        w.string(&self.entity_type);
        w.vec3(self.position);
        w.vec3(self.velocity);
        w.f32(self.pitch);
        w.f32(self.yaw);
        w.f32(self.head_yaw);
        w.f32(self.body_yaw);
        write_vec(w, &self.attributes, |w, a| a.encode(w));
        self.metadata.encode(w);
        self.properties.encode(w);
        write_vec(w, &self.links, |w, l| l.encode(w));
        write_opt(w, &self.passenger_of_block, |w, p| p.encode(w));
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RemoveActor {
    pub entity_unique_id: i64,
}

impl Packet for RemoveActor {
    const ID: u32 = ids::REMOVE_ACTOR;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(RemoveActor {
            entity_unique_id: r.vari64()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.vari64(self.entity_unique_id);
    }
}

/// MoveActorAbsolute flags.
pub mod move_actor_flags {
    pub const ON_GROUND: u8 = 1;
    pub const TELEPORT: u8 = 2;
    pub const FORCE_MOVE: u8 = 4;
    pub const FORCE_COMPLETION: u8 = 8;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoveActorAbsolute {
    pub entity_runtime_id: u64,
    pub flags: u8,
    pub position: Vec3,
    /// Pitch, yaw, head yaw as byte angles (see [`super::types::byte_angle_degrees`]).
    pub rotation: [u8; 3],
}

impl Packet for MoveActorAbsolute {
    const ID: u32 = ids::MOVE_ACTOR_ABSOLUTE;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MoveActorAbsolute {
            entity_runtime_id: r.varu64()?,
            flags: r.u8()?,
            position: r.vec3()?,
            rotation: [r.u8()?, r.u8()?, r.u8()?],
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.varu64(self.entity_runtime_id);
        w.u8(self.flags);
        w.vec3(self.position);
        self.rotation.iter().for_each(|b| w.u8(*b));
    }
}

/// MoveActorDelta. Protocol 2225 replaced the flags bitfield with optional fields and explicit
/// bools; positions are absolute floats when present.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoveActorDelta {
    pub entity_runtime_id: u64,
    pub position_x: Option<f32>,
    pub position_y: Option<f32>,
    pub position_z: Option<f32>,
    /// Byte angles.
    pub rotation_x: Option<u8>,
    pub rotation_y: Option<u8>,
    pub rotation_y_head: Option<u8>,
    pub on_ground: bool,
    pub force_move: bool,
    pub force_move_local_entity: bool,
    pub force_completion: bool,
    pub ticks: u64,
}

impl Packet for MoveActorDelta {
    const ID: u32 = ids::MOVE_ACTOR_DELTA;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MoveActorDelta {
            entity_runtime_id: r.varu64()?,
            position_x: read_opt(r, |r| r.f32())?,
            position_y: read_opt(r, |r| r.f32())?,
            position_z: read_opt(r, |r| r.f32())?,
            rotation_x: read_opt(r, |r| r.u8())?,
            rotation_y: read_opt(r, |r| r.u8())?,
            rotation_y_head: read_opt(r, |r| r.u8())?,
            on_ground: r.bool()?,
            force_move: r.bool()?,
            force_move_local_entity: r.bool()?,
            force_completion: r.bool()?,
            ticks: r.varu64()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.varu64(self.entity_runtime_id);
        write_opt(w, &self.position_x, |w, v| w.f32(*v));
        write_opt(w, &self.position_y, |w, v| w.f32(*v));
        write_opt(w, &self.position_z, |w, v| w.f32(*v));
        write_opt(w, &self.rotation_x, |w, v| w.u8(*v));
        write_opt(w, &self.rotation_y, |w, v| w.u8(*v));
        write_opt(w, &self.rotation_y_head, |w, v| w.u8(*v));
        w.bool(self.on_ground);
        w.bool(self.force_move);
        w.bool(self.force_move_local_entity);
        w.bool(self.force_completion);
        w.varu64(self.ticks);
    }
}
