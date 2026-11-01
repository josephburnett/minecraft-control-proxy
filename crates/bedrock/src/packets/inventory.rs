//! Inventory packets: contents, equipment, transactions and item stack requests.

use super::types::{FullContainerName, ItemInstance, container};
use super::{Packet, ids, read_opt, read_vec, write_opt, write_vec};
use crate::codec::{BlockPos, Reader, Result, Vec3, Writer, invalid};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct InventoryContent {
    pub window_id: u32,
    pub content: Vec<ItemInstance>,
    pub container: FullContainerName,
    pub storage_item: ItemInstance,
}

impl Packet for InventoryContent {
    const ID: u32 = ids::INVENTORY_CONTENT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(InventoryContent {
            window_id: r.varu32()?,
            content: read_vec(r, 7, ItemInstance::read)?,
            container: FullContainerName::read(r)?,
            storage_item: ItemInstance::read(r)?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.varu32(self.window_id);
        write_vec(w, &self.content, |w, i| i.encode(w));
        self.container.encode(w);
        self.storage_item.encode(w);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct InventorySlot {
    pub window_id: u32,
    pub slot: u32,
    pub container: Option<FullContainerName>,
    pub storage_item: Option<ItemInstance>,
    pub new_item: ItemInstance,
}

impl Packet for InventorySlot {
    const ID: u32 = ids::INVENTORY_SLOT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(InventorySlot {
            window_id: r.varu32()?,
            slot: r.varu32()?,
            container: read_opt(r, FullContainerName::read)?,
            storage_item: read_opt(r, ItemInstance::read)?,
            new_item: ItemInstance::read(r)?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.varu32(self.window_id);
        w.varu32(self.slot);
        write_opt(w, &self.container, |w, c| c.encode(w));
        write_opt(w, &self.storage_item, |w, i| i.encode(w));
        self.new_item.encode(w);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MobEquipment {
    pub entity_runtime_id: u64,
    pub new_item: ItemInstance,
    pub inventory_slot: u8,
    pub hotbar_slot: u8,
    pub window_id: u8,
}

impl Packet for MobEquipment {
    const ID: u32 = ids::MOB_EQUIPMENT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MobEquipment {
            entity_runtime_id: r.varu64()?,
            new_item: ItemInstance::read(r)?,
            inventory_slot: r.u8()?,
            hotbar_slot: r.u8()?,
            window_id: r.u8()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.varu64(self.entity_runtime_id);
        self.new_item.encode(w);
        w.u8(self.inventory_slot);
        w.u8(self.hotbar_slot);
        w.u8(self.window_id);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerHotbar {
    pub selected_hotbar_slot: u32,
    pub window_id: u8,
    pub select_hotbar_slot: bool,
}

impl Packet for PlayerHotbar {
    const ID: u32 = ids::PLAYER_HOT_BAR;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PlayerHotbar {
            selected_hotbar_slot: r.varu32()?,
            window_id: r.u8()?,
            select_hotbar_slot: r.bool()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.varu32(self.selected_hotbar_slot);
        w.u8(self.window_id);
        w.bool(self.select_hotbar_slot);
    }
}

// ---- inventory transactions -----------------------------------------------------------------

/// Inventory action source types.
pub mod action_source {
    pub const CONTAINER: u32 = 0;
    pub const WORLD: u32 = 2;
    pub const CREATIVE: u32 = 3;
    pub const TODO: u32 = 99999;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct InventoryAction {
    pub source_type: u32,
    /// Optional in protocol 2225 (previously conditional on the source type).
    pub window_id: Option<i8>,
    pub source_flags: Option<u32>,
    pub inventory_slot: u32,
    pub old_item: ItemInstance,
    pub new_item: ItemInstance,
}

impl InventoryAction {
    pub fn read(r: &mut Reader<'_>) -> Result<InventoryAction> {
        Ok(InventoryAction {
            source_type: r.varu32()?,
            window_id: read_opt(r, |r| r.i8())?,
            source_flags: read_opt(r, |r| r.varu32())?,
            inventory_slot: r.varu32()?,
            old_item: ItemInstance::read(r)?,
            new_item: ItemInstance::read(r)?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.varu32(self.source_type);
        write_opt(w, &self.window_id, |w, v| w.i8(*v));
        write_opt(w, &self.source_flags, |w, v| w.varu32(*v));
        w.varu32(self.inventory_slot);
        self.old_item.encode(w);
        self.new_item.encode(w);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LegacySetItemSlot {
    pub container_id: u8,
    pub slots: Vec<u8>,
}

impl LegacySetItemSlot {
    fn read(r: &mut Reader<'_>) -> Result<LegacySetItemSlot> {
        Ok(LegacySetItemSlot {
            container_id: r.u8()?,
            slots: r.bytes()?.to_vec(),
        })
    }

    fn encode(&self, w: &mut Writer) {
        w.u8(self.container_id);
        w.bytes(&self.slots);
    }
}

/// UseItem action types.
pub mod use_item_action {
    pub const CLICK_BLOCK: i32 = 0;
    pub const CLICK_AIR: i32 = 1;
    pub const BREAK_BLOCK: i32 = 2;
    pub const USE_AS_ATTACK: i32 = 3;
}

/// UseItem trigger types.
pub mod trigger_type {
    pub const UNKNOWN: u8 = 0;
    pub const PLAYER_INPUT: u8 = 1;
    pub const SIMULATION_TICK: u8 = 2;
}

/// UseItem client prediction values.
pub mod client_prediction {
    pub const FAILURE: u8 = 0;
    pub const SUCCESS: u8 = 1;
}

/// Use-item transaction data (block placement, item use, block breaking).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UseItemTransactionData {
    /// varint32. See [`use_item_action`].
    pub action_type: i32,
    pub trigger_type: u8,
    pub block_position: BlockPos,
    /// u8 on the wire in protocol 2225 (gophertunnel `IntegerFunc(&BlockFace, Uint8)`); older
    /// protocols used varint32.
    pub block_face: u8,
    pub hotbar_slot: i32,
    pub hand: u8,
    pub held_item: ItemInstance,
    pub position: Vec3,
    pub clicked_position: Vec3,
    pub block_runtime_id: u32,
    pub client_prediction: u8,
    pub client_cooldown_state: u8,
}

impl UseItemTransactionData {
    pub fn read(r: &mut Reader<'_>) -> Result<UseItemTransactionData> {
        Ok(UseItemTransactionData {
            action_type: r.vari32()?,
            trigger_type: r.u8()?,
            block_position: r.block_pos()?,
            block_face: r.u8()?,
            hotbar_slot: r.vari32()?,
            hand: r.u8()?,
            held_item: ItemInstance::read(r)?,
            position: r.vec3()?,
            clicked_position: r.vec3()?,
            block_runtime_id: r.varu32()?,
            client_prediction: r.u8()?,
            client_cooldown_state: r.u8()?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.vari32(self.action_type);
        w.u8(self.trigger_type);
        w.block_pos(self.block_position);
        w.u8(self.block_face);
        w.vari32(self.hotbar_slot);
        w.u8(self.hand);
        self.held_item.encode(w);
        w.vec3(self.position);
        w.vec3(self.clicked_position);
        w.varu32(self.block_runtime_id);
        w.u8(self.client_prediction);
        w.u8(self.client_cooldown_state);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UseItemOnEntityTransactionData {
    pub target_entity_runtime_id: u64,
    /// 0 interact, 1 attack.
    pub action_type: i32,
    pub hotbar_slot: i32,
    pub hand: u8,
    pub held_item: ItemInstance,
    pub position: Vec3,
    pub clicked_position: Vec3,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReleaseItemTransactionData {
    /// 0 release, 1 consume.
    pub action_type: i32,
    pub hotbar_slot: i32,
    pub held_item: ItemInstance,
    pub head_position: Vec3,
    pub hand: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransactionData {
    Normal,
    Mismatch,
    UseItem(UseItemTransactionData),
    UseItemOnEntity(UseItemOnEntityTransactionData),
    ReleaseItem(ReleaseItemTransactionData),
}

impl TransactionData {
    pub fn type_id(&self) -> u32 {
        match self {
            TransactionData::Normal => 0,
            TransactionData::Mismatch => 1,
            TransactionData::UseItem(_) => 2,
            TransactionData::UseItemOnEntity(_) => 3,
            TransactionData::ReleaseItem(_) => 4,
        }
    }

    fn read(ty: u32, r: &mut Reader<'_>) -> Result<TransactionData> {
        Ok(match ty {
            0 => TransactionData::Normal,
            1 => TransactionData::Mismatch,
            2 => TransactionData::UseItem(UseItemTransactionData::read(r)?),
            3 => TransactionData::UseItemOnEntity(UseItemOnEntityTransactionData {
                target_entity_runtime_id: r.varu64()?,
                action_type: r.vari32()?,
                hotbar_slot: r.vari32()?,
                hand: r.u8()?,
                held_item: ItemInstance::read(r)?,
                position: r.vec3()?,
                clicked_position: r.vec3()?,
            }),
            4 => TransactionData::ReleaseItem(ReleaseItemTransactionData {
                action_type: r.vari32()?,
                hotbar_slot: r.vari32()?,
                held_item: ItemInstance::read(r)?,
                head_position: r.vec3()?,
                hand: r.u8()?,
            }),
            other => return invalid(format!("inventory transaction type {other}")),
        })
    }

    fn encode(&self, w: &mut Writer) {
        match self {
            TransactionData::Normal | TransactionData::Mismatch => {}
            TransactionData::UseItem(d) => d.encode(w),
            TransactionData::UseItemOnEntity(d) => {
                w.varu64(d.target_entity_runtime_id);
                w.vari32(d.action_type);
                w.vari32(d.hotbar_slot);
                w.u8(d.hand);
                d.held_item.encode(w);
                w.vec3(d.position);
                w.vec3(d.clicked_position);
            }
            TransactionData::ReleaseItem(d) => {
                w.vari32(d.action_type);
                w.vari32(d.hotbar_slot);
                d.held_item.encode(w);
                w.vec3(d.head_position);
                w.u8(d.hand);
            }
        }
    }
}

/// InventoryTransaction.
///
/// Item user data inside is kept raw (see [`ItemInstance`]), so decoding does not need the
/// shield item id; use [`ItemInstance::parse_user_data`] with the id from the session's
/// `ItemRegistry` to interpret it.
#[derive(Debug, Clone, PartialEq)]
pub struct InventoryTransaction {
    pub legacy_request_id: i32,
    /// Present when the "has legacy slots" bool is set. gophertunnel's writer derives that bool
    /// from the request id (`< -1` and even); we keep what was received.
    pub legacy_set_item_slots: Option<Vec<LegacySetItemSlot>>,
    pub actions: Vec<InventoryAction>,
    pub data: TransactionData,
}

impl Packet for InventoryTransaction {
    const ID: u32 = ids::INVENTORY_TRANSACTION;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let legacy_request_id = r.vari32()?;
        let legacy_set_item_slots = read_opt(r, |r| read_vec(r, 2, LegacySetItemSlot::read))?;
        let ty = r.varu32()?;
        let actions = read_vec(r, 10, InventoryAction::read)?;
        let data = TransactionData::read(ty, r)?;
        Ok(InventoryTransaction {
            legacy_request_id,
            legacy_set_item_slots,
            actions,
            data,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.vari32(self.legacy_request_id);
        write_opt(w, &self.legacy_set_item_slots, |w, v| {
            write_vec(w, v, |w, s| s.encode(w))
        });
        w.varu32(self.data.type_id());
        write_vec(w, &self.actions, |w, a| a.encode(w));
        self.data.encode(w);
    }
}

/// The item interaction inside PlayerAuthInput (gophertunnel `PlayerInventoryAction`): legacy
/// request id, optional legacy slots, actions, then use-item data.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerInventoryAction {
    pub legacy_request_id: i32,
    pub legacy_set_item_slots: Option<Vec<LegacySetItemSlot>>,
    pub actions: Vec<InventoryAction>,
    pub data: UseItemTransactionData,
}

impl PlayerInventoryAction {
    pub fn read(r: &mut Reader<'_>) -> Result<PlayerInventoryAction> {
        Ok(PlayerInventoryAction {
            legacy_request_id: r.vari32()?,
            legacy_set_item_slots: read_opt(r, |r| read_vec(r, 2, LegacySetItemSlot::read))?,
            actions: read_vec(r, 10, InventoryAction::read)?,
            data: UseItemTransactionData::read(r)?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.vari32(self.legacy_request_id);
        write_opt(w, &self.legacy_set_item_slots, |w, v| {
            write_vec(w, v, |w, s| s.encode(w))
        });
        write_vec(w, &self.actions, |w, a| a.encode(w));
        self.data.encode(w);
    }
}

// ---- item stack requests --------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StackRequestSlotInfo {
    pub container: FullContainerName,
    pub slot: u8,
    /// Fixed-width int32 on the wire.
    pub stack_network_id: i32,
}

impl StackRequestSlotInfo {
    fn read(r: &mut Reader<'_>) -> Result<StackRequestSlotInfo> {
        Ok(StackRequestSlotInfo {
            container: FullContainerName::read(r)?,
            slot: r.u8()?,
            stack_network_id: r.i32()?,
        })
    }

    fn encode(&self, w: &mut Writer) {
        self.container.encode(w);
        w.u8(self.slot);
        w.i32(self.stack_network_id);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ItemDescriptor {
    Invalid,
    Default { name: String, metadata: i32 },
    MoLang { expression: String, version: i16 },
    ItemTag { tag: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemDescriptorCount {
    /// Redundant type byte after the variant index; kept for exact round trips.
    pub legacy_type: u8,
    pub descriptor: ItemDescriptor,
    pub count: u16,
}

impl ItemDescriptorCount {
    fn read(r: &mut Reader<'_>) -> Result<ItemDescriptorCount> {
        let variant = r.varu32()?;
        let legacy_type = r.u8()?;
        let descriptor = match variant {
            0 => ItemDescriptor::Invalid,
            1 => ItemDescriptor::Default {
                name: r.string()?,
                metadata: r.vari32()?,
            },
            2 => ItemDescriptor::MoLang {
                expression: r.string()?,
                version: r.i16()?,
            },
            3 => ItemDescriptor::ItemTag { tag: r.string()? },
            other => return invalid(format!("item descriptor type {other}")),
        };
        Ok(ItemDescriptorCount {
            legacy_type,
            descriptor,
            count: r.u16()?,
        })
    }

    fn encode(&self, w: &mut Writer) {
        let variant = match &self.descriptor {
            ItemDescriptor::Invalid => 0,
            ItemDescriptor::Default { .. } => 1,
            ItemDescriptor::MoLang { .. } => 2,
            ItemDescriptor::ItemTag { .. } => 3,
        };
        w.varu32(variant);
        w.u8(self.legacy_type);
        match &self.descriptor {
            ItemDescriptor::Invalid => {}
            ItemDescriptor::Default { name, metadata } => {
                w.string(name);
                w.vari32(*metadata);
            }
            ItemDescriptor::MoLang {
                expression,
                version,
            } => {
                w.string(expression);
                w.i16(*version);
            }
            ItemDescriptor::ItemTag { tag } => w.string(tag),
        }
        w.u16(self.count);
    }
}

/// Descriptor-based item used by the deprecated craft-results action.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StackRequestItem {
    /// Redundant variant byte; kept for exact round trips.
    pub legacy_variant: u8,
    /// Empty for the "invalid" (no item) variant.
    pub identifier: String,
    pub metadata: i32,
    pub count: i16,
    pub block_runtime_id: u32,
    /// Raw user data (shield rule: `identifier == "minecraft:shield"`).
    pub user_data: Vec<u8>,
}

impl StackRequestItem {
    fn read(r: &mut Reader<'_>) -> Result<StackRequestItem> {
        let variant = r.varu32()?;
        let legacy_variant = r.u8()?;
        let (identifier, metadata) = match variant {
            0 => (String::new(), 0),
            1 => (r.string()?, r.vari32()?),
            other => return invalid(format!("stack request item descriptor {other}")),
        };
        Ok(StackRequestItem {
            legacy_variant,
            identifier,
            metadata,
            count: r.i16()?,
            block_runtime_id: r.varu32()?,
            user_data: r.bytes()?.to_vec(),
        })
    }

    fn encode(&self, w: &mut Writer) {
        let has = !self.identifier.is_empty();
        w.varu32(has as u32);
        w.u8(self.legacy_variant);
        if has {
            w.string(&self.identifier);
            w.vari32(self.metadata);
        }
        w.i16(self.count);
        w.varu32(self.block_runtime_id);
        w.bytes(&self.user_data);
    }
}

/// Stack request action kinds. Action type ids follow gophertunnel's `StackRequestAction*`
/// constants; on the wire a variant index is sent which skips the two never-sent container
/// actions (ids 7 and 8), followed by the real id as a byte.
#[derive(Debug, Clone, PartialEq)]
pub enum StackAction {
    Take {
        count: u8,
        source: StackRequestSlotInfo,
        destination: StackRequestSlotInfo,
    },
    Place {
        count: u8,
        source: StackRequestSlotInfo,
        destination: StackRequestSlotInfo,
    },
    Swap {
        source: StackRequestSlotInfo,
        destination: StackRequestSlotInfo,
    },
    Drop {
        count: u8,
        source: StackRequestSlotInfo,
        randomly: bool,
    },
    Destroy {
        count: u8,
        source: StackRequestSlotInfo,
    },
    Consume {
        count: u8,
        source: StackRequestSlotInfo,
    },
    Create {
        results_slot: u8,
    },
    LabTableCombine,
    BeaconPayment {
        primary_effect: i32,
        secondary_effect: i32,
    },
    MineBlock {
        hotbar_slot: i32,
        predicted_durability: i32,
        stack_network_id: i32,
    },
    CraftRecipe {
        recipe_network_id: u32,
        number_of_crafts: u8,
    },
    CraftRecipeAuto {
        recipe_network_id: u32,
        number_of_crafts: u8,
        ingredients: Vec<ItemDescriptorCount>,
    },
    CraftCreative {
        creative_item_network_id: u32,
        number_of_crafts: u8,
    },
    CraftRecipeOptional {
        recipe_network_id: u32,
        filter_string_index: i32,
    },
    CraftGrindstone {
        recipe_network_id: i32,
        number_of_crafts: u8,
        cost: i32,
    },
    CraftLoom {
        pattern: String,
        times_crafted: u8,
    },
    CraftReserved {
        reserved_id: String,
        number_of_crafts: u8,
    },
    CraftNonImplemented,
    CraftResultsDeprecated {
        result_items: Vec<StackRequestItem>,
        times_crafted: u8,
    },
}

impl StackAction {
    /// gophertunnel action type id.
    pub fn type_id(&self) -> u8 {
        match self {
            StackAction::Take { .. } => 0,
            StackAction::Place { .. } => 1,
            StackAction::Swap { .. } => 2,
            StackAction::Drop { .. } => 3,
            StackAction::Destroy { .. } => 4,
            StackAction::Consume { .. } => 5,
            StackAction::Create { .. } => 6,
            StackAction::LabTableCombine => 9,
            StackAction::BeaconPayment { .. } => 10,
            StackAction::MineBlock { .. } => 11,
            StackAction::CraftRecipe { .. } => 12,
            StackAction::CraftRecipeAuto { .. } => 13,
            StackAction::CraftCreative { .. } => 14,
            StackAction::CraftRecipeOptional { .. } => 15,
            StackAction::CraftGrindstone { .. } => 16,
            StackAction::CraftLoom { .. } => 17,
            StackAction::CraftReserved { .. } => 18,
            StackAction::CraftNonImplemented => 19,
            StackAction::CraftResultsDeprecated { .. } => 20,
        }
    }
}

fn variant_of(id: u8) -> u32 {
    if id > 8 { id as u32 - 2 } else { id as u32 }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StackRequestAction {
    /// The action id byte sent after the variant index (normally `action.type_id()`).
    pub legacy_id: u8,
    pub action: StackAction,
}

impl From<StackAction> for StackRequestAction {
    fn from(action: StackAction) -> Self {
        StackRequestAction {
            legacy_id: action.type_id(),
            action,
        }
    }
}

impl StackRequestAction {
    fn read(r: &mut Reader<'_>) -> Result<StackRequestAction> {
        let variant = r.varu32()?;
        let legacy_id = r.u8()?;
        if variant > variant_of(20) {
            return invalid(format!("stack request action variant {variant}"));
        }
        let id = if variant >= 7 { variant + 2 } else { variant };
        let slot = StackRequestSlotInfo::read;
        let action = match id {
            0 => StackAction::Take {
                count: r.u8()?,
                source: slot(r)?,
                destination: slot(r)?,
            },
            1 => StackAction::Place {
                count: r.u8()?,
                source: slot(r)?,
                destination: slot(r)?,
            },
            2 => StackAction::Swap {
                source: slot(r)?,
                destination: slot(r)?,
            },
            3 => StackAction::Drop {
                count: r.u8()?,
                source: slot(r)?,
                randomly: r.bool()?,
            },
            4 => StackAction::Destroy {
                count: r.u8()?,
                source: slot(r)?,
            },
            5 => StackAction::Consume {
                count: r.u8()?,
                source: slot(r)?,
            },
            6 => StackAction::Create {
                results_slot: r.u8()?,
            },
            9 => StackAction::LabTableCombine,
            10 => StackAction::BeaconPayment {
                primary_effect: r.vari32()?,
                secondary_effect: r.vari32()?,
            },
            11 => StackAction::MineBlock {
                hotbar_slot: r.vari32()?,
                predicted_durability: r.vari32()?,
                stack_network_id: r.i32()?,
            },
            12 => StackAction::CraftRecipe {
                recipe_network_id: r.varu32()?,
                number_of_crafts: r.u8()?,
            },
            13 => StackAction::CraftRecipeAuto {
                recipe_network_id: r.varu32()?,
                number_of_crafts: r.u8()?,
                ingredients: read_vec(r, 4, ItemDescriptorCount::read)?,
            },
            14 => StackAction::CraftCreative {
                creative_item_network_id: r.varu32()?,
                number_of_crafts: r.u8()?,
            },
            15 => StackAction::CraftRecipeOptional {
                recipe_network_id: r.varu32()?,
                filter_string_index: r.i32()?,
            },
            16 => StackAction::CraftGrindstone {
                recipe_network_id: r.i32()?,
                number_of_crafts: r.u8()?,
                cost: r.vari32()?,
            },
            17 => StackAction::CraftLoom {
                pattern: r.string()?,
                times_crafted: r.u8()?,
            },
            18 => StackAction::CraftReserved {
                reserved_id: r.string()?,
                number_of_crafts: r.u8()?,
            },
            19 => StackAction::CraftNonImplemented,
            20 => StackAction::CraftResultsDeprecated {
                result_items: read_vec(r, 5, StackRequestItem::read)?,
                times_crafted: r.u8()?,
            },
            _ => return invalid(format!("stack request action {id}")),
        };
        Ok(StackRequestAction { legacy_id, action })
    }

    fn encode(&self, w: &mut Writer) {
        w.varu32(variant_of(self.action.type_id()));
        w.u8(self.legacy_id);
        match &self.action {
            StackAction::Take {
                count,
                source,
                destination,
            }
            | StackAction::Place {
                count,
                source,
                destination,
            } => {
                w.u8(*count);
                source.encode(w);
                destination.encode(w);
            }
            StackAction::Swap {
                source,
                destination,
            } => {
                source.encode(w);
                destination.encode(w);
            }
            StackAction::Drop {
                count,
                source,
                randomly,
            } => {
                w.u8(*count);
                source.encode(w);
                w.bool(*randomly);
            }
            StackAction::Destroy { count, source } | StackAction::Consume { count, source } => {
                w.u8(*count);
                source.encode(w);
            }
            StackAction::Create { results_slot } => w.u8(*results_slot),
            StackAction::LabTableCombine | StackAction::CraftNonImplemented => {}
            StackAction::BeaconPayment {
                primary_effect,
                secondary_effect,
            } => {
                w.vari32(*primary_effect);
                w.vari32(*secondary_effect);
            }
            StackAction::MineBlock {
                hotbar_slot,
                predicted_durability,
                stack_network_id,
            } => {
                w.vari32(*hotbar_slot);
                w.vari32(*predicted_durability);
                w.i32(*stack_network_id);
            }
            StackAction::CraftRecipe {
                recipe_network_id,
                number_of_crafts,
            }
            | StackAction::CraftCreative {
                creative_item_network_id: recipe_network_id,
                number_of_crafts,
            } => {
                w.varu32(*recipe_network_id);
                w.u8(*number_of_crafts);
            }
            StackAction::CraftRecipeAuto {
                recipe_network_id,
                number_of_crafts,
                ingredients,
            } => {
                w.varu32(*recipe_network_id);
                w.u8(*number_of_crafts);
                write_vec(w, ingredients, |w, i| i.encode(w));
            }
            StackAction::CraftRecipeOptional {
                recipe_network_id,
                filter_string_index,
            } => {
                w.varu32(*recipe_network_id);
                w.i32(*filter_string_index);
            }
            StackAction::CraftGrindstone {
                recipe_network_id,
                number_of_crafts,
                cost,
            } => {
                w.i32(*recipe_network_id);
                w.u8(*number_of_crafts);
                w.vari32(*cost);
            }
            StackAction::CraftLoom {
                pattern,
                times_crafted,
            } => {
                w.string(pattern);
                w.u8(*times_crafted);
            }
            StackAction::CraftReserved {
                reserved_id,
                number_of_crafts,
            } => {
                w.string(reserved_id);
                w.u8(*number_of_crafts);
            }
            StackAction::CraftResultsDeprecated {
                result_items,
                times_crafted,
            } => {
                write_vec(w, result_items, |w, i| i.encode(w));
                w.u8(*times_crafted);
            }
        }
    }
}

/// One item stack request (gophertunnel `protocol.ItemStackRequest`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StackRequest {
    /// Client-chosen id; the real client uses decreasing negative odd numbers (-1, -3, ...).
    pub request_id: i32,
    pub actions: Vec<StackRequestAction>,
    pub filter_strings: Vec<String>,
    /// Fixed-width int32.
    pub filter_cause: i32,
}

impl StackRequest {
    pub fn read(r: &mut Reader<'_>) -> Result<StackRequest> {
        Ok(StackRequest {
            request_id: r.vari32()?,
            actions: read_vec(r, 2, StackRequestAction::read)?,
            filter_strings: read_vec(r, 1, |r| r.string())?,
            filter_cause: r.i32()?,
        })
    }

    pub fn encode(&self, w: &mut Writer) {
        w.vari32(self.request_id);
        write_vec(w, &self.actions, |w, a| a.encode(w));
        write_vec(w, &self.filter_strings, |w, s| w.string(s));
        w.i32(self.filter_cause);
    }

    /// Best effort, not verified against a captured 1.26.60 client: take `count` of a creative
    /// item into a hotbar slot. Mirrors what dragonfly expects from the vanilla client: a
    /// CraftCreative action followed by a Take from the created-output container (slot 50,
    /// stack network id = the request id) into the destination slot. The proxy should prefer
    /// replaying a sequence observed from the real client when one is available.
    pub fn creative_take(
        request_id: i32,
        creative_item_network_id: u32,
        count: u8,
        hotbar_slot: u8,
        destination_stack_network_id: i32,
    ) -> StackRequest {
        StackRequest {
            request_id,
            actions: vec![
                StackAction::CraftCreative {
                    creative_item_network_id,
                    number_of_crafts: 1,
                }
                .into(),
                StackAction::Take {
                    count,
                    source: StackRequestSlotInfo {
                        container: FullContainerName {
                            container_id: container::CREATED_OUTPUT,
                            dynamic_container_id: None,
                        },
                        slot: 50,
                        stack_network_id: request_id,
                    },
                    destination: StackRequestSlotInfo {
                        container: FullContainerName {
                            container_id: container::HOTBAR,
                            dynamic_container_id: None,
                        },
                        slot: hotbar_slot,
                        stack_network_id: destination_stack_network_id,
                    },
                }
                .into(),
            ],
            filter_strings: Vec::new(),
            filter_cause: 0,
        }
    }
}

/// ItemStackRequest packet. Best effort: the full action set decodes and round-trips, but only the
/// creative take path ([`StackRequest::creative_take`]) is intended for injection.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemStackRequest {
    pub requests: Vec<StackRequest>,
}

impl Packet for ItemStackRequest {
    const ID: u32 = ids::ITEM_STACK_REQUEST;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ItemStackRequest {
            requests: read_vec(r, 7, StackRequest::read)?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        write_vec(w, &self.requests, |w, s| s.encode(w));
    }
}
