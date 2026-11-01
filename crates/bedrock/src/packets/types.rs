//! Structures shared by several packets.

use super::{read_opt, read_vec, read_vec_u32, write_opt, write_vec, write_vec_u32};
use crate::codec::{BlockPos, Reader, Result, Vec3, Writer, invalid};
use crate::nbt::{self, Compound, Encoding};

/// Entity runtime id (varuint64 on the wire).
pub type RuntimeId = u64;
/// Entity unique id (varint64 on the wire unless noted).
pub type UniqueId = i64;

/// Byte-encoded angle (`ByteFloat`): wire byte * 360/256 degrees. Kept raw for exact round trips.
pub fn byte_angle_degrees(b: u8) -> f32 {
    b as f32 * (360.0 / 256.0)
}

pub fn degrees_to_byte_angle(d: f32) -> u8 {
    ((d.rem_euclid(360.0)) / (360.0 / 256.0)) as u8
}

// ---- items ----------------------------------------------------------------------------------

/// gophertunnel `ItemInstance`: an item stack with a stack network id, as used in inventory
/// packets.
///
/// `user_data` is the raw "extra data" byte array. Its layout depends on whether the item is a
/// shield (shields carry an extra blocking tick), and the shield's network id is only known from
/// the session's `ItemRegistry`, so it is interpreted on demand with
/// [`ItemInstance::parse_user_data`] instead of during packet decoding. This keeps packet decoding
/// independent of session state and lossless.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemInstance {
    /// Item network id (int16 on the wire in protocol 2225). 0 is air/empty.
    pub network_id: i16,
    pub count: u16,
    pub metadata: u32,
    /// Server-assigned stack network id; `None` when the "has id" flag is false.
    pub stack_network_id: Option<i32>,
    pub block_runtime_id: u32,
    pub user_data: Vec<u8>,
}

impl ItemInstance {
    /// Build an item with encoded user data, as gophertunnel's writer does (empty for air).
    pub fn new(
        network_id: i16,
        count: u16,
        metadata: u32,
        block_runtime_id: u32,
        user: &ItemUserData,
        is_shield: bool,
    ) -> ItemInstance {
        ItemInstance {
            network_id,
            count,
            metadata,
            stack_network_id: None,
            block_runtime_id,
            user_data: if network_id == 0 {
                Vec::new()
            } else {
                user.encode(is_shield)
            },
        }
    }

    pub fn is_empty(&self) -> bool {
        self.network_id == 0
    }

    pub fn read(r: &mut Reader<'_>) -> Result<ItemInstance> {
        let network_id = r.i16()?;
        let count = r.u16()?;
        let metadata = r.varu32()?;
        let stack_network_id = if r.bool()? { Some(r.vari32()?) } else { None };
        let block_runtime_id = r.varu32()?;
        let user_data = r.bytes()?.to_vec();
        Ok(ItemInstance {
            network_id,
            count,
            metadata,
            stack_network_id,
            block_runtime_id,
            user_data,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.i16(self.network_id);
        w.u16(self.count);
        w.varu32(self.metadata);
        match self.stack_network_id {
            Some(id) => {
                w.bool(true);
                w.vari32(id);
            }
            None => w.bool(false),
        }
        w.varu32(self.block_runtime_id);
        w.bytes(&self.user_data);
    }

    /// Interpret `user_data`. `shield_network_id` comes from the session's item registry
    /// (`minecraft:shield`).
    pub fn parse_user_data(&self, shield_network_id: i16) -> Result<ItemUserData> {
        ItemUserData::parse(&self.user_data, self.network_id == shield_network_id)
    }
}

/// gophertunnel `ItemStack` as written by `Item()` (varint32 network id, no stack network id).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemStack {
    pub network_id: i32,
    pub count: u16,
    pub metadata: u32,
    pub block_runtime_id: i32,
    pub user_data: Vec<u8>,
}

impl ItemStack {
    pub fn read(r: &mut Reader<'_>) -> Result<ItemStack> {
        Ok(ItemStack {
            network_id: r.vari32()?,
            count: r.u16()?,
            metadata: r.varu32()?,
            block_runtime_id: r.vari32()?,
            user_data: r.bytes()?.to_vec(),
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.vari32(self.network_id);
        w.u16(self.count);
        w.varu32(self.metadata);
        w.vari32(self.block_runtime_id);
        w.bytes(&self.user_data);
    }
}

/// Decoded item "extra data": NBT, adventure-mode lists and the shield blocking tick.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemUserData {
    pub nbt: Option<Compound>,
    pub can_be_placed_on: Vec<String>,
    pub can_break: Vec<String>,
    /// Only present for shields.
    pub blocking_tick: Option<i64>,
}

impl ItemUserData {
    /// Parse the raw extra data (gophertunnel `Reader.itemUserData`). Empty input is the default.
    pub fn parse(data: &[u8], is_shield: bool) -> Result<ItemUserData> {
        let mut out = ItemUserData::default();
        if data.is_empty() {
            return Ok(out);
        }
        let mut r = Reader::new(data);
        match r.i16()? {
            0 => {}
            -1 => {
                let version = r.u8()?;
                if version != 1 {
                    return invalid(format!("item user data version {version}"));
                }
                out.nbt = Some(nbt::read_compound(&mut r, Encoding::LittleEndian)?);
            }
            // gophertunnel reads NBT directly after any other length marker.
            _ => out.nbt = Some(nbt::read_compound(&mut r, Encoding::LittleEndian)?),
        }
        out.can_be_placed_on = read_vec_u32(&mut r, 2, |r| r.string_u16())?;
        out.can_break = read_vec_u32(&mut r, 2, |r| r.string_u16())?;
        if is_shield {
            out.blocking_tick = Some(r.i64()?);
        }
        Ok(out)
    }

    /// Encode as gophertunnel's writer does for a present (non-air) item.
    pub fn encode(&self, is_shield: bool) -> Vec<u8> {
        let mut w = Writer::new();
        match &self.nbt {
            Some(c) if !c.is_empty() => {
                w.i16(-1);
                w.u8(1);
                nbt::write_compound(&mut w, Encoding::LittleEndian, c);
            }
            _ => w.i16(0),
        }
        write_vec_u32(&mut w, &self.can_be_placed_on, |w, s| w.string_u16(s));
        write_vec_u32(&mut w, &self.can_break, |w, s| w.string_u16(s));
        if is_shield {
            w.i64(self.blocking_tick.unwrap_or(0));
        }
        w.into_inner()
    }
}

// ---- containers -----------------------------------------------------------------------------

/// Container ids used by item stack requests (gophertunnel `protocol/container.go`).
pub mod container {
    pub const COMBINED_HOTBAR_AND_INVENTORY: u8 = 12;
    pub const HOTBAR: u8 = 28;
    pub const INVENTORY: u8 = 29;
    pub const OFFHAND: u8 = 34;
    pub const CURSOR: u8 = 59;
    pub const CREATED_OUTPUT: u8 = 60;
}

/// Window ids (gophertunnel `protocol/inventory.go`).
pub mod window {
    pub const INVENTORY: u32 = 0;
    pub const OFFHAND: u32 = 119;
    pub const ARMOUR: u32 = 120;
    pub const UI: u32 = 124;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FullContainerName {
    pub container_id: u8,
    pub dynamic_container_id: Option<u32>,
}

impl FullContainerName {
    pub fn read(r: &mut Reader<'_>) -> Result<FullContainerName> {
        Ok(FullContainerName {
            container_id: r.u8()?,
            dynamic_container_id: read_opt(r, |r| r.u32())?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.u8(self.container_id);
        write_opt(w, &self.dynamic_container_id, |w, v| w.u32(*v));
    }
}

// ---- commands -------------------------------------------------------------------------------

/// Command origin. The origin type is sent as a string in protocol 2225 (`"player"`,
/// `"commandblock"`, `"devconsole"`, `"automationplayer"`, ...).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CommandOrigin {
    pub origin: String,
    pub uuid: uuid::Uuid,
    pub request_id: String,
    /// Fixed-width int64 on the wire.
    pub player_unique_id: i64,
}

impl CommandOrigin {
    pub const PLAYER: &'static str = "player";

    pub fn read(r: &mut Reader<'_>) -> Result<CommandOrigin> {
        Ok(CommandOrigin {
            origin: r.string()?,
            uuid: r.uuid()?,
            request_id: r.string()?,
            player_unique_id: r.i64()?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.string(&self.origin);
        w.uuid(&self.uuid);
        w.string(&self.request_id);
        w.i64(self.player_unique_id);
    }
}

// ---- entities -------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum MetadataValue {
    Byte(u8),
    Short(i16),
    Int(i32),
    Float(f32),
    String(String),
    Compound(Compound),
    BlockPos(BlockPos),
    Long(i64),
    Vec3(Vec3),
}

impl MetadataValue {
    fn type_id(&self) -> u32 {
        match self {
            MetadataValue::Byte(_) => 0,
            MetadataValue::Short(_) => 1,
            MetadataValue::Int(_) => 2,
            MetadataValue::Float(_) => 3,
            MetadataValue::String(_) => 4,
            MetadataValue::Compound(_) => 5,
            MetadataValue::BlockPos(_) => 6,
            MetadataValue::Long(_) => 7,
            MetadataValue::Vec3(_) => 8,
        }
    }
}

/// Entity metadata in wire order. Each entry is (key, value); protocol 2225 writes the type as a
/// varuint32 followed by a redundant u8 copy, which must match.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EntityMetadata(pub Vec<(u32, MetadataValue)>);

impl EntityMetadata {
    pub fn get(&self, key: u32) -> Option<&MetadataValue> {
        self.0.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    pub fn read(r: &mut Reader<'_>) -> Result<EntityMetadata> {
        let entries = read_vec(r, 4, |r| {
            let key = r.varu32()?;
            let ty = r.varu32()?;
            let legacy = r.u8()?;
            if ty != legacy as u32 {
                return invalid(format!("entity metadata type {ty} != legacy {legacy}"));
            }
            let v = match ty {
                0 => MetadataValue::Byte(r.u8()?),
                1 => MetadataValue::Short(r.i16()?),
                2 => MetadataValue::Int(r.vari32()?),
                3 => MetadataValue::Float(r.f32()?),
                4 => MetadataValue::String(r.string()?),
                5 => MetadataValue::Compound(nbt::read_compound(r, Encoding::Network)?),
                6 => MetadataValue::BlockPos(r.block_pos()?),
                7 => MetadataValue::Long(r.vari64()?),
                8 => MetadataValue::Vec3(r.vec3()?),
                other => return invalid(format!("entity metadata type {other}")),
            };
            Ok((key, v))
        })?;
        Ok(EntityMetadata(entries))
    }

    pub fn encode(&self, w: &mut Writer) {
        write_vec(w, &self.0, |w, (k, v)| {
            w.varu32(*k);
            let t = v.type_id();
            w.varu32(t);
            w.u8(t as u8);
            match v {
                MetadataValue::Byte(x) => w.u8(*x),
                MetadataValue::Short(x) => w.i16(*x),
                MetadataValue::Int(x) => w.vari32(*x),
                MetadataValue::Float(x) => w.f32(*x),
                MetadataValue::String(s) => w.string(s),
                MetadataValue::Compound(c) => nbt::write_compound(w, Encoding::Network, c),
                MetadataValue::BlockPos(p) => w.block_pos(*p),
                MetadataValue::Long(x) => w.vari64(*x),
                MetadataValue::Vec3(v) => w.vec3(*v),
            }
        });
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct EntityProperties {
    pub ints: Vec<(u32, i32)>,
    pub floats: Vec<(u32, f32)>,
}

impl EntityProperties {
    pub fn read(r: &mut Reader<'_>) -> Result<EntityProperties> {
        Ok(EntityProperties {
            ints: read_vec(r, 2, |r| Ok((r.varu32()?, r.vari32()?)))?,
            floats: read_vec(r, 5, |r| Ok((r.varu32()?, r.f32()?)))?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        write_vec(w, &self.ints, |w, (i, v)| {
            w.varu32(*i);
            w.vari32(*v);
        });
        write_vec(w, &self.floats, |w, (i, v)| {
            w.varu32(*i);
            w.f32(*v);
        });
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct EntityLink {
    pub ridden_unique_id: i64,
    pub rider_unique_id: i64,
    pub link_type: u8,
    pub immediate: bool,
    pub rider_initiated: bool,
    pub vehicle_angular_velocity: f32,
}

impl EntityLink {
    pub fn read(r: &mut Reader<'_>) -> Result<EntityLink> {
        Ok(EntityLink {
            ridden_unique_id: r.vari64()?,
            rider_unique_id: r.vari64()?,
            link_type: r.u8()?,
            immediate: r.bool()?,
            rider_initiated: r.bool()?,
            vehicle_angular_velocity: r.f32()?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.vari64(self.ridden_unique_id);
        w.vari64(self.rider_unique_id);
        w.u8(self.link_type);
        w.bool(self.immediate);
        w.bool(self.rider_initiated);
        w.f32(self.vehicle_angular_velocity);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PassengerOfBlockData {
    pub block_position: BlockPos,
    pub offset: Vec3,
    pub rotation: f32,
    pub rotation_limit: f32,
    pub emote_type: u8,
}

impl PassengerOfBlockData {
    pub fn read(r: &mut Reader<'_>) -> Result<PassengerOfBlockData> {
        Ok(PassengerOfBlockData {
            block_position: r.block_pos()?,
            offset: r.vec3()?,
            rotation: r.f32()?,
            rotation_limit: r.f32()?,
            emote_type: r.u8()?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.block_pos(self.block_position);
        w.vec3(self.offset);
        w.f32(self.rotation);
        w.f32(self.rotation_limit);
        w.u8(self.emote_type);
    }
}

/// `AttributeValue` as used in AddActor (name, min, value, max).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AttributeValue {
    pub name: String,
    pub min: f32,
    pub value: f32,
    pub max: f32,
}

impl AttributeValue {
    pub fn read(r: &mut Reader<'_>) -> Result<AttributeValue> {
        Ok(AttributeValue {
            name: r.string()?,
            min: r.f32()?,
            value: r.f32()?,
            max: r.f32()?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.string(&self.name);
        w.f32(self.min);
        w.f32(self.value);
        w.f32(self.max);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AttributeModifier {
    pub id: String,
    pub name: String,
    pub amount: f32,
    pub operation: i32,
    pub operand: i32,
    pub serializable: bool,
}

/// Full attribute as used in UpdateAttributes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Attribute {
    pub min: f32,
    pub max: f32,
    pub value: f32,
    pub default_min: f32,
    pub default_max: f32,
    pub default: f32,
    pub name: String,
    pub modifiers: Vec<AttributeModifier>,
}

impl Attribute {
    pub fn read(r: &mut Reader<'_>) -> Result<Attribute> {
        Ok(Attribute {
            min: r.f32()?,
            max: r.f32()?,
            value: r.f32()?,
            default_min: r.f32()?,
            default_max: r.f32()?,
            default: r.f32()?,
            name: r.string()?,
            modifiers: read_vec(r, 15, |r| {
                Ok(AttributeModifier {
                    id: r.string()?,
                    name: r.string()?,
                    amount: r.f32()?,
                    operation: r.i32()?,
                    operand: r.i32()?,
                    serializable: r.bool()?,
                })
            })?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.f32(self.min);
        w.f32(self.max);
        w.f32(self.value);
        w.f32(self.default_min);
        w.f32(self.default_max);
        w.f32(self.default);
        w.string(&self.name);
        write_vec(w, &self.modifiers, |w, m| {
            w.string(&m.id);
            w.string(&m.name);
            w.f32(m.amount);
            w.i32(m.operation);
            w.i32(m.operand);
            w.bool(m.serializable);
        });
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AbilityLayer {
    pub layer_type: u16,
    pub abilities: u32,
    pub values: u32,
    pub fly_speed: f32,
    pub vertical_fly_speed: f32,
    pub walk_speed: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AbilityData {
    /// Fixed-width int64 on the wire.
    pub entity_unique_id: i64,
    pub player_permissions: u8,
    pub command_permissions: u8,
    pub layers: Vec<AbilityLayer>,
}

impl AbilityData {
    pub fn read(r: &mut Reader<'_>) -> Result<AbilityData> {
        Ok(AbilityData {
            entity_unique_id: r.i64()?,
            player_permissions: r.u8()?,
            command_permissions: r.u8()?,
            layers: read_vec(r, 22, |r| {
                Ok(AbilityLayer {
                    layer_type: r.u16()?,
                    abilities: r.u32()?,
                    values: r.u32()?,
                    fly_speed: r.f32()?,
                    vertical_fly_speed: r.f32()?,
                    walk_speed: r.f32()?,
                })
            })?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.i64(self.entity_unique_id);
        w.u8(self.player_permissions);
        w.u8(self.command_permissions);
        write_vec(w, &self.layers, |w, l| {
            w.u16(l.layer_type);
            w.u32(l.abilities);
            w.u32(l.values);
            w.f32(l.fly_speed);
            w.f32(l.vertical_fly_speed);
            w.f32(l.walk_speed);
        });
    }
}

/// Skip a serialised skin (gophertunnel `Skin.Marshal`) and return its raw bytes. Skins are large
/// and never needed by the proxy, so they are carried opaquely.
pub fn read_skin_raw<'a>(r: &mut Reader<'a>) -> Result<&'a [u8]> {
    let start = r.peek_rest();
    let before = r.remaining();
    r.string()?; // skin id
    r.bytes()?; // resource patch
    r.u32()?;
    r.u32()?;
    r.bytes()?; // skin data
    let n = r.len_prefix(15)?; // animations
    for _ in 0..n {
        r.u32()?;
        r.u32()?;
        r.bytes()?;
        r.varu32()?;
        r.f32()?;
        r.varu32()?;
    }
    r.u32()?;
    r.u32()?;
    r.bytes()?; // cape data
    r.bytes()?; // geometry
    r.bytes()?; // geometry engine version
    r.bytes()?; // animation data
    r.string()?; // cape id
    r.string()?; // full id
    r.u8()?; // arm size (u8 in 2225; was a string before)
    r.i32_be()?; // skin colour (BE ARGB)
    let n = r.len_prefix(20)?; // persona pieces
    for _ in 0..n {
        r.string()?;
        r.u32()?;
        r.uuid()?;
        r.bool()?;
        r.string()?;
    }
    let n = r.len_prefix(17)?; // tint colours: type + 4 BE ARGB
    for _ in 0..n {
        r.string()?;
        r.skip(16)?;
    }
    r.skip(5)?; // premium, persona, persona cape on classic, primary user, override appearance
    r.string()?; // trusted ("true"/"false")
    r.string()?; // profile hash
    let used = before - r.remaining();
    Ok(&start[..used])
}

/// Read a little-endian NBT compound in network encoding.
pub(crate) fn read_nbt(r: &mut Reader<'_>) -> Result<Compound> {
    nbt::read_compound(r, Encoding::Network)
}

pub(crate) fn write_nbt(w: &mut Writer, c: &Compound) {
    nbt::write_compound(w, Encoding::Network, c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbt::Value;

    #[test]
    fn item_instance_and_user_data() {
        let user = ItemUserData {
            nbt: Some(Compound::new().with("Damage", Value::Int(3))),
            can_be_placed_on: vec!["minecraft:stone".into()],
            can_break: vec![],
            blocking_tick: Some(77),
        };
        let mut it = ItemInstance::new(355, 1, 0, 0, &user, true);
        it.stack_network_id = Some(5);
        let mut w = Writer::new();
        it.encode(&mut w);
        let back = ItemInstance::read(&mut Reader::new(w.as_slice())).unwrap();
        assert_eq!(back, it);
        assert_eq!(back.parse_user_data(355).unwrap(), user);
        // Not a shield: the trailing blocking tick is not read, so parsing still succeeds
        // but would leave bytes; plain item without tick:
        let plain = ItemInstance::new(1, 64, 0, 7, &ItemUserData::default(), false);
        assert_eq!(plain.user_data, vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(plain.parse_user_data(355).unwrap(), ItemUserData::default());
        let air = ItemInstance::new(0, 0, 0, 0, &user, false);
        assert!(air.user_data.is_empty());
    }

    #[test]
    fn metadata_round_trip() {
        let m = EntityMetadata(vec![
            (0, MetadataValue::Long(1 << 40)),
            (4, MetadataValue::String("Steve".into())),
            (7, MetadataValue::Short(300)),
            (8, MetadataValue::Byte(1)),
            (9, MetadataValue::Int(-5)),
            (38, MetadataValue::Float(0.6)),
            (17, MetadataValue::BlockPos(BlockPos::new(1, -2, 3))),
            (57, MetadataValue::Vec3(Vec3::new(1.0, 2.0, 3.0))),
            (
                40,
                MetadataValue::Compound(Compound::new().with("a", Value::Byte(1))),
            ),
        ]);
        let mut w = Writer::new();
        m.encode(&mut w);
        assert_eq!(
            EntityMetadata::read(&mut Reader::new(w.as_slice())).unwrap(),
            m
        );
        // Mismatched legacy type byte.
        let bad = [1, 0, 0, 1, 5];
        assert!(EntityMetadata::read(&mut Reader::new(&bad)).is_err());
    }
}
