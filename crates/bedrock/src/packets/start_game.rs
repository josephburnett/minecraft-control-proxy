//! StartGame and ItemRegistry.
//!
//! In protocol 2225 StartGame no longer carries the item table (it moved to the `ItemRegistry`
//! packet, sent right after StartGame) nor the vanilla block palette; blocks are identified by
//! hashed network ids when `use_block_network_id_hashes` is set. Server-authoritative movement
//! is no longer a StartGame field either (all movement is server-authoritative); what remains is
//! [`PlayerMovementSettings`].

use super::types::{read_nbt, write_nbt};
use super::{Packet, ids, read_opt, read_vec, read_vec_u32, write_opt, write_vec, write_vec_u32};
use crate::codec::{BlockPos, Reader, Result, Vec3, Writer, invalid};
use crate::nbt::Compound;

#[derive(Debug, Clone, PartialEq)]
pub enum GameRuleValue {
    None,
    Bool(bool),
    /// Fixed-width u32.
    Int(u32),
    Float(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct GameRule {
    pub name: String,
    pub can_be_modified_by_player: bool,
    pub value: GameRuleValue,
}

impl GameRule {
    fn read(r: &mut Reader<'_>) -> Result<GameRule> {
        let name = r.string()?;
        let can_be_modified_by_player = r.bool()?;
        let value = match r.varu32()? {
            0 => GameRuleValue::None,
            1 => GameRuleValue::Bool(r.bool()?),
            2 => GameRuleValue::Int(r.u32()?),
            3 => GameRuleValue::Float(r.f32()?),
            t => return invalid(format!("game rule type {t}")),
        };
        Ok(GameRule {
            name,
            can_be_modified_by_player,
            value,
        })
    }

    fn encode(&self, w: &mut Writer) {
        w.string(&self.name);
        w.bool(self.can_be_modified_by_player);
        match self.value {
            GameRuleValue::None => w.varu32(0),
            GameRuleValue::Bool(b) => {
                w.varu32(1);
                w.bool(b);
            }
            GameRuleValue::Int(v) => {
                w.varu32(2);
                w.u32(v);
            }
            GameRuleValue::Float(v) => {
                w.varu32(3);
                w.f32(v);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerMovementSettings {
    pub rewind_history_size: i32,
    pub server_authoritative_block_breaking: bool,
}

/// Custom block definition (vanilla blocks are not listed).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BlockEntry {
    pub name: String,
    pub properties: Compound,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GatheringJoinInfo {
    pub experience_id: uuid::Uuid,
    pub experience_name: String,
    pub experience_world_id: Option<uuid::Uuid>,
    pub experience_world_name: Option<String>,
    pub creator_id: String,
    pub target_id: Option<uuid::Uuid>,
    pub scenario_id: Option<String>,
    pub server_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ServerJoinInformation {
    pub gathering_join_info: Option<GatheringJoinInfo>,
    /// (store id, store name)
    pub store_entry_point_info: Option<(String, String)>,
    /// Some(rich presence id option) when presence info is present.
    pub presence_info: Option<Option<String>>,
}

impl ServerJoinInformation {
    fn read(r: &mut Reader<'_>) -> Result<ServerJoinInformation> {
        Ok(ServerJoinInformation {
            gathering_join_info: read_opt(r, |r| {
                Ok(GatheringJoinInfo {
                    experience_id: r.uuid()?,
                    experience_name: r.string()?,
                    experience_world_id: read_opt(r, |r| r.uuid())?,
                    experience_world_name: read_opt(r, |r| r.string())?,
                    creator_id: r.string()?,
                    target_id: read_opt(r, |r| r.uuid())?,
                    scenario_id: read_opt(r, |r| r.string())?,
                    server_id: read_opt(r, |r| r.string())?,
                })
            })?,
            store_entry_point_info: read_opt(r, |r| Ok((r.string()?, r.string()?)))?,
            presence_info: read_opt(r, |r| read_opt(r, |r| r.string()))?,
        })
    }

    fn encode(&self, w: &mut Writer) {
        write_opt(w, &self.gathering_join_info, |w, g| {
            w.uuid(&g.experience_id);
            w.string(&g.experience_name);
            write_opt(w, &g.experience_world_id, |w, v| w.uuid(v));
            write_opt(w, &g.experience_world_name, |w, v| w.string(v));
            w.string(&g.creator_id);
            write_opt(w, &g.target_id, |w, v| w.uuid(v));
            write_opt(w, &g.scenario_id, |w, v| w.string(v));
            write_opt(w, &g.server_id, |w, v| w.string(v));
        });
        write_opt(w, &self.store_entry_point_info, |w, (a, b)| {
            w.string(a);
            w.string(b);
        });
        write_opt(w, &self.presence_info, |w, p| {
            write_opt(w, p, |w, v| w.string(v))
        });
    }
}

/// StartGame, decoded in full (protocol 2225 field order from gophertunnel).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StartGame {
    pub entity_unique_id: i64,
    pub entity_runtime_id: u64,
    pub player_game_mode: i32,
    pub player_position: Vec3,
    pub pitch: f32,
    pub yaw: f32,
    pub world_seed: i64,
    pub spawn_biome_type: i16,
    pub user_defined_biome_name: String,
    pub dimension: i32,
    pub generator: i32,
    pub world_game_mode: i32,
    pub hardcore: bool,
    pub difficulty: i32,
    pub world_spawn: BlockPos,
    pub achievements_disabled: bool,
    pub editor_world_type: i32,
    pub created_in_editor: bool,
    pub exported_from_editor: bool,
    pub editor_level_migration_version: i8,
    pub day_cycle_lock_time: i32,
    pub education_edition_offer: u32,
    pub education_features_enabled: bool,
    pub education_product_id: String,
    pub rain_level: f32,
    pub lightning_level: f32,
    pub confirmed_platform_locked_content: bool,
    pub multi_player_game: bool,
    pub lan_broadcast_enabled: bool,
    pub xbl_broadcast_mode: i32,
    pub platform_broadcast_mode: i32,
    pub commands_enabled: bool,
    pub texture_pack_required: bool,
    pub game_rules: Vec<GameRule>,
    /// (name, enabled); u32 LE length prefix.
    pub experiments: Vec<(String, bool)>,
    pub experiments_previously_toggled: bool,
    pub bonus_chest_enabled: bool,
    pub start_with_map_enabled: bool,
    pub player_permissions: u8,
    pub server_chunk_tick_radius: i32,
    pub has_locked_behaviour_pack: bool,
    pub has_locked_texture_pack: bool,
    pub from_locked_world_template: bool,
    pub msa_gamer_tags_only: bool,
    pub from_world_template: bool,
    pub world_template_settings_locked: bool,
    pub only_spawn_v1_villagers: bool,
    pub persona_disabled: bool,
    pub custom_skins_disabled: bool,
    pub emote_chat_muted: bool,
    pub base_game_version: String,
    pub limited_world_width: i32,
    pub limited_world_depth: i32,
    pub new_nether: bool,
    /// (button name, link URI)
    pub education_shared_resource_uri: (String, String),
    pub force_experimental_gameplay: Option<bool>,
    pub chat_restriction_level: u8,
    pub disable_player_interactions: bool,
    pub server_editor_connection_policy: i32,
    pub allow_anonymous_block_drops_in_editor_worlds: bool,
    pub level_id: String,
    pub world_name: String,
    pub template_content_identity: String,
    pub trial: bool,
    pub player_movement_settings: PlayerMovementSettings,
    pub time: i64,
    pub enchantment_seed: i32,
    pub blocks: Vec<BlockEntry>,
    pub multi_player_correlation_id: String,
    pub server_authoritative_inventory: bool,
    pub game_version: String,
    pub property_data: Compound,
    pub server_block_state_checksum: u64,
    pub world_template_id: uuid::Uuid,
    pub client_side_generation: bool,
    /// Runtime ids in chunks/UpdateBlock are FNV hashes of the block state (see `chunk`).
    pub use_block_network_id_hashes: bool,
    pub server_authoritative_sound: bool,
    pub server_join_information: Option<ServerJoinInformation>,
    pub server_id: String,
    pub scenario_id: String,
    pub world_id: String,
    pub owner_id: String,
}

impl Packet for StartGame {
    const ID: u32 = ids::START_GAME;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(StartGame {
            entity_unique_id: r.vari64()?,
            entity_runtime_id: r.varu64()?,
            player_game_mode: r.vari32()?,
            player_position: r.vec3()?,
            pitch: r.f32()?,
            yaw: r.f32()?,
            world_seed: r.i64()?,
            spawn_biome_type: r.i16()?,
            user_defined_biome_name: r.string()?,
            dimension: r.vari32()?,
            generator: r.vari32()?,
            world_game_mode: r.vari32()?,
            hardcore: r.bool()?,
            difficulty: r.vari32()?,
            world_spawn: r.block_pos()?,
            achievements_disabled: r.bool()?,
            editor_world_type: r.vari32()?,
            created_in_editor: r.bool()?,
            exported_from_editor: r.bool()?,
            editor_level_migration_version: r.i8()?,
            day_cycle_lock_time: r.vari32()?,
            education_edition_offer: r.varu32()?,
            education_features_enabled: r.bool()?,
            education_product_id: r.string()?,
            rain_level: r.f32()?,
            lightning_level: r.f32()?,
            confirmed_platform_locked_content: r.bool()?,
            multi_player_game: r.bool()?,
            lan_broadcast_enabled: r.bool()?,
            xbl_broadcast_mode: r.vari32()?,
            platform_broadcast_mode: r.vari32()?,
            commands_enabled: r.bool()?,
            texture_pack_required: r.bool()?,
            game_rules: read_vec(r, 3, GameRule::read)?,
            experiments: read_vec_u32(r, 2, |r| Ok((r.string()?, r.bool()?)))?,
            experiments_previously_toggled: r.bool()?,
            bonus_chest_enabled: r.bool()?,
            start_with_map_enabled: r.bool()?,
            player_permissions: r.u8()?,
            server_chunk_tick_radius: r.i32()?,
            has_locked_behaviour_pack: r.bool()?,
            has_locked_texture_pack: r.bool()?,
            from_locked_world_template: r.bool()?,
            msa_gamer_tags_only: r.bool()?,
            from_world_template: r.bool()?,
            world_template_settings_locked: r.bool()?,
            only_spawn_v1_villagers: r.bool()?,
            persona_disabled: r.bool()?,
            custom_skins_disabled: r.bool()?,
            emote_chat_muted: r.bool()?,
            base_game_version: r.string()?,
            limited_world_width: r.i32()?,
            limited_world_depth: r.i32()?,
            new_nether: r.bool()?,
            education_shared_resource_uri: (r.string()?, r.string()?),
            force_experimental_gameplay: read_opt(r, |r| r.bool())?,
            chat_restriction_level: r.u8()?,
            disable_player_interactions: r.bool()?,
            server_editor_connection_policy: r.vari32()?,
            allow_anonymous_block_drops_in_editor_worlds: r.bool()?,
            level_id: r.string()?,
            world_name: r.string()?,
            template_content_identity: r.string()?,
            trial: r.bool()?,
            player_movement_settings: PlayerMovementSettings {
                rewind_history_size: r.vari32()?,
                server_authoritative_block_breaking: r.bool()?,
            },
            time: r.i64()?,
            enchantment_seed: r.vari32()?,
            blocks: read_vec(r, 2, |r| {
                Ok(BlockEntry {
                    name: r.string()?,
                    properties: read_nbt(r)?,
                })
            })?,
            multi_player_correlation_id: r.string()?,
            server_authoritative_inventory: r.bool()?,
            game_version: r.string()?,
            property_data: read_nbt(r)?,
            server_block_state_checksum: r.u64()?,
            world_template_id: r.uuid()?,
            client_side_generation: r.bool()?,
            use_block_network_id_hashes: r.bool()?,
            server_authoritative_sound: r.bool()?,
            server_join_information: read_opt(r, ServerJoinInformation::read)?,
            server_id: r.string()?,
            scenario_id: r.string()?,
            world_id: r.string()?,
            owner_id: r.string()?,
        })
    }

    fn encode(&self, w: &mut Writer) {
        w.vari64(self.entity_unique_id);
        w.varu64(self.entity_runtime_id);
        w.vari32(self.player_game_mode);
        w.vec3(self.player_position);
        w.f32(self.pitch);
        w.f32(self.yaw);
        w.i64(self.world_seed);
        w.i16(self.spawn_biome_type);
        w.string(&self.user_defined_biome_name);
        w.vari32(self.dimension);
        w.vari32(self.generator);
        w.vari32(self.world_game_mode);
        w.bool(self.hardcore);
        w.vari32(self.difficulty);
        w.block_pos(self.world_spawn);
        w.bool(self.achievements_disabled);
        w.vari32(self.editor_world_type);
        w.bool(self.created_in_editor);
        w.bool(self.exported_from_editor);
        w.i8(self.editor_level_migration_version);
        w.vari32(self.day_cycle_lock_time);
        w.varu32(self.education_edition_offer);
        w.bool(self.education_features_enabled);
        w.string(&self.education_product_id);
        w.f32(self.rain_level);
        w.f32(self.lightning_level);
        w.bool(self.confirmed_platform_locked_content);
        w.bool(self.multi_player_game);
        w.bool(self.lan_broadcast_enabled);
        w.vari32(self.xbl_broadcast_mode);
        w.vari32(self.platform_broadcast_mode);
        w.bool(self.commands_enabled);
        w.bool(self.texture_pack_required);
        write_vec(w, &self.game_rules, |w, g| g.encode(w));
        write_vec_u32(w, &self.experiments, |w, (n, e)| {
            w.string(n);
            w.bool(*e);
        });
        w.bool(self.experiments_previously_toggled);
        w.bool(self.bonus_chest_enabled);
        w.bool(self.start_with_map_enabled);
        w.u8(self.player_permissions);
        w.i32(self.server_chunk_tick_radius);
        w.bool(self.has_locked_behaviour_pack);
        w.bool(self.has_locked_texture_pack);
        w.bool(self.from_locked_world_template);
        w.bool(self.msa_gamer_tags_only);
        w.bool(self.from_world_template);
        w.bool(self.world_template_settings_locked);
        w.bool(self.only_spawn_v1_villagers);
        w.bool(self.persona_disabled);
        w.bool(self.custom_skins_disabled);
        w.bool(self.emote_chat_muted);
        w.string(&self.base_game_version);
        w.i32(self.limited_world_width);
        w.i32(self.limited_world_depth);
        w.bool(self.new_nether);
        w.string(&self.education_shared_resource_uri.0);
        w.string(&self.education_shared_resource_uri.1);
        write_opt(w, &self.force_experimental_gameplay, |w, b| w.bool(*b));
        w.u8(self.chat_restriction_level);
        w.bool(self.disable_player_interactions);
        w.vari32(self.server_editor_connection_policy);
        w.bool(self.allow_anonymous_block_drops_in_editor_worlds);
        w.string(&self.level_id);
        w.string(&self.world_name);
        w.string(&self.template_content_identity);
        w.bool(self.trial);
        w.vari32(self.player_movement_settings.rewind_history_size);
        w.bool(
            self.player_movement_settings
                .server_authoritative_block_breaking,
        );
        w.i64(self.time);
        w.vari32(self.enchantment_seed);
        write_vec(w, &self.blocks, |w, b| {
            w.string(&b.name);
            write_nbt(w, &b.properties);
        });
        w.string(&self.multi_player_correlation_id);
        w.bool(self.server_authoritative_inventory);
        w.string(&self.game_version);
        write_nbt(w, &self.property_data);
        w.u64(self.server_block_state_checksum);
        w.uuid(&self.world_template_id);
        w.bool(self.client_side_generation);
        w.bool(self.use_block_network_id_hashes);
        w.bool(self.server_authoritative_sound);
        write_opt(w, &self.server_join_information, |w, s| s.encode(w));
        w.string(&self.server_id);
        w.string(&self.scenario_id);
        w.string(&self.world_id);
        w.string(&self.owner_id);
    }
}

/// One item definition from ItemRegistry.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemEntry {
    pub name: String,
    /// Item network id (int16), as used by [`super::ItemInstance::network_id`].
    pub runtime_id: i16,
    pub component_based: bool,
    pub version: i32,
    pub data: Compound,
}

/// ItemRegistry: the item table (name -> network id), sent after StartGame.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemRegistry {
    pub items: Vec<ItemEntry>,
}

impl ItemRegistry {
    /// Network id of an item by name (e.g. `minecraft:shield`, needed to parse item user data).
    pub fn network_id(&self, name: &str) -> Option<i16> {
        self.items
            .iter()
            .find(|i| i.name == name)
            .map(|i| i.runtime_id)
    }
}

impl Packet for ItemRegistry {
    const ID: u32 = ids::ITEM_REGISTRY;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ItemRegistry {
            items: read_vec(r, 7, |r| {
                Ok(ItemEntry {
                    name: r.string()?,
                    runtime_id: r.i16()?,
                    component_based: r.bool()?,
                    version: r.vari32()?,
                    data: read_nbt(r)?,
                })
            })?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        write_vec(w, &self.items, |w, i| {
            w.string(&i.name);
            w.i16(i.runtime_id);
            w.bool(i.component_based);
            w.vari32(i.version);
            write_nbt(w, &i.data);
        });
    }
}
