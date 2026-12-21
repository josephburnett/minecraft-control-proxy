//! Play state: the watched set (decode) and the packets the proxy injects (encode).

use super::{
    ClientInfo, KeepAliveId, Packet, Property, Reason, Text,
    ids::play::{clientbound as cb, serverbound as sb},
    marker_packet,
    slot::{ItemStack, SlotsPrefix, read_slots_prefix},
    wrapper_packet,
};
use crate::codec::{Error, Reader, Result, Writer};
use crate::nbt;
use mccore::{BlockPos, GameMode, Vec3};
use uuid::Uuid;

// --- shared field types -------------------------------------------------------------------

/// Game mode from its protocol id.
pub fn game_mode(id: i32) -> Option<GameMode> {
    match id {
        0 => Some(GameMode::Survival),
        1 => Some(GameMode::Creative),
        2 => Some(GameMode::Adventure),
        3 => Some(GameMode::Spectator),
        _ => None,
    }
}

fn read_vec3(r: &mut Reader<'_>) -> Result<Vec3> {
    Ok(Vec3::new(r.f64()?, r.f64()?, r.f64()?))
}

fn write_vec3(w: &mut Writer, v: &Vec3) {
    w.f64(v.x).f64(v.y).f64(v.z);
}

/// Low-precision vector (`LpVec3`, used for entity velocity). Kept as its wire bytes so
/// re-encoding is exact; [`LpVec3::vec3`] decodes the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LpVec3 {
    raw: Vec<u8>,
}

const LP_MAX: f64 = 32766.0;

fn lp_unpack(v: u64) -> f64 {
    ((v & 32767) as f64).min(LP_MAX) * 2.0 / LP_MAX - 1.0
}

fn lp_pack(v: f64) -> u64 {
    ((v * 0.5 + 0.5) * LP_MAX).round() as u64
}

impl LpVec3 {
    pub fn zero() -> LpVec3 {
        LpVec3 { raw: vec![0] }
    }

    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    /// Encode a vector as vanilla does.
    pub fn from_vec3(v: Vec3) -> LpVec3 {
        let max = v.x.abs().max(v.y.abs()).max(v.z.abs());
        if max.is_nan() || max < 1.0 / LP_MAX {
            return LpVec3::zero();
        }
        let scale = max.ceil() as u64;
        let continuation = scale & 3 != scale;
        let packed_scale = if continuation { (scale & 3) | 4 } else { scale };
        let s = scale as f64;
        let packed = (lp_pack(v.z / s) << 33)
            | (lp_pack(v.y / s) << 18)
            | (lp_pack(v.x / s) << 3)
            | packed_scale;
        let mut w = Writer::new();
        w.u8(packed as u8)
            .u8((packed >> 8) as u8)
            .u32((packed >> 16) as u32);
        if continuation {
            w.varint((scale >> 2) as i32);
        }
        LpVec3 {
            raw: w.into_inner(),
        }
    }

    /// The decoded vector.
    pub fn vec3(&self) -> Vec3 {
        let mut r = Reader::new(&self.raw);
        LpVec3::decode_value(&mut r).unwrap_or_default()
    }

    fn decode_value(r: &mut Reader<'_>) -> Result<Vec3> {
        let b1 = r.u8()? as u64;
        if b1 == 0 {
            return Ok(Vec3::default());
        }
        let b2 = r.u8()? as u64;
        let rest = r.u32()? as u64;
        let packed = (rest << 16) | (b2 << 8) | b1;
        let mut scale = b1 & 3;
        if b1 & 4 != 0 {
            scale |= (r.varint()? as u32 as u64) << 2;
        }
        let s = scale as f64;
        Ok(Vec3::new(
            lp_unpack(packed >> 3) * s,
            lp_unpack(packed >> 18) * s,
            lp_unpack(packed >> 33) * s,
        ))
    }

    pub fn read(r: &mut Reader<'_>) -> Result<LpVec3> {
        let start = r.position();
        LpVec3::decode_value(r)?;
        Ok(LpVec3 {
            raw: r.since(start).to_vec(),
        })
    }

    pub fn write(&self, w: &mut Writer) {
        w.bytes(&self.raw);
    }
}

/// Chat decoration of an inline chat type.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatDecoration {
    pub translation_key: String,
    /// 0 sender, 1 target, 2 content (see [`crate::text::ChatParam`]).
    pub parameters: Vec<i32>,
    pub style: nbt::Value,
}

impl ChatDecoration {
    fn read(r: &mut Reader<'_>) -> Result<ChatDecoration> {
        Ok(ChatDecoration {
            translation_key: r.string(32767)?,
            parameters: r.array_of(16, |r| r.varint())?,
            style: nbt::read_network(r)?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.string(&self.translation_key)
            .array_of(&self.parameters, |w, p| {
                w.varint(*p);
            });
        nbt::write_network(w, &self.style);
    }
}

/// `ID or Chat Type`.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatTypeRef {
    /// Index into the `minecraft:chat_type` registry from configuration.
    Registry(i32),
    Inline {
        chat: ChatDecoration,
        narration: ChatDecoration,
    },
}

impl ChatTypeRef {
    fn read(r: &mut Reader<'_>) -> Result<ChatTypeRef> {
        match r.varint()? {
            0 => Ok(ChatTypeRef::Inline {
                chat: ChatDecoration::read(r)?,
                narration: ChatDecoration::read(r)?,
            }),
            n => Ok(ChatTypeRef::Registry(n - 1)),
        }
    }

    fn write(&self, w: &mut Writer) {
        match self {
            ChatTypeRef::Registry(id) => {
                w.varint(id + 1);
            }
            ChatTypeRef::Inline { chat, narration } => {
                w.varint(0);
                chat.write(w);
                narration.write(w);
            }
        }
    }
}

/// Fields shared by `login` and `respawn` (`CommonPlayerSpawnInfo`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnInfo {
    /// Index into the `minecraft:dimension_type` registry.
    pub dimension_type: i32,
    /// Dimension (level) identifier, e.g. `minecraft:overworld`.
    pub dimension_name: String,
    /// Not sent since 779 (decodes as 0).
    pub hashed_seed: i64,
    pub game_mode: i32,
    /// `None` when undefined.
    pub previous_game_mode: Option<i32>,
    /// Not sent since 779 (decodes as false).
    pub is_debug: bool,
    pub is_flat: bool,
    pub death_location: Option<(String, BlockPos)>,
    pub portal_cooldown: i32,
    pub sea_level: i32,
}

/// 26.4 (protocol 779) dropped the hashed seed and the debug flag from the spawn info.
const SPAWN_INFO_WITHOUT_SEED: i32 = 779;

impl SpawnInfo {
    fn read(r: &mut Reader<'_>) -> Result<SpawnInfo> {
        let old = !r.version().since(SPAWN_INFO_WITHOUT_SEED);
        Ok(SpawnInfo {
            dimension_type: r.varint()?,
            dimension_name: r.identifier()?,
            hashed_seed: if old { r.i64()? } else { 0 },
            game_mode: r.varint()?,
            previous_game_mode: match r.varint()? {
                0 => None,
                n => Some(n - 1),
            },
            is_debug: old && r.bool()?,
            is_flat: r.bool()?,
            death_location: r.option(|r| Ok((r.identifier()?, r.block_pos()?)))?,
            portal_cooldown: r.varint()?,
            sea_level: r.varint()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        let old = !w.version().since(SPAWN_INFO_WITHOUT_SEED);
        w.varint(self.dimension_type)
            .identifier(&self.dimension_name);
        if old {
            w.i64(self.hashed_seed);
        }
        w.varint(self.game_mode)
            .varint(self.previous_game_mode.map_or(0, |m| m + 1));
        if old {
            w.bool(self.is_debug);
        }
        w.bool(self.is_flat)
            .option(&self.death_location, |w, (d, p)| {
                w.identifier(d).block_pos(*p);
            })
            .varint(self.portal_cooldown)
            .varint(self.sea_level);
    }
}

// --- clientbound --------------------------------------------------------------------------

marker_packet!(
    /// S->C `bundle_delimiter`: packets between two delimiters are applied in one tick.
    BundleDelimiter = cb::BUNDLE_DELIMITER
);

/// S->C `add_entity`.
#[derive(Debug, Clone, PartialEq)]
pub struct AddEntity {
    pub entity_id: i32,
    pub uuid: Uuid,
    /// `minecraft:entity_type` id (see [`crate::registry::entity_types`]).
    pub entity_type: i32,
    pub position: Vec3,
    pub velocity: LpVec3,
    pub pitch: u8,
    pub yaw: u8,
    pub head_yaw: u8,
    pub data: i32,
}

impl Packet for AddEntity {
    const ID: i32 = cb::ADD_ENTITY;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(AddEntity {
            entity_id: r.varint()?,
            uuid: r.uuid()?,
            entity_type: r.varint()?,
            position: read_vec3(r)?,
            velocity: LpVec3::read(r)?,
            pitch: r.angle()?,
            yaw: r.angle()?,
            head_yaw: r.angle()?,
            data: r.varint()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.entity_id)
            .uuid(&self.uuid)
            .varint(self.entity_type);
        write_vec3(w, &self.position);
        self.velocity.write(w);
        w.angle(self.pitch)
            .angle(self.yaw)
            .angle(self.head_yaw)
            .varint(self.data);
    }
}

/// S->C `block_update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockUpdate {
    pub pos: BlockPos,
    pub state_id: i32,
}

impl Packet for BlockUpdate {
    const ID: i32 = cb::BLOCK_UPDATE;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(BlockUpdate {
            pos: r.block_pos()?,
            state_id: r.varint()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.block_pos(self.pos).varint(self.state_id);
    }
}

/// S->C `container_set_content`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerSetContent {
    pub window_id: i32,
    pub state_id: i32,
    pub slots: Vec<Option<ItemStack>>,
    pub carried: Option<ItemStack>,
}

impl ContainerSetContent {
    /// Decode as far as the item components allow. Use when [`Packet::decode`] fails with
    /// [`Error::UnsupportedComponent`]: returns window id, state id and the slots before the
    /// first undecodable one.
    pub fn decode_prefix(packet: &[u8]) -> Result<(i32, i32, SlotsPrefix)> {
        Self::decode_prefix_for(crate::version::oldest(), packet)
    }

    /// [`ContainerSetContent::decode_prefix`] for a packet with `v`'s wire id.
    pub fn decode_prefix_for(
        v: &'static crate::version::Version,
        packet: &[u8],
    ) -> Result<(i32, i32, SlotsPrefix)> {
        let mut r = Reader::with_version(packet, v);
        let id = r.varint()?;
        if v.internal_id(Self::SPACE, id) != Self::ID {
            return Err(Error::UnexpectedId {
                expected: v.wire_id(Self::SPACE, Self::ID).unwrap_or(-1),
                got: id,
            });
        }
        let window_id = r.varint()?;
        let state_id = r.varint()?;
        Ok((window_id, state_id, read_slots_prefix(&mut r)))
    }
}

impl Packet for ContainerSetContent {
    const ID: i32 = cb::CONTAINER_SET_CONTENT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ContainerSetContent {
            window_id: r.varint()?,
            state_id: r.varint()?,
            slots: r.array_of(4096, ItemStack::read_slot)?,
            carried: ItemStack::read_slot(r)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.window_id)
            .varint(self.state_id)
            .array_of(&self.slots, ItemStack::write_slot);
        ItemStack::write_slot(w, &self.carried);
    }
}

/// S->C `container_set_slot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerSetSlot {
    pub window_id: i32,
    pub state_id: i32,
    pub slot: i16,
    pub item: Option<ItemStack>,
}

impl Packet for ContainerSetSlot {
    const ID: i32 = cb::CONTAINER_SET_SLOT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ContainerSetSlot {
            window_id: r.varint()?,
            state_id: r.varint()?,
            slot: r.i16()?,
            item: ItemStack::read_slot(r)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.window_id)
            .varint(self.state_id)
            .i16(self.slot);
        ItemStack::write_slot(w, &self.item);
    }
}

wrapper_packet!(
    /// S->C `disconnect` (play).
    Disconnect(Reason) = cb::DISCONNECT
);

/// S->C `disguised_chat` (unsigned chat, e.g. `/say` from the console).
#[derive(Debug, Clone, PartialEq)]
pub struct DisguisedChat {
    pub message: Text,
    pub chat_type: ChatTypeRef,
    pub sender_name: Text,
    pub target_name: Option<Text>,
}

impl Packet for DisguisedChat {
    const ID: i32 = cb::DISGUISED_CHAT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(DisguisedChat {
            message: Text::read(r)?,
            chat_type: ChatTypeRef::read(r)?,
            sender_name: Text::read(r)?,
            target_name: r.option(Text::read)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        self.message.write(w);
        self.chat_type.write(w);
        self.sender_name.write(w);
        w.option(&self.target_name, |w, t| t.write(w));
    }
}

/// One step of a stepped position path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionStep {
    pub position: Vec3,
    pub tick_offset: i32,
}

/// 26.4 (protocol 779) added `start_immediately` to stepped paths (`entity_position_sync` and
/// the move-entity deltas) and the head yaw to `entity_position_sync`.
const STEPPED_PATH_FLAG: i32 = 779;

/// Position path of `entity_position_sync`.
#[derive(Debug, Clone, PartialEq)]
pub enum PositionPath {
    Linear(Vec3),
    Stepped {
        steps: Vec<PositionStep>,
        /// Sent since 779, after the steps (false before).
        start_immediately: bool,
    },
}

impl PositionPath {
    /// Final position.
    pub fn end(&self) -> Option<Vec3> {
        match self {
            PositionPath::Linear(v) => Some(*v),
            PositionPath::Stepped { steps, .. } => steps.last().map(|s| s.position),
        }
    }
}

/// S->C `entity_position_sync` (the wiki's "Teleport Entity").
#[derive(Debug, Clone, PartialEq)]
pub struct EntityPositionSync {
    pub entity_id: i32,
    pub path: PositionPath,
    pub yaw: f32,
    pub pitch: f32,
    /// Sent since 779 (0 before).
    pub head_yaw: f32,
    pub on_ground: bool,
}

impl Packet for EntityPositionSync {
    const ID: i32 = cb::ENTITY_POSITION_SYNC;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let new = r.version().since(STEPPED_PATH_FLAG);
        let entity_id = r.varint()?;
        let path = match r.varint()? {
            0 => PositionPath::Linear(read_vec3(r)?),
            1 => PositionPath::Stepped {
                steps: r.array_of(usize::MAX, |r| {
                    Ok(PositionStep {
                        position: read_vec3(r)?,
                        tick_offset: r.varint()?,
                    })
                })?,
                start_immediately: new && r.bool()?,
            },
            t => return Err(Error::Invalid(format!("position path type {t}"))),
        };
        Ok(EntityPositionSync {
            entity_id,
            path,
            yaw: r.f32()?,
            pitch: r.f32()?,
            head_yaw: if new { r.f32()? } else { 0.0 },
            on_ground: r.bool()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        let new = w.version().since(STEPPED_PATH_FLAG);
        w.varint(self.entity_id);
        match &self.path {
            PositionPath::Linear(v) => {
                w.varint(0);
                write_vec3(w, v);
            }
            PositionPath::Stepped {
                steps,
                start_immediately,
            } => {
                w.varint(1).array_of(steps, |w, s| {
                    write_vec3(w, &s.position);
                    w.varint(s.tick_offset);
                });
                if new {
                    w.bool(*start_immediately);
                }
            }
        }
        w.f32(self.yaw).f32(self.pitch);
        if new {
            w.f32(self.head_yaw);
        }
        w.bool(self.on_ground);
    }
}

/// S->C `forget_level_chunk` (Unload Chunk).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForgetLevelChunk {
    pub chunk_x: i32,
    pub chunk_z: i32,
}

impl Packet for ForgetLevelChunk {
    const ID: i32 = cb::FORGET_LEVEL_CHUNK;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        // Z first: the client reads one long with Z in the upper half.
        let chunk_z = r.i32()?;
        let chunk_x = r.i32()?;
        Ok(ForgetLevelChunk { chunk_x, chunk_z })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.i32(self.chunk_z).i32(self.chunk_x);
    }
}

/// S->C `game_event`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GameEvent {
    /// 3 = change game mode (value is the mode), 13 = start waiting for chunks, ...
    pub event: u8,
    pub value: f32,
}

impl GameEvent {
    pub const CHANGE_GAME_MODE: u8 = 3;
    pub const WIN_GAME: u8 = 4;
    pub const START_WAITING_FOR_CHUNKS: u8 = 13;
}

impl Packet for GameEvent {
    const ID: i32 = cb::GAME_EVENT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(GameEvent {
            event: r.u8()?,
            value: r.f32()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.u8(self.event).f32(self.value);
    }
}

wrapper_packet!(
    /// S->C `keep_alive` (play). The real client answers; the proxy never does.
    KeepAliveClientbound(KeepAliveId) = cb::KEEP_ALIVE
);

/// Heightmap of a chunk packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heightmap {
    /// 1 WORLD_SURFACE, 4 MOTION_BLOCKING, 5 MOTION_BLOCKING_NO_LEAVES.
    pub kind: i32,
    pub data: Vec<i64>,
}

/// Block entity entry of a chunk packet.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkBlockEntity {
    /// `(x & 15) << 4 | (z & 15)`.
    pub packed_xz: u8,
    pub y: i16,
    pub kind: i32,
    pub data: nbt::Value,
}

/// Light data (chunk packets and `light_update`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LightData {
    pub sky_mask: Vec<u64>,
    pub block_mask: Vec<u64>,
    pub empty_sky_mask: Vec<u64>,
    pub empty_block_mask: Vec<u64>,
    pub sky_arrays: Vec<Vec<u8>>,
    pub block_arrays: Vec<Vec<u8>>,
}

impl LightData {
    pub fn read(r: &mut Reader<'_>) -> Result<LightData> {
        Ok(LightData {
            sky_mask: r.bitset_bytes()?,
            block_mask: r.bitset_bytes()?,
            empty_sky_mask: r.bitset_bytes()?,
            empty_block_mask: r.bitset_bytes()?,
            sky_arrays: r.array_of(4096, |r| r.byte_array(2048).map(<[u8]>::to_vec))?,
            block_arrays: r.array_of(4096, |r| r.byte_array(2048).map(<[u8]>::to_vec))?,
        })
    }

    pub fn write(&self, w: &mut Writer) {
        w.bitset_bytes(&self.sky_mask)
            .bitset_bytes(&self.block_mask)
            .bitset_bytes(&self.empty_sky_mask)
            .bitset_bytes(&self.empty_block_mask)
            .array_of(&self.sky_arrays, |w, a| {
                w.byte_array(a);
            })
            .array_of(&self.block_arrays, |w, a| {
                w.byte_array(a);
            });
    }
}

/// S->C `level_chunk_with_light`. `data` holds the sections; decode it with
/// [`crate::chunk::decode_sections`].
#[derive(Debug, Clone, PartialEq)]
pub struct LevelChunkWithLight {
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub heightmaps: Vec<Heightmap>,
    pub data: Vec<u8>,
    pub block_entities: Vec<ChunkBlockEntity>,
    pub light: LightData,
}

impl Packet for LevelChunkWithLight {
    const ID: i32 = cb::LEVEL_CHUNK_WITH_LIGHT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(LevelChunkWithLight {
            chunk_x: r.i32()?,
            chunk_z: r.i32()?,
            heightmaps: r.array_of(16, |r| {
                Ok(Heightmap {
                    kind: r.varint()?,
                    data: {
                        let n = r.count("heightmap", 4096, 8)?;
                        (0..n).map(|_| r.i64()).collect::<Result<_>>()?
                    },
                })
            })?,
            data: r.byte_array(2 * 1024 * 1024)?.to_vec(),
            block_entities: r.array_of(usize::MAX, |r| {
                Ok(ChunkBlockEntity {
                    packed_xz: r.u8()?,
                    y: r.i16()?,
                    kind: r.varint()?,
                    data: nbt::read_network(r)?,
                })
            })?,
            light: LightData::read(r)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.i32(self.chunk_x)
            .i32(self.chunk_z)
            .array_of(&self.heightmaps, |w, h| {
                w.varint(h.kind).array_of(&h.data, |w, v| {
                    w.i64(*v);
                });
            })
            .byte_array(&self.data)
            .array_of(&self.block_entities, |w, b| {
                w.u8(b.packed_xz).i16(b.y).varint(b.kind);
                nbt::write_network(w, &b.data);
            });
        self.light.write(w);
    }
}

/// S->C `login` (Login (play)).
#[derive(Debug, Clone, PartialEq)]
pub struct Login {
    pub entity_id: i32,
    pub hardcore: bool,
    pub dimension_names: Vec<String>,
    pub max_players: i32,
    pub view_distance: i32,
    pub simulation_distance: i32,
    pub reduced_debug_info: bool,
    pub enable_respawn_screen: bool,
    pub limited_crafting: bool,
    pub spawn: SpawnInfo,
    pub online_mode: bool,
    pub enforces_secure_chat: bool,
}

impl Packet for Login {
    const ID: i32 = cb::LOGIN;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Login {
            entity_id: r.i32()?,
            hardcore: r.bool()?,
            dimension_names: r.array_of(usize::MAX, |r| r.identifier())?,
            max_players: r.varint()?,
            view_distance: r.varint()?,
            simulation_distance: r.varint()?,
            reduced_debug_info: r.bool()?,
            enable_respawn_screen: r.bool()?,
            limited_crafting: r.bool()?,
            spawn: SpawnInfo::read(r)?,
            online_mode: r.bool()?,
            enforces_secure_chat: r.bool()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.i32(self.entity_id)
            .bool(self.hardcore)
            .array_of(&self.dimension_names, |w, d| {
                w.identifier(d);
            })
            .varint(self.max_players)
            .varint(self.view_distance)
            .varint(self.simulation_distance)
            .bool(self.reduced_debug_info)
            .bool(self.enable_respawn_screen)
            .bool(self.limited_crafting);
        self.spawn.write(w);
        w.bool(self.online_mode).bool(self.enforces_secure_chat);
    }
}

/// Position delta of `move_entity_*`: fixed point with 12 fractional bits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VecDelta {
    Linear {
        dx: i16,
        dy: i16,
        dz: i16,
    },
    /// At least one step.
    Stepped {
        steps: Vec<DeltaStep>,
        /// Sent since 779, before the steps (false before).
        start_immediately: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaStep {
    pub tick_offset: i32,
    pub dx: i16,
    pub dy: i16,
    pub dz: i16,
}

impl VecDelta {
    /// Total delta in blocks.
    pub fn total(&self) -> Vec3 {
        let (x, y, z) = match self {
            VecDelta::Linear { dx, dy, dz } => (*dx as f64, *dy as f64, *dz as f64),
            VecDelta::Stepped { steps, .. } => {
                steps.iter().fold((0.0, 0.0, 0.0), |(x, y, z), s| {
                    (x + s.dx as f64, y + s.dy as f64, z + s.dz as f64)
                })
            }
        };
        Vec3::new(x / 4096.0, y / 4096.0, z / 4096.0)
    }

    fn step_count(&self) -> usize {
        match self {
            VecDelta::Linear { .. } => 0,
            VecDelta::Stepped { steps, .. } => steps.len(),
        }
    }

    /// Properties VarInt (`on_ground | steps << 1`) then the delta.
    fn read_with_flags(r: &mut Reader<'_>) -> Result<(VecDelta, bool)> {
        let props = r.varint()? as u32;
        let on_ground = props & 1 != 0;
        let steps = (props >> 1) as usize;
        let delta = if steps == 0 {
            VecDelta::Linear {
                dx: r.i16()?,
                dy: r.i16()?,
                dz: r.i16()?,
            }
        } else {
            if steps.saturating_mul(7) > r.remaining() {
                return Err(Error::Eof {
                    needed: steps.saturating_mul(7),
                    remaining: r.remaining(),
                });
            }
            let start_immediately = r.version().since(STEPPED_PATH_FLAG) && r.bool()?;
            let mut v = Vec::with_capacity(steps);
            for _ in 0..steps {
                v.push(DeltaStep {
                    tick_offset: r.varint()?,
                    dx: r.i16()?,
                    dy: r.i16()?,
                    dz: r.i16()?,
                });
            }
            VecDelta::Stepped {
                steps: v,
                start_immediately,
            }
        };
        Ok((delta, on_ground))
    }

    fn write_with_flags(&self, w: &mut Writer, on_ground: bool) {
        w.varint(((self.step_count() as u32) << 1 | on_ground as u32) as i32);
        match self {
            VecDelta::Linear { dx, dy, dz } => {
                w.i16(*dx).i16(*dy).i16(*dz);
            }
            VecDelta::Stepped {
                steps,
                start_immediately,
            } => {
                if w.version().since(STEPPED_PATH_FLAG) {
                    w.bool(*start_immediately);
                }
                for s in steps {
                    w.varint(s.tick_offset).i16(s.dx).i16(s.dy).i16(s.dz);
                }
            }
        }
    }
}

/// S->C `move_entity_pos`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveEntityPos {
    pub entity_id: i32,
    pub delta: VecDelta,
    pub on_ground: bool,
}

impl Packet for MoveEntityPos {
    const ID: i32 = cb::MOVE_ENTITY_POS;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let entity_id = r.varint()?;
        let (delta, on_ground) = VecDelta::read_with_flags(r)?;
        Ok(MoveEntityPos {
            entity_id,
            delta,
            on_ground,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.entity_id);
        self.delta.write_with_flags(w, self.on_ground);
    }
}

/// S->C `move_entity_pos_rot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveEntityPosRot {
    pub entity_id: i32,
    pub delta: VecDelta,
    pub on_ground: bool,
    pub yaw: u8,
    pub pitch: u8,
}

impl Packet for MoveEntityPosRot {
    const ID: i32 = cb::MOVE_ENTITY_POS_ROT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let entity_id = r.varint()?;
        let (delta, on_ground) = VecDelta::read_with_flags(r)?;
        Ok(MoveEntityPosRot {
            entity_id,
            delta,
            on_ground,
            yaw: r.angle()?,
            pitch: r.angle()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.entity_id);
        self.delta.write_with_flags(w, self.on_ground);
        w.angle(self.yaw).angle(self.pitch);
    }
}

/// S->C `move_entity_rot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveEntityRot {
    pub entity_id: i32,
    pub on_ground: bool,
    pub yaw: u8,
    pub pitch: u8,
}

impl Packet for MoveEntityRot {
    const ID: i32 = cb::MOVE_ENTITY_ROT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MoveEntityRot {
            entity_id: r.varint()?,
            on_ground: r.bool()?,
            yaw: r.angle()?,
            pitch: r.angle()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.entity_id)
            .bool(self.on_ground)
            .angle(self.yaw)
            .angle(self.pitch);
    }
}

/// A previous message reference in `player_chat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviousMessage {
    /// Index into the client's message signature cache.
    Id(i32),
    /// Full 256-byte signature.
    Signature(Vec<u8>),
}

/// S->C `player_chat`. Signatures are carried, never verified.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerChat {
    pub global_index: i32,
    pub sender: Uuid,
    pub index: i32,
    pub signature: Option<Vec<u8>>,
    pub message: String,
    pub timestamp: i64,
    pub salt: i64,
    pub previous: Vec<PreviousMessage>,
    pub unsigned_content: Option<Text>,
    /// 0 pass through, 1 fully filtered, 2 partially filtered.
    pub filter_type: i32,
    pub filter_bits: Option<Vec<u64>>,
    pub chat_type: ChatTypeRef,
    pub sender_name: Text,
    pub target_name: Option<Text>,
}

impl Packet for PlayerChat {
    const ID: i32 = cb::PLAYER_CHAT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let global_index = r.varint()?;
        let sender = r.uuid()?;
        let index = r.varint()?;
        let signature = r.option(|r| r.bytes(256).map(<[u8]>::to_vec))?;
        let message = r.string(256)?;
        let timestamp = r.i64()?;
        let salt = r.i64()?;
        let previous = r.array_of(20, |r| match r.varint()? {
            0 => Ok(PreviousMessage::Signature(r.bytes(256)?.to_vec())),
            n => Ok(PreviousMessage::Id(n - 1)),
        })?;
        let unsigned_content = r.option(Text::read)?;
        let filter_type = r.varint()?;
        let filter_bits = if filter_type == 2 {
            Some(r.bitset()?)
        } else {
            None
        };
        Ok(PlayerChat {
            global_index,
            sender,
            index,
            signature,
            message,
            timestamp,
            salt,
            previous,
            unsigned_content,
            filter_type,
            filter_bits,
            chat_type: ChatTypeRef::read(r)?,
            sender_name: Text::read(r)?,
            target_name: r.option(Text::read)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.global_index)
            .uuid(&self.sender)
            .varint(self.index)
            .option(&self.signature, |w, s| {
                w.bytes(s);
            })
            .string(&self.message)
            .i64(self.timestamp)
            .i64(self.salt)
            .array_of(&self.previous, |w, p| match p {
                PreviousMessage::Id(id) => {
                    w.varint(id + 1);
                }
                PreviousMessage::Signature(s) => {
                    w.varint(0).bytes(s);
                }
            })
            .option(&self.unsigned_content, |w, t| t.write(w))
            .varint(self.filter_type);
        if self.filter_type == 2 {
            w.bitset(self.filter_bits.as_deref().unwrap_or_default());
        }
        self.chat_type.write(w);
        self.sender_name.write(w);
        w.option(&self.target_name, |w, t| t.write(w));
    }
}

/// S->C `player_info_remove`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInfoRemove {
    pub uuids: Vec<Uuid>,
}

impl Packet for PlayerInfoRemove {
    const ID: i32 = cb::PLAYER_INFO_REMOVE;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let n = r.count("uuids", usize::MAX, 16)?;
        Ok(PlayerInfoRemove {
            uuids: (0..n).map(|_| r.uuid()).collect::<Result<_>>()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.array_of(&self.uuids, |w, u| {
            w.uuid(u);
        });
    }
}

/// Chat session advertised in `player_info_update` (`initialize_chat`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSession {
    pub session_id: Uuid,
    pub expires_at: i64,
    pub public_key: Vec<u8>,
    pub key_signature: Vec<u8>,
}

impl ChatSession {
    fn read(r: &mut Reader<'_>) -> Result<ChatSession> {
        Ok(ChatSession {
            session_id: r.uuid()?,
            expires_at: r.i64()?,
            public_key: r.byte_array(512)?.to_vec(),
            key_signature: r.byte_array(4096)?.to_vec(),
        })
    }

    fn write(&self, w: &mut Writer) {
        w.uuid(&self.session_id)
            .i64(self.expires_at)
            .byte_array(&self.public_key)
            .byte_array(&self.key_signature);
    }
}

/// One player's entry in `player_info_update`; fields are `Some` when their action is set.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerInfoEntry {
    pub uuid: Uuid,
    /// `add_player`: name and profile properties.
    pub add: Option<(String, Vec<Property>)>,
    /// `initialize_chat`: the session, or `None` to clear it.
    pub chat_session: Option<Option<ChatSession>>,
    pub game_mode: Option<i32>,
    pub listed: Option<bool>,
    pub latency: Option<i32>,
    pub display_name: Option<Option<Text>>,
    pub list_order: Option<i32>,
    pub show_hat: Option<bool>,
}

/// S->C `player_info_update`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerInfoUpdate {
    /// Bit set of [`PlayerInfoUpdate::ADD_PLAYER`] etc.
    pub actions: u8,
    pub entries: Vec<PlayerInfoEntry>,
}

impl PlayerInfoUpdate {
    pub const ADD_PLAYER: u8 = 0x01;
    pub const INITIALIZE_CHAT: u8 = 0x02;
    pub const UPDATE_GAME_MODE: u8 = 0x04;
    pub const UPDATE_LISTED: u8 = 0x08;
    pub const UPDATE_LATENCY: u8 = 0x10;
    pub const UPDATE_DISPLAY_NAME: u8 = 0x20;
    pub const UPDATE_LIST_ORDER: u8 = 0x40;
    pub const UPDATE_HAT: u8 = 0x80;
}

impl Packet for PlayerInfoUpdate {
    const ID: i32 = cb::PLAYER_INFO_UPDATE;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let a = r.u8()?;
        let has = |bit: u8| a & bit != 0;
        let entries = r.array_of(usize::MAX, |r| {
            let mut e = PlayerInfoEntry {
                uuid: r.uuid()?,
                ..Default::default()
            };
            if has(Self::ADD_PLAYER) {
                e.add = Some((r.string(16)?, Property::read_list(r)?));
            }
            if has(Self::INITIALIZE_CHAT) {
                e.chat_session = Some(r.option(ChatSession::read)?);
            }
            if has(Self::UPDATE_GAME_MODE) {
                e.game_mode = Some(r.varint()?);
            }
            if has(Self::UPDATE_LISTED) {
                e.listed = Some(r.bool()?);
            }
            if has(Self::UPDATE_LATENCY) {
                e.latency = Some(r.varint()?);
            }
            if has(Self::UPDATE_DISPLAY_NAME) {
                e.display_name = Some(r.option(Text::read)?);
            }
            if has(Self::UPDATE_LIST_ORDER) {
                e.list_order = Some(r.varint()?);
            }
            if has(Self::UPDATE_HAT) {
                e.show_hat = Some(r.bool()?);
            }
            Ok(e)
        })?;
        Ok(PlayerInfoUpdate {
            actions: a,
            entries,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        let a = self.actions;
        let has = |bit: u8| a & bit != 0;
        w.u8(a).length(self.entries.len());
        for e in &self.entries {
            w.uuid(&e.uuid);
            if has(Self::ADD_PLAYER) {
                let (name, props) = e.add.as_ref().map_or(("", &[][..]), |(n, p)| (n, p));
                w.string(name);
                Property::write_list(w, props);
            }
            if has(Self::INITIALIZE_CHAT) {
                w.option(e.chat_session.as_ref().unwrap_or(&None), |w, s| s.write(w));
            }
            if has(Self::UPDATE_GAME_MODE) {
                w.varint(e.game_mode.unwrap_or_default());
            }
            if has(Self::UPDATE_LISTED) {
                w.bool(e.listed.unwrap_or_default());
            }
            if has(Self::UPDATE_LATENCY) {
                w.varint(e.latency.unwrap_or_default());
            }
            if has(Self::UPDATE_DISPLAY_NAME) {
                w.option(e.display_name.as_ref().unwrap_or(&None), |w, t| t.write(w));
            }
            if has(Self::UPDATE_LIST_ORDER) {
                w.varint(e.list_order.unwrap_or_default());
            }
            if has(Self::UPDATE_HAT) {
                w.bool(e.show_hat.unwrap_or_default());
            }
        }
    }
}

/// Teleport flags (`Relative` set): bits set mean the component is relative.
pub mod relative {
    pub const X: i32 = 0x0001;
    pub const Y: i32 = 0x0002;
    pub const Z: i32 = 0x0004;
    pub const YAW: i32 = 0x0008;
    pub const PITCH: i32 = 0x0010;
    pub const DELTA_X: i32 = 0x0020;
    pub const DELTA_Y: i32 = 0x0040;
    pub const DELTA_Z: i32 = 0x0080;
    pub const ROTATE_DELTA: i32 = 0x0100;
}

/// S->C `player_position` (Synchronize Player Position).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerPosition {
    pub teleport_id: i32,
    pub position: Vec3,
    pub velocity: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// See [`relative`].
    pub flags: i32,
}

impl PlayerPosition {
    /// Resolve against the previous position and rotation.
    pub fn apply(&self, pos: Vec3, yaw: f32, pitch: f32) -> (Vec3, f32, f32) {
        let rel = |bit: i32| self.flags & bit != 0;
        let p = Vec3::new(
            if rel(relative::X) {
                pos.x + self.position.x
            } else {
                self.position.x
            },
            if rel(relative::Y) {
                pos.y + self.position.y
            } else {
                self.position.y
            },
            if rel(relative::Z) {
                pos.z + self.position.z
            } else {
                self.position.z
            },
        );
        let y = if rel(relative::YAW) {
            yaw + self.yaw
        } else {
            self.yaw
        };
        let pi = if rel(relative::PITCH) {
            pitch + self.pitch
        } else {
            self.pitch
        };
        (p, y, pi)
    }
}

impl Packet for PlayerPosition {
    const ID: i32 = cb::PLAYER_POSITION;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PlayerPosition {
            teleport_id: r.varint()?,
            position: read_vec3(r)?,
            velocity: read_vec3(r)?,
            yaw: r.f32()?,
            pitch: r.f32()?,
            flags: r.i32()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.teleport_id);
        write_vec3(w, &self.position);
        write_vec3(w, &self.velocity);
        w.f32(self.yaw).f32(self.pitch).i32(self.flags);
    }
}

/// S->C `remove_entities`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveEntities {
    pub entity_ids: Vec<i32>,
}

impl Packet for RemoveEntities {
    const ID: i32 = cb::REMOVE_ENTITIES;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(RemoveEntities {
            entity_ids: r.array_of(usize::MAX, |r| r.varint())?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.array_of(&self.entity_ids, |w, id| {
            w.varint(*id);
        });
    }
}

/// S->C `respawn`.
#[derive(Debug, Clone, PartialEq)]
pub struct Respawn {
    pub spawn: SpawnInfo,
    /// 0x01 keep attributes, 0x02 keep metadata.
    pub data_kept: u8,
}

impl Packet for Respawn {
    const ID: i32 = cb::RESPAWN;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Respawn {
            spawn: SpawnInfo::read(r)?,
            data_kept: r.u8()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        self.spawn.write(w);
        w.u8(self.data_kept);
    }
}

/// One change in `section_blocks_update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionBlockChange {
    pub local_x: u8,
    pub local_y: u8,
    pub local_z: u8,
    pub state_id: i32,
}

/// S->C `section_blocks_update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionBlocksUpdate {
    pub section_x: i32,
    pub section_y: i32,
    pub section_z: i32,
    pub changes: Vec<SectionBlockChange>,
}

impl SectionBlocksUpdate {
    /// Absolute positions and state ids.
    pub fn blocks(&self) -> impl Iterator<Item = (BlockPos, i32)> + '_ {
        self.changes.iter().map(|c| {
            (
                BlockPos::new(
                    self.section_x * 16 + c.local_x as i32,
                    self.section_y * 16 + c.local_y as i32,
                    self.section_z * 16 + c.local_z as i32,
                ),
                c.state_id,
            )
        })
    }
}

impl Packet for SectionBlocksUpdate {
    const ID: i32 = cb::SECTION_BLOCKS_UPDATE;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let pos = r.i64()?;
        let changes = r.array_of(4096, |r| {
            let v = r.varlong()?;
            let state = v >> 12;
            if state < 0 || state > i32::MAX as i64 {
                return Err(Error::Invalid(format!("block state {state}")));
            }
            Ok(SectionBlockChange {
                local_x: ((v >> 8) & 15) as u8,
                local_z: ((v >> 4) & 15) as u8,
                local_y: (v & 15) as u8,
                state_id: state as i32,
            })
        })?;
        Ok(SectionBlocksUpdate {
            section_x: (pos >> 42) as i32,
            section_y: ((pos << 44) >> 44) as i32,
            section_z: ((pos << 22) >> 42) as i32,
            changes,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        let pos = ((self.section_x as i64 & 0x3f_ffff) << 42)
            | (self.section_y as i64 & 0xf_ffff)
            | ((self.section_z as i64 & 0x3f_ffff) << 20);
        w.i64(pos).array_of(&self.changes, |w, c| {
            w.varlong(
                (c.state_id as i64) << 12
                    | (c.local_x as i64 & 15) << 8
                    | (c.local_z as i64 & 15) << 4
                    | (c.local_y as i64 & 15),
            );
        });
    }
}

wrapper_packet!(
    /// S->C `set_action_bar_text`.
    SetActionBarText(Text) = cb::SET_ACTION_BAR_TEXT
);

/// S->C `set_health`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SetHealth {
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
}

impl Packet for SetHealth {
    const ID: i32 = cb::SET_HEALTH;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SetHealth {
            health: r.f32()?,
            food: r.varint()?,
            saturation: r.f32()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.f32(self.health).varint(self.food).f32(self.saturation);
    }
}

/// S->C `set_held_slot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetHeldSlot {
    /// Hotbar slot 0-8.
    pub slot: i32,
}

impl Packet for SetHeldSlot {
    const ID: i32 = cb::SET_HELD_SLOT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SetHeldSlot { slot: r.varint()? })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.slot);
    }
}

/// A world clock's state in `set_time`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockState {
    /// `minecraft:world_clock` registry id.
    pub clock_id: i32,
    pub time: i64,
    pub fraction: f32,
    pub rate: f32,
}

/// S->C `set_time` (Update Time). Since 26.x the time of day is carried per world clock.
#[derive(Debug, Clone, PartialEq)]
pub struct SetTime {
    pub world_age: i64,
    pub clocks: Vec<ClockState>,
}

impl Packet for SetTime {
    const ID: i32 = cb::SET_TIME;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SetTime {
            world_age: r.i64()?,
            clocks: r.array_of(usize::MAX, |r| {
                Ok(ClockState {
                    clock_id: r.varint()?,
                    time: r.varlong()?,
                    fraction: r.f32()?,
                    rate: r.f32()?,
                })
            })?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.i64(self.world_age).array_of(&self.clocks, |w, c| {
            w.varint(c.clock_id)
                .varlong(c.time)
                .f32(c.fraction)
                .f32(c.rate);
        });
    }
}

wrapper_packet!(
    /// S->C `set_title_text`.
    SetTitleText(Text) = cb::SET_TITLE_TEXT
);

marker_packet!(
    /// S->C `start_configuration`: the client acknowledges with
    /// [`ConfigurationAcknowledged`] and both return to the configuration state.
    StartConfiguration = cb::START_CONFIGURATION
);

/// S->C `system_chat`.
#[derive(Debug, Clone, PartialEq)]
pub struct SystemChat {
    pub content: Text,
    /// Shown above the hotbar instead of in chat.
    pub overlay: bool,
}

impl Packet for SystemChat {
    const ID: i32 = cb::SYSTEM_CHAT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SystemChat {
            content: Text::read(r)?,
            overlay: r.bool()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        self.content.write(w);
        w.bool(self.overlay);
    }
}

/// S->C `teleport_entity` (the wiki's "Synchronize Vehicle Position").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TeleportEntity {
    pub entity_id: i32,
    pub position: Vec3,
    pub velocity: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub flags: i32,
    pub on_ground: bool,
}

impl Packet for TeleportEntity {
    const ID: i32 = cb::TELEPORT_ENTITY;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(TeleportEntity {
            entity_id: r.varint()?,
            position: read_vec3(r)?,
            velocity: read_vec3(r)?,
            yaw: r.f32()?,
            pitch: r.f32()?,
            flags: r.i32()?,
            on_ground: r.bool()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.entity_id);
        write_vec3(w, &self.position);
        write_vec3(w, &self.velocity);
        w.f32(self.yaw)
            .f32(self.pitch)
            .i32(self.flags)
            .bool(self.on_ground);
    }
}

// --- serverbound --------------------------------------------------------------------------

/// C->S `accept_teleportation`. In 26.3 it echoes the resulting position and rotation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AcceptTeleportation {
    pub teleport_id: i32,
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
}

impl Packet for AcceptTeleportation {
    const ID: i32 = sb::ACCEPT_TELEPORTATION;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(AcceptTeleportation {
            teleport_id: r.varint()?,
            position: read_vec3(r)?,
            yaw: r.f32()?,
            pitch: r.f32()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.teleport_id);
        write_vec3(w, &self.position);
        w.f32(self.yaw).f32(self.pitch);
    }
}

/// C->S `chat_command`: a command without signed arguments (no leading `/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatCommand {
    pub command: String,
}

impl Packet for ChatCommand {
    const ID: i32 = sb::CHAT_COMMAND;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ChatCommand {
            command: r.string(32767)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.string(&self.command);
    }
}

/// A signed command argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgumentSignature {
    pub name: String,
    /// 256 bytes.
    pub signature: Vec<u8>,
}

/// Last-seen acknowledgement carried by chat and signed commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastSeenUpdate {
    pub message_count: i32,
    /// Fixed BitSet of 20 bits (3 bytes).
    pub acknowledged: [u8; 3],
    pub checksum: i8,
}

impl LastSeenUpdate {
    fn read(r: &mut Reader<'_>) -> Result<LastSeenUpdate> {
        let message_count = r.varint()?;
        let mut acknowledged = [0u8; 3];
        acknowledged.copy_from_slice(r.bytes(3)?);
        Ok(LastSeenUpdate {
            message_count,
            acknowledged,
            checksum: r.i8()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.varint(self.message_count)
            .bytes(&self.acknowledged)
            .i8(self.checksum);
    }
}

/// C->S `chat_command_signed`. The proxy can encode the structure but cannot produce valid
/// signatures; it only observes these from the real client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatCommandSigned {
    pub command: String,
    pub timestamp: i64,
    pub salt: i64,
    pub argument_signatures: Vec<ArgumentSignature>,
    pub last_seen: LastSeenUpdate,
}

impl Packet for ChatCommandSigned {
    const ID: i32 = sb::CHAT_COMMAND_SIGNED;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ChatCommandSigned {
            command: r.string(32767)?,
            timestamp: r.i64()?,
            salt: r.i64()?,
            argument_signatures: r.array_of(8, |r| {
                Ok(ArgumentSignature {
                    name: r.string(16)?,
                    signature: r.bytes(256)?.to_vec(),
                })
            })?,
            last_seen: LastSeenUpdate::read(r)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.string(&self.command)
            .i64(self.timestamp)
            .i64(self.salt)
            .array_of(&self.argument_signatures, |w, a| {
                w.string(&a.name).bytes(&a.signature);
            });
        self.last_seen.write(w);
    }
}

/// C->S `chat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat {
    pub message: String,
    pub timestamp: i64,
    pub salt: i64,
    /// 256 bytes when present.
    pub signature: Option<Vec<u8>>,
    pub last_seen: LastSeenUpdate,
}

impl Packet for Chat {
    const ID: i32 = sb::CHAT;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Chat {
            message: r.string(256)?,
            timestamp: r.i64()?,
            salt: r.i64()?,
            signature: r.option(|r| r.bytes(256).map(<[u8]>::to_vec))?,
            last_seen: LastSeenUpdate::read(r)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.string(&self.message)
            .i64(self.timestamp)
            .i64(self.salt)
            .option(&self.signature, |w, s| {
                w.bytes(s);
            });
        self.last_seen.write(w);
    }
}

/// C->S `chat_session_update` (Player Session).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSessionUpdate(pub ChatSession);

impl Packet for ChatSessionUpdate {
    const ID: i32 = sb::CHAT_SESSION_UPDATE;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        ChatSession::read(r).map(ChatSessionUpdate)
    }
    fn encode_body(&self, w: &mut Writer) {
        self.0.write(w);
    }
}

/// C->S `client_command` (Client Status).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientCommand {
    /// 0 perform respawn, 1 request stats, 2 request game rule values.
    pub action: i32,
}

impl Packet for ClientCommand {
    const ID: i32 = sb::CLIENT_COMMAND;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ClientCommand {
            action: r.varint()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.action);
    }
}

wrapper_packet!(
    /// C->S `client_information` (play).
    ClientInformation(ClientInfo) = sb::CLIENT_INFORMATION
);
marker_packet!(
    /// C->S `configuration_acknowledged`: answers [`StartConfiguration`].
    ConfigurationAcknowledged = sb::CONFIGURATION_ACKNOWLEDGED
);
wrapper_packet!(
    /// C->S `keep_alive` (play).
    KeepAliveServerbound(KeepAliveId) = sb::KEEP_ALIVE
);

/// Movement flags: 0x01 on ground, 0x02 pushing against a wall.
pub const MOVE_ON_GROUND: u8 = 0x01;
pub const MOVE_HORIZONTAL_COLLISION: u8 = 0x02;

/// C->S `move_player_pos`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovePlayerPos {
    pub position: Vec3,
    pub flags: u8,
}

impl Packet for MovePlayerPos {
    const ID: i32 = sb::MOVE_PLAYER_POS;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MovePlayerPos {
            position: read_vec3(r)?,
            flags: r.u8()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        write_vec3(w, &self.position);
        w.u8(self.flags);
    }
}

/// C->S `move_player_pos_rot`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovePlayerPosRot {
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub flags: u8,
}

impl Packet for MovePlayerPosRot {
    const ID: i32 = sb::MOVE_PLAYER_POS_ROT;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MovePlayerPosRot {
            position: read_vec3(r)?,
            yaw: r.f32()?,
            pitch: r.f32()?,
            flags: r.u8()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        write_vec3(w, &self.position);
        w.f32(self.yaw).f32(self.pitch).u8(self.flags);
    }
}

/// C->S `move_player_rot`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovePlayerRot {
    pub yaw: f32,
    pub pitch: f32,
    pub flags: u8,
}

impl Packet for MovePlayerRot {
    const ID: i32 = sb::MOVE_PLAYER_ROT;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MovePlayerRot {
            yaw: r.f32()?,
            pitch: r.f32()?,
            flags: r.u8()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.f32(self.yaw).f32(self.pitch).u8(self.flags);
    }
}

/// C->S `move_player_status_only`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovePlayerStatusOnly {
    pub flags: u8,
}

impl Packet for MovePlayerStatusOnly {
    const ID: i32 = sb::MOVE_PLAYER_STATUS_ONLY;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MovePlayerStatusOnly { flags: r.u8()? })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.u8(self.flags);
    }
}

/// C->S `set_carried_item` (Set Held Item).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetCarriedItem {
    pub slot: i16,
}

impl Packet for SetCarriedItem {
    const ID: i32 = sb::SET_CARRIED_ITEM;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SetCarriedItem { slot: r.i16()? })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.i16(self.slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::test_util::round_trip;
    use nbt::Value as N;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// An `entity_position_sync` with a stepped path from a vanilla 26.4.1 server: the path's
    /// `start_immediately` follows the steps, and the head yaw follows the pitch.
    #[test]
    fn entity_position_sync_779() {
        let v = crate::version::by_protocol(779).unwrap();
        let p = hex(
            "24d4020101c01a000000000000c04e0000000000003fe00000000000000300\
             00000000c1868e304220000001",
        );
        let s = EntityPositionSync::decode_for(v, &p).unwrap();
        assert_eq!(s.entity_id, 340);
        assert_eq!(
            s.path,
            PositionPath::Stepped {
                steps: vec![PositionStep {
                    position: Vec3::new(-6.5, -60.0, 0.5),
                    tick_offset: 3,
                }],
                start_immediately: false,
            }
        );
        assert_eq!((s.yaw, s.pitch, s.head_yaw), (0.0, -16.819427, 40.0));
        assert!(s.on_ground);
        assert_eq!(s.encode_for(v).unwrap(), p);

        // Stepped move-entity deltas: the flag precedes the steps.
        let m = MoveEntityPos {
            entity_id: 1,
            delta: VecDelta::Stepped {
                steps: vec![DeltaStep {
                    tick_offset: 1,
                    dx: 2,
                    dy: 3,
                    dz: 4,
                }],
                start_immediately: true,
            },
            on_ground: false,
        };
        let bytes = m.encode_for(v).unwrap();
        assert_eq!(&bytes[bytes.len() - 8..], &[1, 1, 0, 2, 0, 3, 0, 4]);
        assert_eq!(MoveEntityPos::decode_for(v, &bytes).unwrap(), m);
        assert_eq!(m.encode().len(), bytes.len() - 1, "no flag in 777");
    }

    /// The `login` a vanilla 26.4.1 server sent (offline mode, flat world, 2026-12-20).
    #[test]
    fn login_779_has_no_seed_or_debug_flag() {
        let v = crate::version::by_protocol(779).unwrap();
        let p = hex(
            "33000001780003136d696e6563726166743a6f766572776f726c64116d696e6563726166743a746865\
             5f656e64146d696e6563726166743a7468655f6e6574686572140a0a00010000136d696e656372616674\
             3a6f766572776f726c640100010000c1ffffff0f0000",
        );
        let l = Login::decode_for(v, &p).unwrap();
        assert_eq!(l.entity_id, 0x178);
        assert_eq!(l.spawn.dimension_name, "minecraft:overworld");
        assert_eq!((l.spawn.game_mode, l.spawn.previous_game_mode), (1, None));
        assert!(l.spawn.is_flat);
        assert_eq!(l.spawn.sea_level, -63);
        assert_eq!(l.encode_for(v).unwrap(), p);
        // The 777 layout reads past the end.
        let mut old = p.clone();
        old[0] = Login::ID as u8;
        assert!(Login::decode(&old).is_err());
    }

    fn spawn() -> SpawnInfo {
        SpawnInfo {
            dimension_type: 0,
            dimension_name: "minecraft:overworld".into(),
            hashed_seed: -42,
            game_mode: 1,
            previous_game_mode: None,
            is_debug: false,
            is_flat: true,
            death_location: Some(("minecraft:the_nether".into(), BlockPos::new(1, -2, 3))),
            portal_cooldown: 0,
            sea_level: 63,
        }
    }

    fn styled(text: &str) -> Text {
        Text(N::Compound(vec![
            ("text".into(), N::String(text.into())),
            ("color".into(), N::String("red".into())),
        ]))
    }

    #[test]
    fn clientbound_round_trips() {
        round_trip(&BundleDelimiter);
        round_trip(&AddEntity {
            entity_id: 7,
            uuid: Uuid::from_u128(99),
            entity_type: 5,
            position: Vec3::new(1.5, 64.0, -3.25),
            velocity: LpVec3::from_vec3(Vec3::new(0.1, -0.5, 0.0)),
            pitch: 0,
            yaw: 128,
            head_yaw: 64,
            data: 0,
        });
        round_trip(&BlockUpdate {
            pos: BlockPos::new(-1, -64, 5),
            state_id: 1,
        });
        round_trip(&ContainerSetContent {
            window_id: 0,
            state_id: 3,
            slots: vec![None, Some(ItemStack::new(1, 64)), None],
            carried: None,
        });
        round_trip(&ContainerSetSlot {
            window_id: 0,
            state_id: 4,
            slot: 36,
            item: Some(ItemStack::new(2, 1)),
        });
        round_trip(&Disconnect(Reason(styled("kicked"))));
        round_trip(&DisguisedChat {
            message: Text::literal("hello"),
            chat_type: ChatTypeRef::Registry(1),
            sender_name: Text::literal("Server"),
            target_name: None,
        });
        round_trip(&DisguisedChat {
            message: Text::literal("hello"),
            chat_type: ChatTypeRef::Inline {
                chat: ChatDecoration {
                    translation_key: "chat.type.text".into(),
                    parameters: vec![0, 2],
                    style: N::Compound(vec![]),
                },
                narration: ChatDecoration {
                    translation_key: "chat.type.text.narrate".into(),
                    parameters: vec![0, 2],
                    style: N::Compound(vec![]),
                },
            },
            sender_name: Text::literal("Server"),
            target_name: Some(Text::literal("Joe")),
        });
        round_trip(&EntityPositionSync {
            entity_id: 3,
            path: PositionPath::Linear(Vec3::new(1.0, 2.0, 3.0)),
            yaw: 90.0,
            pitch: -10.0,
            head_yaw: 0.0,
            on_ground: true,
        });
        round_trip(&EntityPositionSync {
            entity_id: 3,
            path: PositionPath::Stepped {
                steps: vec![
                    PositionStep {
                        position: Vec3::new(1.0, 2.0, 3.0),
                        tick_offset: 0,
                    },
                    PositionStep {
                        position: Vec3::new(1.5, 2.0, 3.0),
                        tick_offset: 1,
                    },
                ],
                start_immediately: false,
            },
            yaw: 0.0,
            pitch: 0.0,
            head_yaw: 0.0,
            on_ground: false,
        });
        round_trip(&ForgetLevelChunk {
            chunk_x: -3,
            chunk_z: 7,
        });
        round_trip(&GameEvent {
            event: GameEvent::CHANGE_GAME_MODE,
            value: 1.0,
        });
        round_trip(&KeepAliveClientbound(KeepAliveId(123)));
        round_trip(&LevelChunkWithLight {
            chunk_x: 1,
            chunk_z: -1,
            heightmaps: vec![Heightmap {
                kind: 4,
                data: vec![1, 2, 3],
            }],
            data: vec![0, 0, 0, 0, 0, 0, 0, 0],
            block_entities: vec![ChunkBlockEntity {
                packed_xz: 0x12,
                y: -60,
                kind: 3,
                data: N::Compound(vec![]),
            }],
            light: LightData {
                sky_mask: vec![0b110],
                block_mask: vec![],
                empty_sky_mask: vec![1],
                empty_block_mask: vec![],
                sky_arrays: vec![vec![0xff; 2048], vec![0; 2048]],
                block_arrays: vec![],
            },
        });
        round_trip(&Login {
            entity_id: 42,
            hardcore: false,
            dimension_names: vec!["minecraft:overworld".into(), "minecraft:the_nether".into()],
            max_players: 20,
            view_distance: 10,
            simulation_distance: 10,
            reduced_debug_info: false,
            enable_respawn_screen: true,
            limited_crafting: false,
            spawn: spawn(),
            online_mode: true,
            enforces_secure_chat: true,
        });
        round_trip(&MoveEntityPos {
            entity_id: 1,
            delta: VecDelta::Linear {
                dx: 4096,
                dy: -2048,
                dz: 0,
            },
            on_ground: true,
        });
        round_trip(&MoveEntityPos {
            entity_id: 1,
            delta: VecDelta::Stepped {
                steps: vec![
                    DeltaStep {
                        tick_offset: 0,
                        dx: 1,
                        dy: 2,
                        dz: 3,
                    },
                    DeltaStep {
                        tick_offset: 2,
                        dx: -1,
                        dy: -2,
                        dz: -3,
                    },
                ],
                start_immediately: false,
            },
            on_ground: false,
        });
        round_trip(&MoveEntityPosRot {
            entity_id: 1,
            delta: VecDelta::Linear {
                dx: 1,
                dy: 0,
                dz: 0,
            },
            on_ground: false,
            yaw: 10,
            pitch: 20,
        });
        round_trip(&MoveEntityRot {
            entity_id: 1,
            on_ground: true,
            yaw: 10,
            pitch: 20,
        });
        round_trip(&PlayerChat {
            global_index: 0,
            sender: Uuid::from_u128(5),
            index: 0,
            signature: Some(vec![7; 256]),
            message: "hi".into(),
            timestamp: 1_700_000_000_000,
            salt: 99,
            previous: vec![
                PreviousMessage::Id(3),
                PreviousMessage::Signature(vec![1; 256]),
            ],
            unsigned_content: None,
            filter_type: 2,
            filter_bits: Some(vec![1]),
            chat_type: ChatTypeRef::Registry(0),
            sender_name: Text::literal("Joe"),
            target_name: None,
        });
        round_trip(&PlayerInfoRemove {
            uuids: vec![Uuid::from_u128(1), Uuid::from_u128(2)],
        });
        round_trip(&PlayerInfoUpdate {
            actions: 0xff,
            entries: vec![PlayerInfoEntry {
                uuid: Uuid::from_u128(1),
                add: Some((
                    "Joe".into(),
                    vec![Property {
                        name: "textures".into(),
                        value: "e30=".into(),
                        signature: None,
                    }],
                )),
                chat_session: Some(Some(ChatSession {
                    session_id: Uuid::from_u128(2),
                    expires_at: 5,
                    public_key: vec![1, 2],
                    key_signature: vec![3],
                })),
                game_mode: Some(0),
                listed: Some(true),
                latency: Some(25),
                display_name: Some(Some(Text::literal("Joseph"))),
                list_order: Some(0),
                show_hat: Some(true),
            }],
        });
        round_trip(&PlayerInfoUpdate {
            actions: PlayerInfoUpdate::UPDATE_LATENCY,
            entries: vec![PlayerInfoEntry {
                uuid: Uuid::from_u128(1),
                latency: Some(30),
                ..Default::default()
            }],
        });
        round_trip(&PlayerPosition {
            teleport_id: 1,
            position: Vec3::new(0.5, 70.0, 0.5),
            velocity: Vec3::default(),
            yaw: 0.0,
            pitch: 0.0,
            flags: relative::YAW | relative::PITCH,
        });
        round_trip(&RemoveEntities {
            entity_ids: vec![1, 2, 300],
        });
        round_trip(&Respawn {
            spawn: SpawnInfo {
                previous_game_mode: Some(0),
                death_location: None,
                ..spawn()
            },
            data_kept: 3,
        });
        round_trip(&SectionBlocksUpdate {
            section_x: -2,
            section_y: -4,
            section_z: 100,
            changes: vec![
                SectionBlockChange {
                    local_x: 1,
                    local_y: 2,
                    local_z: 3,
                    state_id: 35722,
                },
                SectionBlockChange {
                    local_x: 15,
                    local_y: 15,
                    local_z: 15,
                    state_id: 0,
                },
            ],
        });
        round_trip(&SetActionBarText(Text::literal("bar")));
        round_trip(&SetHealth {
            health: 20.0,
            food: 20,
            saturation: 5.0,
        });
        round_trip(&SetHeldSlot { slot: 8 });
        round_trip(&SetTime {
            world_age: 1000,
            clocks: vec![ClockState {
                clock_id: 0,
                time: 6000,
                fraction: 0.5,
                rate: 1.0,
            }],
        });
        round_trip(&SetTitleText(styled("Title")));
        round_trip(&StartConfiguration);
        round_trip(&SystemChat {
            content: styled("note"),
            overlay: false,
        });
        round_trip(&TeleportEntity {
            entity_id: 9,
            position: Vec3::new(1.0, 2.0, 3.0),
            velocity: Vec3::new(0.0, -0.1, 0.0),
            yaw: 1.0,
            pitch: 2.0,
            flags: 0,
            on_ground: true,
        });
    }

    #[test]
    fn serverbound_round_trips() {
        let last_seen = LastSeenUpdate {
            message_count: 2,
            acknowledged: [0x03, 0, 0],
            checksum: 1,
        };
        round_trip(&AcceptTeleportation {
            teleport_id: 1,
            position: Vec3::new(0.5, 70.0, 0.5),
            yaw: 0.0,
            pitch: 0.0,
        });
        let cmd = round_trip(&ChatCommand {
            command: "fill 0 0 0 1 1 1 stone".into(),
        });
        assert_eq!(cmd[0], 0x07);
        round_trip(&ChatCommandSigned {
            command: "msg Joe hi".into(),
            timestamp: 1,
            salt: 2,
            argument_signatures: vec![ArgumentSignature {
                name: "message".into(),
                signature: vec![5; 256],
            }],
            last_seen: last_seen.clone(),
        });
        round_trip(&Chat {
            message: "hello".into(),
            timestamp: 3,
            salt: 4,
            signature: None,
            last_seen: last_seen.clone(),
        });
        round_trip(&Chat {
            message: "hello".into(),
            timestamp: 3,
            salt: 4,
            signature: Some(vec![9; 256]),
            last_seen,
        });
        round_trip(&ChatSessionUpdate(ChatSession {
            session_id: Uuid::from_u128(3),
            expires_at: 10,
            public_key: vec![1; 294],
            key_signature: vec![2; 512],
        }));
        round_trip(&ClientCommand { action: 0 });
        round_trip(&ClientInformation(ClientInfo {
            locale: "en_gb".into(),
            view_distance: 8,
            chat_mode: 1,
            chat_colors: false,
            skin_parts: 0,
            main_hand: 0,
            text_filtering: true,
            allow_server_listings: false,
            particle_status: 2,
        }));
        round_trip(&ConfigurationAcknowledged);
        round_trip(&KeepAliveServerbound(KeepAliveId(-5)));
        round_trip(&MovePlayerPos {
            position: Vec3::new(1.0, 2.0, 3.0),
            flags: MOVE_ON_GROUND,
        });
        round_trip(&MovePlayerPosRot {
            position: Vec3::new(1.0, 2.0, 3.0),
            yaw: 4.0,
            pitch: 5.0,
            flags: 0,
        });
        round_trip(&MovePlayerRot {
            yaw: 4.0,
            pitch: 5.0,
            flags: MOVE_HORIZONTAL_COLLISION,
        });
        round_trip(&MovePlayerStatusOnly { flags: 1 });
        round_trip(&SetCarriedItem { slot: 4 });
    }

    #[test]
    fn lpvec3_wiki_samples() {
        type Case<'a> = ((f64, f64, f64), &'a [u8]);
        let cases: &[Case] = &[
            ((0.0, 0.0, 0.0), &[0x00]),
            ((1.0, 0.0, -1.0), &[0xf1, 0xff, 0x00, 0x00, 0xff, 0xff]),
            (
                (10.0, 0.2, -5.0),
                &[0xf6, 0xff, 0x40, 0x01, 0x05, 0x1f, 0x02],
            ),
            (
                (123457.0, 15.071, 0.0),
                &[0xf5, 0xff, 0x7f, 0xff, 0x00, 0x07, 0x90, 0xf1, 0x01],
            ),
        ];
        for ((x, y, z), bytes) in cases {
            let v = LpVec3::from_vec3(Vec3::new(*x, *y, *z));
            assert_eq!(v.raw(), *bytes, "{x},{y},{z}");
            let mut r = Reader::new(bytes);
            let back = LpVec3::read(&mut r).unwrap();
            r.finish().unwrap();
            let d = back.vec3();
            let tol = x.abs().max(y.abs()).max(z.abs()).ceil() / 16000.0 + 1e-9;
            assert!((d.x - x).abs() <= tol && (d.y - y).abs() <= tol && (d.z - z).abs() <= tol);
        }
    }

    #[test]
    fn section_blocks_positions() {
        let p = SectionBlocksUpdate {
            section_x: -1,
            section_y: -4,
            section_z: 2,
            changes: vec![SectionBlockChange {
                local_x: 15,
                local_y: 0,
                local_z: 1,
                state_id: 1,
            }],
        };
        let back = SectionBlocksUpdate::decode(&p.encode()).unwrap();
        assert_eq!(
            back.blocks().collect::<Vec<_>>(),
            vec![(BlockPos::new(-1, -64, 33), 1)]
        );
    }

    #[test]
    fn container_prefix_on_unsupported_component() {
        let tool = crate::version::oldest()
            .data_components()
            .id("minecraft:tool")
            .unwrap() as i32;
        let mut w = Writer::new();
        w.varint(ContainerSetContent::ID)
            .varint(0)
            .varint(1)
            .length(2);
        ItemStack::write_slot(&mut w, &Some(ItemStack::new(1, 3)));
        w.varint(1).varint(5).length(1).length(0).varint(tool).u8(0);
        let pkt = w.into_inner();
        assert!(matches!(
            ContainerSetContent::decode(&pkt),
            Err(Error::UnsupportedComponent(_))
        ));
        let (window, state, prefix) = ContainerSetContent::decode_prefix(&pkt).unwrap();
        assert_eq!((window, state), (0, 1));
        assert_eq!(prefix.slots, vec![Some(ItemStack::new(1, 3))]);
        assert_eq!(prefix.failed_slot, Some((5, 1)));
    }

    /// The seven packets of `tests/items/viaversion_779.txt` (26.4.1 client, Paper 26.3 with
    /// ViaVersion), each as (name, bytes).
    fn viaversion_779_packets() -> Vec<(&'static str, Vec<u8>)> {
        include_str!("../../tests/items/viaversion_779.txt")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .map(|l| {
                let (name, h) = l.split_once(' ').unwrap();
                (name, hex(h))
            })
            .collect()
    }

    /// (index, item, count, enchantments as (registry id, level)) of the non-empty slots.
    type SlotSummary = (usize, &'static str, i32, Vec<(i32, i32)>);

    fn summarize(
        v: &'static crate::version::Version,
        slots: &[Option<ItemStack>],
    ) -> Vec<SlotSummary> {
        slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let s = s.as_ref()?;
                let ench = s
                    .components
                    .get(v, "minecraft:enchantments")
                    .map(|d| {
                        let mut r = Reader::new(d);
                        let n = r.varint().unwrap();
                        let e = (0..n)
                            .map(|_| (r.varint().unwrap(), r.varint().unwrap()))
                            .collect();
                        r.finish().unwrap();
                        e
                    })
                    .unwrap_or_default();
                Some((i, s.item_name(v).unwrap(), s.count, ench))
            })
            .collect()
    }

    /// Items translated by ViaVersion for a 26.4.1 client carry `tooltip_display` (with 779's
    /// `split_lines` field), `enchantments` and ViaVersion's `custom_data`. Every packet decodes
    /// to the end.
    #[test]
    fn viaversion_items_779() {
        let v = crate::version::by_protocol(779).unwrap();
        let cid = |n: &str| v.data_components().id(n).unwrap() as i32;
        let mut decoded = Vec::new();
        for (name, p) in viaversion_779_packets() {
            let mut r = Reader::with_version(&p, v);
            let wire = r.varint().unwrap();
            let got = match name {
                "container_set_content" => {
                    assert_eq!(v.internal_id(cb::SPACE, wire), ContainerSetContent::ID);
                    let c = ContainerSetContent::decode_body(&mut r)
                        .unwrap_or_else(|e| panic!("{name}: {e}"));
                    assert_eq!(c.slots.len(), 63);
                    assert_eq!(c.carried, None);
                    (c.window_id, summarize(v, &c.slots))
                }
                "container_set_slot" => {
                    assert_eq!(v.internal_id(cb::SPACE, wire), ContainerSetSlot::ID);
                    let c = ContainerSetSlot::decode_body(&mut r)
                        .unwrap_or_else(|e| panic!("{name}: {e}"));
                    let mut s = summarize(v, std::slice::from_ref(&c.item));
                    s[0].0 = c.slot as usize;
                    (c.window_id, s)
                }
                "set_player_inventory" => {
                    assert_eq!(v.internal_id(cb::SPACE, wire), cb::SET_PLAYER_INVENTORY);
                    let index = r.varint().unwrap() as usize;
                    let item =
                        ItemStack::read_slot(&mut r).unwrap_or_else(|e| panic!("{name}: {e}"));
                    let mut s = summarize(v, std::slice::from_ref(&item));
                    s[0].0 = index;
                    (-1, s)
                }
                _ => unreachable!("{name}"),
            };
            r.finish().unwrap_or_else(|e| panic!("{name}: {e}"));
            decoded.push(got);
        }
        let text: String = decoded
            .iter()
            .map(|(window, slots)| {
                let slots: Vec<String> = slots
                    .iter()
                    .map(|(i, item, n, e)| {
                        let item = item.strip_prefix("minecraft:").unwrap();
                        let e: Vec<String> = e.iter().map(|(id, l)| format!("{id}:{l}")).collect();
                        format!(
                            "{i} {item} {n}{}",
                            if e.is_empty() {
                                String::new()
                            } else {
                                format!(" [{}]", e.join(" "))
                            }
                        )
                    })
                    .collect();
                format!("window {window}: {}\n", slots.join(", "))
            })
            .collect();
        // Enchantment ids are the server's registry ids: with the vanilla registry 33 is
        // sharpness, 18 looting, 23 mending and 40 unbreaking, as in the command that made the
        // sword. Window -1 is set_player_inventory (inventory index 1).
        let armor = "[28:4 23:1 40:3]";
        let sword = "diamond_sword 1 [33:5 23:1 18:3 40:3]";
        let common = "10 iron_helmet 1, 11 iron_chestplate 1, 12 iron_leggings 1, 13 iron_boots 1, \
                      14 iron_sword 1, 15 totem_of_undying 1";
        let food = "59 cooked_beef 64, 60 golden_carrot 64, 61 bread 64, 62 golden_apple 8";
        let expected = format!(
            "window 2: 0 diamond_helmet 1 {armor}, 1 diamond_chestplate 1 {armor}, \
             2 diamond_leggings 1 {armor}, 3 diamond_boots 1 [9:4 28:4 23:1 40:3], 4 {sword}, \
             5 bow 1 [26:5 16:1 40:3], 6 arrow 64, 7 shield 1 [40:3], \
             8 diamond_axe 1 [33:5 8:5 40:3], 9 trident 1 [15:5 19:3 40:3], {common}, {food}\n\
             window 0: 8 diamond_boots 1 [9:4 28:4 23:1 40:3]\n\
             window 0: 7 diamond_leggings 1 {armor}\n\
             window 0: 6 diamond_chestplate 1 {armor}\n\
             window 3: 7 shield 1 [40:3], {common}, 50 trident 1 [15:5 19:3 40:3], \
             51 diamond_axe 1 [33:5 8:5 40:3], 52 arrow 64, 53 bow 1 [26:5 16:1 40:3], 54 {sword}, \
             {food}\n\
             window -1: 1 shield 1 [40:3]\n\
             window 4: {common}, 50 trident 1 [15:5 19:3 40:3], 51 diamond_axe 1 [33:5 8:5 40:3], \
             52 arrow 64, 53 bow 1 [26:5 16:1 40:3], 54 {sword}, 55 shield 1 [40:3], {food}\n"
        );
        assert_eq!(text, expected);
        // What 26.3's layout misread: every item here has tooltip_display (split_lines,
        // hide_tooltip, hidden types) = (false, false, []), then enchantments (13).
        let (_, p) = &viaversion_779_packets()[5];
        assert_eq!(
            &p[7..12],
            &[cid("minecraft:tooltip_display") as u8, 0, 0, 0, 13]
        );
        // 26.3 reads the same component with two fields.
        let old = crate::version::oldest();
        let id = old
            .data_components()
            .id("minecraft:tooltip_display")
            .unwrap() as i32;
        let mut w = Writer::new();
        w.varint(1)
            .varint(1)
            .length(1)
            .length(0)
            .varint(id)
            .bool(true)
            .length(1)
            .varint(3);
        let mut r = Reader::with_version(&w.buf, old);
        assert!(ItemStack::read_slot(&mut r).unwrap().is_some());
        r.finish().unwrap();
    }

    #[test]
    fn player_position_apply() {
        let p = PlayerPosition {
            teleport_id: 1,
            position: Vec3::new(1.0, 0.0, -1.0),
            velocity: Vec3::default(),
            yaw: 10.0,
            pitch: 5.0,
            flags: relative::X | relative::Z | relative::YAW,
        };
        let (pos, yaw, pitch) = p.apply(Vec3::new(10.0, 64.0, 10.0), 90.0, 30.0);
        assert_eq!(pos, Vec3::new(11.0, 0.0, 9.0));
        assert_eq!((yaw, pitch), (100.0, 5.0));
    }

    #[test]
    fn game_modes() {
        assert_eq!(game_mode(1), Some(GameMode::Creative));
        assert_eq!(game_mode(9), None);
    }
}
