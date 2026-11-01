//! Player-centric packets: chat, commands, movement, input, actions, titles.

use super::inventory::{PlayerInventoryAction, StackRequest};
use super::types::{Attribute, CommandOrigin};
use super::{Packet, ids, read_opt, read_vec, write_opt, write_vec};
use crate::codec::{BlockPos, Reader, Result, Vec2, Vec3, Writer, invalid};

/// Text types.
pub mod text_type {
    pub const RAW: u8 = 0;
    pub const CHAT: u8 = 1;
    pub const TRANSLATION: u8 = 2;
    pub const POPUP: u8 = 3;
    pub const JUKEBOX_POPUP: u8 = 4;
    pub const TIP: u8 = 5;
    pub const SYSTEM: u8 = 6;
    pub const WHISPER: u8 = 7;
    pub const ANNOUNCEMENT: u8 = 8;
    pub const OBJECT_WHISPER: u8 = 9;
    pub const OBJECT: u8 = 10;
    pub const OBJECT_ANNOUNCEMENT: u8 = 11;
}

/// Text categories (a redundant byte protocol 2225 puts before the text type).
pub mod text_category {
    pub const MESSAGE_ONLY: u8 = 0;
    pub const AUTHORED_MESSAGE: u8 = 1;
    pub const MESSAGE_WITH_PARAMETERS: u8 = 2;
}

/// Text message. Which of `source_name`/`parameters` are on the wire depends on `text_type`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Text {
    pub needs_translation: bool,
    /// Category byte as received; [`Text::category_for`] gives the value gophertunnel writes.
    pub category: u8,
    pub text_type: u8,
    pub source_name: String,
    pub message: String,
    pub parameters: Vec<String>,
    pub xuid: String,
    pub platform_chat_id: String,
    pub filtered_message: Option<String>,
}

impl Text {
    pub fn category_for(text_type: u8) -> u8 {
        use text_type::*;
        match text_type {
            RAW | TIP | SYSTEM | OBJECT_WHISPER | OBJECT_ANNOUNCEMENT | OBJECT => {
                text_category::MESSAGE_ONLY
            }
            CHAT | WHISPER | ANNOUNCEMENT => text_category::AUTHORED_MESSAGE,
            _ => text_category::MESSAGE_WITH_PARAMETERS,
        }
    }

    /// A chat message as the real client sends it.
    pub fn chat(source_name: &str, message: &str, xuid: &str) -> Text {
        Text {
            needs_translation: false,
            category: text_category::AUTHORED_MESSAGE,
            text_type: text_type::CHAT,
            source_name: source_name.into(),
            message: message.into(),
            parameters: Vec::new(),
            xuid: xuid.into(),
            platform_chat_id: String::new(),
            filtered_message: None,
        }
    }
}

impl Packet for Text {
    const ID: u32 = ids::TEXT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        use text_type::*;
        let needs_translation = r.bool()?;
        let category = r.u8()?;
        let ty = r.u8()?;
        let mut t = Text {
            needs_translation,
            category,
            text_type: ty,
            ..Text::default()
        };
        match ty {
            CHAT | WHISPER | ANNOUNCEMENT => {
                t.source_name = r.string()?;
                t.message = r.string()?;
            }
            RAW | TIP | SYSTEM | OBJECT | OBJECT_WHISPER | OBJECT_ANNOUNCEMENT => {
                t.message = r.string()?;
            }
            TRANSLATION | POPUP | JUKEBOX_POPUP => {
                t.message = r.string()?;
                t.parameters = read_vec(r, 1, |r| r.string())?;
            }
            // gophertunnel reads nothing type-specific for unknown types.
            _ => {}
        }
        t.xuid = r.string()?;
        t.platform_chat_id = r.string()?;
        t.filtered_message = read_opt(r, |r| r.string())?;
        Ok(t)
    }
    fn encode(&self, w: &mut Writer) {
        use text_type::*;
        w.bool(self.needs_translation);
        w.u8(self.category);
        w.u8(self.text_type);
        match self.text_type {
            CHAT | WHISPER | ANNOUNCEMENT => {
                w.string(&self.source_name);
                w.string(&self.message);
            }
            RAW | TIP | SYSTEM | OBJECT | OBJECT_WHISPER | OBJECT_ANNOUNCEMENT => {
                w.string(&self.message)
            }
            TRANSLATION | POPUP | JUKEBOX_POPUP => {
                w.string(&self.message);
                write_vec(w, &self.parameters, |w, s| w.string(s));
            }
            _ => {}
        }
        w.string(&self.xuid);
        w.string(&self.platform_chat_id);
        write_opt(w, &self.filtered_message, |w, s| w.string(s));
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CommandRequest {
    /// Includes the leading `/`.
    pub command_line: String,
    pub origin: CommandOrigin,
    pub internal: bool,
    /// Command version string (e.g. `"latest"` or a number as text; learn from the client).
    pub version: String,
}

impl Packet for CommandRequest {
    const ID: u32 = ids::COMMAND_REQUEST;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(CommandRequest {
            command_line: r.string()?,
            origin: CommandOrigin::read(r)?,
            internal: r.bool()?,
            version: r.string()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.string(&self.command_line);
        self.origin.encode(w);
        w.bool(self.internal);
        w.string(&self.version);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CommandOutputMessage {
    pub message: String,
    pub success: bool,
    pub parameters: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CommandOutput {
    pub origin: CommandOrigin,
    /// `"none"`, `"lastoutput"`, `"silent"`, `"alloutput"` or `"dataset"`.
    pub output_type: String,
    pub success_count: u32,
    pub messages: Vec<CommandOutputMessage>,
    pub data_set: Option<String>,
}

impl Packet for CommandOutput {
    const ID: u32 = ids::COMMAND_OUTPUT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let origin = CommandOrigin::read(r)?;
        let output_type = r.string()?;
        if !matches!(
            output_type.as_str(),
            "none" | "lastoutput" | "silent" | "alloutput" | "dataset"
        ) {
            return invalid(format!("command output type {output_type:?}"));
        }
        Ok(CommandOutput {
            origin,
            output_type,
            success_count: r.u32()?,
            messages: read_vec(r, 3, |r| {
                Ok(CommandOutputMessage {
                    message: r.string()?,
                    success: r.bool()?,
                    parameters: read_vec(r, 1, |r| r.string())?,
                })
            })?,
            data_set: read_opt(r, |r| r.string())?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        self.origin.encode(w);
        w.string(&self.output_type);
        w.u32(self.success_count);
        write_vec(w, &self.messages, |w, m| {
            w.string(&m.message);
            w.bool(m.success);
            write_vec(w, &m.parameters, |w, s| w.string(s));
        });
        write_opt(w, &self.data_set, |w, s| w.string(s));
    }
}

/// MovePlayer modes.
pub mod move_mode {
    pub const NORMAL: u8 = 0;
    pub const RESET: u8 = 1;
    pub const TELEPORT: u8 = 2;
    pub const ROTATION: u8 = 3;
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TeleportData {
    pub cause: i32,
    pub source_entity_type: i32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MovePlayer {
    pub entity_runtime_id: u64,
    /// Eye position.
    pub position: Vec3,
    pub pitch: f32,
    pub yaw: f32,
    pub head_yaw: f32,
    pub mode: u8,
    pub on_ground: bool,
    pub ridden_entity_runtime_id: u64,
    /// Optional in protocol 2225 (previously present only for teleport mode).
    pub teleport: Option<TeleportData>,
    pub tick: u64,
}

impl Packet for MovePlayer {
    const ID: u32 = ids::MOVE_PLAYER;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MovePlayer {
            entity_runtime_id: r.varu64()?,
            position: r.vec3()?,
            pitch: r.f32()?,
            yaw: r.f32()?,
            head_yaw: r.f32()?,
            mode: r.u8()?,
            on_ground: r.bool()?,
            ridden_entity_runtime_id: r.varu64()?,
            teleport: read_opt(r, |r| {
                Ok(TeleportData {
                    cause: r.i32()?,
                    source_entity_type: r.i32()?,
                })
            })?,
            tick: r.varu64()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.varu64(self.entity_runtime_id);
        w.vec3(self.position);
        w.f32(self.pitch);
        w.f32(self.yaw);
        w.f32(self.head_yaw);
        w.u8(self.mode);
        w.bool(self.on_ground);
        w.varu64(self.ridden_entity_runtime_id);
        write_opt(w, &self.teleport, |w, t| {
            w.i32(t.cause);
            w.i32(t.source_entity_type);
        });
        w.varu64(self.tick);
    }
}

/// PlayerAuthInput input flag indices (gophertunnel `InputFlag*`).
pub mod input_flag {
    pub const ASCEND: i32 = 0;
    pub const DESCEND: i32 = 1;
    pub const JUMP_DOWN: i32 = 3;
    pub const SPRINT_DOWN: i32 = 4;
    pub const JUMPING: i32 = 6;
    pub const SNEAKING: i32 = 8;
    pub const SNEAK_DOWN: i32 = 9;
    pub const UP: i32 = 10;
    pub const DOWN: i32 = 11;
    pub const LEFT: i32 = 12;
    pub const RIGHT: i32 = 13;
    pub const SPRINTING: i32 = 20;
    pub const START_SPRINTING: i32 = 25;
    pub const STOP_SPRINTING: i32 = 26;
    pub const START_SNEAKING: i32 = 27;
    pub const STOP_SNEAKING: i32 = 28;
    pub const START_GLIDING: i32 = 32;
    pub const STOP_GLIDING: i32 = 33;
    pub const PERFORM_ITEM_INTERACTION: i32 = 34;
    pub const PERFORM_BLOCK_ACTIONS: i32 = 35;
    pub const PERFORM_ITEM_STACK_REQUEST: i32 = 36;
    pub const HANDLED_TELEPORT: i32 = 37;
    pub const MISSED_SWING: i32 = 39;
    pub const START_FLYING: i32 = 42;
    pub const STOP_FLYING: i32 = 43;
    pub const CLIENT_PREDICTED_VEHICLE: i32 = 45;
    pub const START_USING_ITEM: i32 = 53;
    pub const INTERNAL_UPDATE: i32 = 65;
    /// Number of flags known to protocol 2225; ids at or above are rejected.
    pub const COUNT: i32 = 66;
}

/// A block action inside PlayerAuthInput (server-authoritative block breaking).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PlayerBlockAction {
    /// One of the PlayerAction action types.
    pub action: i32,
    /// Always present in protocol 2225 (older protocols omitted it for some actions).
    pub block_pos: BlockPos,
    pub face: i32,
}

/// PlayerAuthInput, sent every client tick in server-authoritative movement.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerAuthInput {
    pub pitch: f32,
    pub yaw: f32,
    /// Eye position.
    pub position: Vec3,
    pub move_vector: Vec2,
    pub head_yaw: f32,
    /// Set input flags as a list of flag ids, in wire order (protocol 2225 replaced the bitset
    /// with a list). See [`input_flag`].
    pub input_flags: Vec<i32>,
    pub input_mode: u32,
    pub play_mode: u32,
    pub interaction_model: i32,
    pub interact_pitch: f32,
    pub interact_yaw: f32,
    pub tick: u64,
    pub delta: Vec3,
    pub item_interaction: Option<PlayerInventoryAction>,
    pub item_stack_request: Option<StackRequest>,
    pub block_actions: Option<Vec<PlayerBlockAction>>,
    pub vehicle_rotation: Option<Vec2>,
    pub client_predicted_vehicle: Option<i64>,
    pub analogue_move_vector: Vec2,
    pub camera_orientation: Vec3,
    pub raw_move_vector: Vec2,
}

impl PlayerAuthInput {
    pub fn has_flag(&self, flag: i32) -> bool {
        self.input_flags.contains(&flag)
    }
}

impl Packet for PlayerAuthInput {
    const ID: u32 = ids::PLAYER_AUTH_INPUT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let pitch = r.f32()?;
        let yaw = r.f32()?;
        let position = r.vec3()?;
        let move_vector = r.vec2()?;
        let head_yaw = r.f32()?;
        let n = r.varu32()?;
        if n > input_flag::COUNT as u32 {
            return invalid("player auth input: too many flags");
        }
        let mut input_flags = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let id = r.vari32()?;
            if !(0..input_flag::COUNT).contains(&id) {
                return invalid(format!("player auth input: unknown flag {id}"));
            }
            if input_flags.contains(&id) {
                return invalid(format!("player auth input: duplicate flag {id}"));
            }
            input_flags.push(id);
        }
        Ok(PlayerAuthInput {
            pitch,
            yaw,
            position,
            move_vector,
            head_yaw,
            input_flags,
            input_mode: r.varu32()?,
            play_mode: r.varu32()?,
            interaction_model: r.vari32()?,
            interact_pitch: r.f32()?,
            interact_yaw: r.f32()?,
            tick: r.varu64()?,
            delta: r.vec3()?,
            item_interaction: read_opt(r, PlayerInventoryAction::read)?,
            item_stack_request: read_opt(r, StackRequest::read)?,
            block_actions: read_opt(r, |r| {
                read_vec(r, 5, |r| {
                    Ok(PlayerBlockAction {
                        action: r.vari32()?,
                        block_pos: r.block_pos()?,
                        face: r.vari32()?,
                    })
                })
            })?,
            vehicle_rotation: read_opt(r, |r| r.vec2())?,
            client_predicted_vehicle: read_opt(r, |r| r.vari64())?,
            analogue_move_vector: r.vec2()?,
            camera_orientation: r.vec3()?,
            raw_move_vector: r.vec2()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.f32(self.pitch);
        w.f32(self.yaw);
        w.vec3(self.position);
        w.vec2(self.move_vector);
        w.f32(self.head_yaw);
        write_vec(w, &self.input_flags, |w, f| w.vari32(*f));
        w.varu32(self.input_mode);
        w.varu32(self.play_mode);
        w.vari32(self.interaction_model);
        w.f32(self.interact_pitch);
        w.f32(self.interact_yaw);
        w.varu64(self.tick);
        w.vec3(self.delta);
        write_opt(w, &self.item_interaction, |w, a| a.encode(w));
        write_opt(w, &self.item_stack_request, |w, s| s.encode(w));
        write_opt(w, &self.block_actions, |w, v| {
            write_vec(w, v, |w, a| {
                w.vari32(a.action);
                w.block_pos(a.block_pos);
                w.vari32(a.face);
            })
        });
        write_opt(w, &self.vehicle_rotation, |w, v| w.vec2(*v));
        write_opt(w, &self.client_predicted_vehicle, |w, v| w.vari64(*v));
        w.vec2(self.analogue_move_vector);
        w.vec3(self.camera_orientation);
        w.vec2(self.raw_move_vector);
    }
}

/// PlayerAction action types (gophertunnel `PlayerAction*`).
pub mod player_action {
    pub const START_BREAK: i32 = 0;
    pub const ABORT_BREAK: i32 = 1;
    pub const STOP_BREAK: i32 = 2;
    pub const GET_UPDATED_BLOCK: i32 = 3;
    pub const DROP_ITEM: i32 = 4;
    pub const START_SLEEPING: i32 = 5;
    pub const STOP_SLEEPING: i32 = 6;
    pub const RESPAWN: i32 = 7;
    pub const JUMP: i32 = 8;
    pub const START_SPRINT: i32 = 9;
    pub const STOP_SPRINT: i32 = 10;
    pub const START_SNEAK: i32 = 11;
    pub const STOP_SNEAK: i32 = 12;
    pub const CREATIVE_PLAYER_DESTROY_BLOCK: i32 = 13;
    pub const DIMENSION_CHANGE_DONE: i32 = 14;
    pub const START_GLIDE: i32 = 15;
    pub const STOP_GLIDE: i32 = 16;
    pub const BUILD_DENIED: i32 = 17;
    pub const CRACK_BREAK: i32 = 18;
    pub const CHANGE_SKIN: i32 = 19;
    pub const SET_ENCHANTMENT_SEED: i32 = 20;
    pub const START_SWIMMING: i32 = 21;
    pub const STOP_SWIMMING: i32 = 22;
    pub const START_SPIN_ATTACK: i32 = 23;
    pub const STOP_SPIN_ATTACK: i32 = 24;
    pub const INTERACT_WITH_BLOCK: i32 = 25;
    pub const PREDICT_DESTROY_BLOCK: i32 = 26;
    pub const CONTINUE_DESTROY_BLOCK: i32 = 27;
    pub const START_ITEM_USE_ON: i32 = 28;
    pub const STOP_ITEM_USE_ON: i32 = 29;
    pub const HANDLED_TELEPORT: i32 = 30;
    pub const MISSED_SWING: i32 = 31;
    pub const START_CRAWLING: i32 = 32;
    pub const STOP_CRAWLING: i32 = 33;
    pub const START_FLYING: i32 = 34;
    pub const STOP_FLYING: i32 = 35;
    pub const RECEIVED_SERVER_DATA: i32 = 36;
    pub const START_USING_ITEM: i32 = 37;
    pub const INTERNAL_UPDATE: i32 = 38;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerAction {
    pub entity_runtime_id: u64,
    pub action_type: i32,
    pub block_position: BlockPos,
    pub result_position: BlockPos,
    pub block_face: i32,
}

impl Packet for PlayerAction {
    const ID: u32 = ids::PLAYER_ACTION;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PlayerAction {
            entity_runtime_id: r.varu64()?,
            action_type: r.vari32()?,
            block_position: r.block_pos()?,
            result_position: r.block_pos()?,
            block_face: r.vari32()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.varu64(self.entity_runtime_id);
        w.vari32(self.action_type);
        w.block_pos(self.block_position);
        w.block_pos(self.result_position);
        w.vari32(self.block_face);
    }
}

/// SetTitle action types.
pub mod title_action {
    pub const CLEAR: i32 = 0;
    pub const RESET: i32 = 1;
    pub const SET_TITLE: i32 = 2;
    pub const SET_SUBTITLE: i32 = 3;
    pub const ACTIONBAR_MESSAGE: i32 = 4;
    pub const SET_DURATIONS: i32 = 5;
    pub const TITLE_TEXT_OBJECT: i32 = 6;
    pub const SUBTITLE_TEXT_OBJECT: i32 = 7;
    pub const ACTIONBAR_TEXT_OBJECT: i32 = 8;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SetTitle {
    pub action_type: i32,
    pub text: String,
    pub fade_in_duration: i32,
    pub remain_duration: i32,
    pub fade_out_duration: i32,
    pub xuid: String,
    pub platform_online_id: String,
    pub filtered_message: String,
}

impl Packet for SetTitle {
    const ID: u32 = ids::SET_TITLE;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SetTitle {
            action_type: r.vari32()?,
            text: r.string()?,
            fade_in_duration: r.vari32()?,
            remain_duration: r.vari32()?,
            fade_out_duration: r.vari32()?,
            xuid: r.string()?,
            platform_online_id: r.string()?,
            filtered_message: r.string()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.vari32(self.action_type);
        w.string(&self.text);
        w.vari32(self.fade_in_duration);
        w.vari32(self.remain_duration);
        w.vari32(self.fade_out_duration);
        w.string(&self.xuid);
        w.string(&self.platform_online_id);
        w.string(&self.filtered_message);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SetHealth {
    pub health: i32,
}

impl Packet for SetHealth {
    const ID: u32 = ids::SET_HEALTH;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SetHealth {
            health: r.vari32()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.vari32(self.health);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UpdateAttributes {
    pub entity_runtime_id: u64,
    pub attributes: Vec<Attribute>,
    pub tick: u64,
}

impl Packet for UpdateAttributes {
    const ID: u32 = ids::UPDATE_ATTRIBUTES;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(UpdateAttributes {
            entity_runtime_id: r.varu64()?,
            attributes: read_vec(r, 25, Attribute::read)?,
            tick: r.varu64()?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.varu64(self.entity_runtime_id);
        write_vec(w, &self.attributes, |w, a| a.encode(w));
        w.varu64(self.tick);
    }
}

/// Interact action types.
pub mod interact_action {
    pub const LEAVE_VEHICLE: u8 = 3;
    pub const MOUSE_OVER_ENTITY: u8 = 4;
    pub const NPC_OPEN: u8 = 5;
    pub const OPEN_INVENTORY: u8 = 6;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Interact {
    pub action_type: u8,
    pub target_entity_runtime_id: u64,
    /// Optional in protocol 2225 (previously conditional on the action type).
    pub position: Option<Vec3>,
}

impl Packet for Interact {
    const ID: u32 = ids::INTERACT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Interact {
            action_type: r.u8()?,
            target_entity_runtime_id: r.varu64()?,
            position: read_opt(r, |r| r.vec3())?,
        })
    }
    fn encode(&self, w: &mut Writer) {
        w.u8(self.action_type);
        w.varu64(self.target_entity_runtime_id);
        write_opt(w, &self.position, |w, v| w.vec3(*v));
    }
}
