//! Observation: decoded copies of watched packets update the shared model.
//!
//! [`Shared`] is the per-proxy state behind the `Backend`: the core [`SnapshotStore`], [`World`]
//! and [`EventLog`], the session's block registry and item table, the player's inventory and
//! entity ids, pending command requests, and [`Learned`] conventions of the real client.
//!
//! The relay calls [`Shared::observe`] only for ids that [`is_watched`] accepts, with the
//! original packet slice. Observation decodes its own copy and never touches the bytes that are
//! forwarded. Decode errors are logged at debug level and counted; they never end a session.
//! Locks are held only to insert already decoded values (chunks are decoded under a read lock
//! of the block registry only).

use crate::chunk::{self, BlockRegistry, DimensionRange, SubChunkMode};
use crate::codec;
use crate::login::IdentityData;
use crate::packets::{self, Packet, ids, text_type};
use mccore::world::Section;
use mccore::{
    BlockPos, BlockState, Dimension, Entity, Event, EventLog, GameMode, ItemStack, PlayerInfo,
    Snapshot, SnapshotStore, Status, Vec3, World,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// Bedrock eye height: positions in PlayerAuthInput, MovePlayer and StartGame are eye positions.
pub const EYE_HEIGHT: f64 = 1.62;

/// How long an unanswered `run_command` request may claim a CommandOutput whose origin does not
/// name any request (servers that do not echo the origin).
pub const UNMATCHED_OUTPUT_WINDOW: Duration = Duration::from_secs(2);

/// Direction of a packet through the proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ClientToServer,
    ServerToClient,
}

/// Whether the relay should hand a packet to [`Shared::observe`]. Keep this a cheap match.
pub fn is_watched(dir: Direction, id: u32) -> bool {
    match dir {
        Direction::ClientToServer => matches!(
            id,
            ids::PLAYER_AUTH_INPUT
                | ids::INVENTORY_TRANSACTION
                | ids::MOB_EQUIPMENT
                | ids::TEXT
                | ids::COMMAND_REQUEST
                | ids::PLAYER_ACTION
        ),
        Direction::ServerToClient => matches!(
            id,
            ids::START_GAME
                | ids::ITEM_REGISTRY
                | ids::MOVE_PLAYER
                | ids::CHANGE_DIMENSION
                | ids::TEXT
                | ids::COMMAND_OUTPUT
                | ids::PLAYER_LIST
                | ids::ADD_PLAYER
                | ids::ADD_ACTOR
                | ids::REMOVE_ACTOR
                | ids::MOVE_ACTOR_ABSOLUTE
                | ids::MOVE_ACTOR_DELTA
                | ids::SET_TIME
                | ids::UPDATE_ATTRIBUTES
                | ids::SET_HEALTH
                | ids::INVENTORY_CONTENT
                | ids::INVENTORY_SLOT
                | ids::MOB_EQUIPMENT
                | ids::PLAYER_HOT_BAR
                | ids::UPDATE_BLOCK
                | ids::LEVEL_CHUNK
                | ids::SUB_CHUNK
                | ids::SET_TITLE
                | ids::RESPAWN
                | ids::DISCONNECT
        ),
    }
}

/// How the client formats `CommandOrigin.request_id` (learned from its own CommandRequests).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RequestIdFormat {
    /// Empty string. Default: gophertunnel documents the field as only non-empty for websocket
    /// (automation) origins, and Mojang documents no format for player origins.
    #[default]
    Empty,
    /// A fresh UUID (lowercase, hyphenated) per request.
    Uuid,
    /// A decimal counter; the next request uses last + 1.
    Counter(u64),
    /// Some other constant string, repeated verbatim.
    Verbatim(String),
}

impl RequestIdFormat {
    pub fn learn(s: &str) -> RequestIdFormat {
        if s.is_empty() {
            RequestIdFormat::Empty
        } else if uuid::Uuid::parse_str(s).is_ok() {
            RequestIdFormat::Uuid
        } else if let Ok(n) = s.parse::<u64>() {
            RequestIdFormat::Counter(n)
        } else {
            RequestIdFormat::Verbatim(s.to_string())
        }
    }

    /// Produce the next request id and advance counters.
    pub fn next_id(&mut self) -> String {
        match self {
            RequestIdFormat::Empty => String::new(),
            RequestIdFormat::Uuid => uuid::Uuid::new_v4().to_string(),
            RequestIdFormat::Counter(n) => {
                *n += 1;
                n.to_string()
            }
            RequestIdFormat::Verbatim(s) => s.clone(),
        }
    }
}

/// Conventions observed from the real client, mirrored by actions.
#[derive(Debug, Clone, Default)]
pub struct Learned {
    /// Origin of the client's last CommandRequest.
    pub command_origin: Option<packets::CommandOrigin>,
    /// `version` of the client's last CommandRequest.
    pub command_version: Option<String>,
    pub request_id_format: RequestIdFormat,
    /// Whether the client fills `player_unique_id` with its own unique id (else it was 0 or
    /// something we copy verbatim).
    pub command_player_id_is_own: bool,
    /// The client's last chat Text packet.
    pub chat: Option<packets::Text>,
    /// The client's last UseItem ClickBlock (InventoryTransaction form).
    pub use_item_click_block: Option<packets::UseItemTransactionData>,
    /// The client's last UseItem ClickAir (InventoryTransaction form).
    pub use_item_click_air: Option<packets::UseItemTransactionData>,
    /// The client's last item interaction carried inside PlayerAuthInput.
    pub auth_input_use_item: Option<packets::UseItemTransactionData>,
    /// Placement form the client used last (`true`: inside PlayerAuthInput).
    pub places_via_auth_input: Option<bool>,
    /// The client sent PlayerAction StartItemUseOn / StopItemUseOn.
    pub saw_start_item_use_on: bool,
    pub saw_stop_item_use_on: bool,
}

pub(crate) struct PendingCommand {
    pub uuid: uuid::Uuid,
    pub request_id: String,
    pub command: String,
    pub sent: Instant,
    pub tx: oneshot::Sender<packets::CommandOutput>,
}

/// Per-session state not covered by the core snapshot.
#[derive(Default)]
pub(crate) struct State {
    pub runtime_id: Option<u64>,
    pub unique_id: i64,
    pub dimension_id: i32,
    /// Last eye position the client reported (wire precision).
    pub eye_position: Option<codec::Vec3>,
    pub items: HashMap<i16, String>,
    pub item_ids: HashMap<String, i16>,
    /// Window id -> slots.
    pub inventory: HashMap<u32, Vec<packets::ItemInstance>>,
    pub held_slot: Option<u32>,
    /// What the client last reported holding (MobEquipment it sent), by hotbar slot.
    pub client_held: Option<(u32, packets::ItemInstance)>,
    pub entities: HashMap<u64, Entity>,
    pub unique_to_runtime: HashMap<i64, u64>,
    pub player_uuids: HashMap<uuid::Uuid, PlayerInfo>,
    /// Target position -> item name of client placements, to learn runtime ids from UpdateBlock.
    pub pending_place: HashMap<BlockPos, String>,
    pub pending_commands: Vec<PendingCommand>,
    /// Commands the client itself sent, by origin UUID (labels CommandOutput events).
    pub client_commands: HashMap<uuid::Uuid, String>,
    pub learned: Learned,
    /// Identity the connecting client logged in with.
    pub client_identity: Option<IdentityData>,
    pub last_block: Option<BlockPos>,
    pub level_name: String,
    pub world_spawn: Option<BlockPos>,
    pub chunk_cache_warned: bool,
}

/// Counters for diagnostics.
#[derive(Default, Debug)]
pub struct Stats {
    pub observed: AtomicU64,
    pub decode_errors: AtomicU64,
}

/// Shared per-proxy state.
pub struct Shared {
    pub snapshot: std::sync::Arc<SnapshotStore>,
    pub world: std::sync::Arc<World>,
    pub events: std::sync::Arc<EventLog>,
    pub registry: RwLock<BlockRegistry>,
    pub(crate) state: Mutex<State>,
    pub(crate) inject: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    pub stats: Stats,
}

impl Default for Shared {
    fn default() -> Self {
        Shared::new()
    }
}

fn v3(v: codec::Vec3) -> Vec3 {
    Vec3::new(v.x as f64, v.y as f64, v.z as f64)
}

fn feet(v: codec::Vec3) -> Vec3 {
    Vec3::new(v.x as f64, v.y as f64 - EYE_HEIGHT, v.z as f64)
}

fn bp(p: codec::BlockPos) -> BlockPos {
    BlockPos::new(p.x, p.y, p.z)
}

/// Offset of the neighbour on `face` (0 down, 1 up, 2 north/-z, 3 south/+z, 4 west/-x, 5 east/+x).
pub fn face_offset(face: u8) -> Option<(i32, i32, i32)> {
    Some(match face {
        0 => (0, -1, 0),
        1 => (0, 1, 0),
        2 => (0, 0, -1),
        3 => (0, 0, 1),
        4 => (-1, 0, 0),
        5 => (1, 0, 0),
        _ => return None,
    })
}

/// Resolve a translatable message with parameters: `%s`, `%d` and `%n$s` placeholders are
/// substituted; without placeholders the parameters are appended in parentheses.
pub fn format_message(message: &str, params: &[String]) -> String {
    if params.is_empty() {
        return message.to_string();
    }
    let mut out = String::with_capacity(message.len() + 16);
    let mut used = false;
    let mut next = 0usize;
    let mut chars = message.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let rest = &message[i + 1..];
        if rest.starts_with('s') || rest.starts_with('d') {
            chars.next();
            out.push_str(params.get(next).map(String::as_str).unwrap_or(""));
            next += 1;
            used = true;
            continue;
        }
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() {
            let after = &rest[digits.len()..];
            if after.starts_with("$s") || after.starts_with("$d") {
                let n: usize = digits.parse().unwrap_or(0);
                for _ in 0..digits.len() + 2 {
                    chars.next();
                }
                out.push_str(
                    n.checked_sub(1)
                        .and_then(|k| params.get(k))
                        .map(String::as_str)
                        .unwrap_or(""),
                );
                used = true;
                continue;
            }
        }
        out.push(c);
    }
    if !used {
        out.push_str(" (");
        out.push_str(&params.join(", "));
        out.push(')');
    }
    out
}

fn text_kind(t: u8) -> &'static str {
    match t {
        text_type::RAW => "raw",
        text_type::CHAT => "chat",
        text_type::TRANSLATION => "translation",
        text_type::POPUP => "popup",
        text_type::JUKEBOX_POPUP => "jukebox_popup",
        text_type::TIP => "tip",
        text_type::SYSTEM => "system",
        text_type::WHISPER => "whisper",
        text_type::ANNOUNCEMENT => "announcement",
        text_type::OBJECT_WHISPER => "object_whisper",
        text_type::OBJECT => "object",
        text_type::OBJECT_ANNOUNCEMENT => "object_announcement",
        _ => "unknown",
    }
}

fn game_mode(id: i32) -> Option<GameMode> {
    match id {
        0 => Some(GameMode::Survival),
        1 => Some(GameMode::Creative),
        2 => Some(GameMode::Adventure),
        3 | 6 => Some(GameMode::Spectator),
        _ => None,
    }
}

/// Liquids and air cannot be clicked to place against.
pub fn is_solid(b: &BlockState) -> bool {
    !b.is_air()
        && !matches!(
            b.name.as_str(),
            "minecraft:water"
                | "minecraft:flowing_water"
                | "minecraft:lava"
                | "minecraft:flowing_lava"
                | "minecraft:unknown"
                | "minecraft:structure_void"
                | "minecraft:light_block"
        )
        && !b.name.starts_with("minecraft:light_block_")
}

impl Shared {
    pub fn new() -> Shared {
        Shared {
            snapshot: std::sync::Arc::new(SnapshotStore::new(mccore::Edition::Bedrock)),
            world: std::sync::Arc::new(World::new()),
            events: std::sync::Arc::new(EventLog::default()),
            registry: RwLock::new(BlockRegistry::new(true)),
            state: Mutex::new(State::default()),
            inject: Mutex::new(None),
            stats: Stats::default(),
        }
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn registry_read(&self) -> std::sync::RwLockReadGuard<'_, BlockRegistry> {
        self.registry.read().unwrap_or_else(|e| e.into_inner())
    }

    fn registry_write(&self) -> std::sync::RwLockWriteGuard<'_, BlockRegistry> {
        self.registry.write().unwrap_or_else(|e| e.into_inner())
    }

    /// A copy of what was learned from the client.
    pub fn learned(&self) -> Learned {
        self.lock().learned.clone()
    }

    /// Change status and log it.
    pub fn set_status(&self, status: Status, detail: Option<String>) {
        let changed = self.snapshot.update(|s| {
            let changed = s.status != status;
            s.status = status;
            changed
        });
        if changed || detail.is_some() {
            self.events.push(Event::Status { status, detail });
        }
    }

    /// Forget everything about the last session.
    pub fn reset_session(&self, status: Status, detail: Option<String>) {
        self.snapshot.reset_session(status);
        self.world.clear();
        *self.registry_write() = BlockRegistry::new(true);
        let pending = {
            let mut st = self.lock();
            std::mem::take(&mut *st).pending_commands
        };
        drop(pending); // waiting run_command calls see their sender dropped
        *self.inject.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.events.push(Event::Status { status, detail });
    }

    /// Record the identities of a new session.
    pub fn begin_session(&self, client: &IdentityData, upstream: &IdentityData, server: &str) {
        self.lock().client_identity = Some(client.clone());
        self.snapshot.update(|s| {
            s.player_name = Some(upstream.display_name.clone());
            s.player_id = Some(if upstream.xuid.is_empty() {
                upstream.identity.clone()
            } else {
                upstream.xuid.clone()
            });
            s.server = Some(server.to_string());
        });
    }

    /// Snapshot with the entity and inventory views filled in.
    pub fn full_snapshot(&self) -> Snapshot {
        let mut snap = self.snapshot.get();
        let st = self.lock();
        let mut entities: Vec<Entity> = st.entities.values().cloned().collect();
        entities.sort_by_key(|e| e.id);
        snap.entities = entities;
        let mut inv = Vec::new();
        if let Some(slots) = st.inventory.get(&packets::window::INVENTORY) {
            for (i, it) in slots.iter().enumerate() {
                if !it.is_empty() {
                    inv.push(ItemStack {
                        slot: i as u32,
                        item: st.item_name(it.network_id),
                        count: it.count as u32,
                    });
                }
            }
        }
        snap.inventory = inv;
        snap.held_slot = st.held_slot;
        snap
    }

    /// Observe one packet (header included). Never panics; decode errors are counted.
    pub fn observe(&self, dir: Direction, id: u32, packet: &[u8]) {
        self.stats.observed.fetch_add(1, Ordering::Relaxed);
        let body = match packets::split_header(packet) {
            Ok((_, b)) => b,
            Err(e) => return self.decode_error(id, &e),
        };
        let r = match dir {
            Direction::ClientToServer => self.observe_client(id, body),
            Direction::ServerToClient => self.observe_server(id, body),
        };
        if let Err(e) = r {
            self.decode_error(id, &e);
        }
    }

    fn decode_error(&self, id: u32, e: &codec::Error) {
        self.stats.decode_errors.fetch_add(1, Ordering::Relaxed);
        log::debug!(
            "observe: cannot decode {} ({id}): {e}",
            ids::name(id).unwrap_or("unknown")
        );
    }

    fn observe_client(&self, id: u32, body: &[u8]) -> codec::Result<()> {
        match id {
            ids::PLAYER_AUTH_INPUT => {
                let p = packets::PlayerAuthInput::decode_prefix(body)?;
                if p.has_flag(packets::input_flag::PERFORM_ITEM_INTERACTION)
                    && let Some(a) = &p.item_interaction
                {
                    let mut st = self.lock();
                    st.learned.auth_input_use_item = Some(a.data.clone());
                    if a.data.action_type == packets::use_item_action::CLICK_BLOCK {
                        st.learned.places_via_auth_input = Some(true);
                        note_placement(&mut st, &a.data);
                    }
                }
                self.own_position(p.position, p.yaw, p.pitch, false);
            }
            ids::INVENTORY_TRANSACTION => {
                let p = packets::InventoryTransaction::decode_prefix(body)?;
                if let packets::TransactionData::UseItem(d) = p.data {
                    let mut st = self.lock();
                    match d.action_type {
                        packets::use_item_action::CLICK_BLOCK => {
                            st.learned.places_via_auth_input = Some(false);
                            note_placement(&mut st, &d);
                            st.learned.use_item_click_block = Some(d);
                        }
                        packets::use_item_action::CLICK_AIR => {
                            st.learned.use_item_click_air = Some(d);
                        }
                        _ => {}
                    }
                }
            }
            ids::PLAYER_ACTION => {
                let p = packets::PlayerAction::decode_prefix(body)?;
                let mut st = self.lock();
                match p.action_type {
                    packets::player_action::START_ITEM_USE_ON => {
                        st.learned.saw_start_item_use_on = true
                    }
                    packets::player_action::STOP_ITEM_USE_ON => {
                        st.learned.saw_stop_item_use_on = true
                    }
                    _ => {}
                }
            }
            ids::MOB_EQUIPMENT => {
                let p = packets::MobEquipment::decode_prefix(body)?;
                if p.window_id as u32 == packets::window::INVENTORY {
                    let slot = p.hotbar_slot as u32;
                    let changed = {
                        let mut st = self.lock();
                        st.client_held = Some((slot, p.new_item));
                        let changed = st.held_slot != Some(slot);
                        st.held_slot = Some(slot);
                        changed
                    };
                    if changed {
                        self.events.push(Event::HeldSlotChanged { slot });
                    }
                }
            }
            ids::TEXT => {
                let p = packets::Text::decode_prefix(body)?;
                if p.text_type == text_type::CHAT {
                    let message = p.message.clone();
                    let source = Some(p.source_name.clone());
                    self.lock().learned.chat = Some(p);
                    self.events.push(Event::Chat {
                        source,
                        message,
                        outgoing: true,
                    });
                }
            }
            ids::COMMAND_REQUEST => {
                let p = packets::CommandRequest::decode_prefix(body)?;
                let mut st = self.lock();
                st.learned.request_id_format = RequestIdFormat::learn(&p.origin.request_id);
                st.learned.command_player_id_is_own =
                    p.origin.player_unique_id != 0 && p.origin.player_unique_id == st.unique_id;
                st.learned.command_version = Some(p.version.clone());
                if st.client_commands.len() > 256 {
                    st.client_commands.clear();
                }
                st.client_commands
                    .insert(p.origin.uuid, p.command_line.clone());
                st.learned.command_origin = Some(p.origin);
            }
            _ => {}
        }
        Ok(())
    }

    /// Update the player's own position from an eye position.
    fn own_position(&self, eye: codec::Vec3, yaw: f32, pitch: f32, force_event: bool) {
        let pos = feet(eye);
        let block = pos.block_pos();
        let moved = {
            let mut st = self.lock();
            st.eye_position = Some(eye);
            let moved = st.last_block != Some(block);
            st.last_block = Some(block);
            moved
        };
        self.snapshot.update(|s| {
            s.position = Some(pos);
            s.yaw = yaw;
            s.pitch = pitch;
        });
        if moved || force_event {
            self.events.push(Event::Moved {
                position: pos,
                yaw,
                pitch,
            });
        }
    }

    fn dimension(&self) -> Dimension {
        self.snapshot.update(|s| s.dimension.clone())
    }

    fn observe_server(&self, id: u32, body: &[u8]) -> codec::Result<()> {
        match id {
            ids::START_GAME => self.start_game(packets::StartGame::decode_prefix(body)?),
            ids::ITEM_REGISTRY => {
                let p = packets::ItemRegistry::decode_prefix(body)?;
                let mut st = self.lock();
                st.items.clear();
                st.item_ids.clear();
                for it in p.items {
                    st.item_ids.insert(it.name.clone(), it.runtime_id);
                    st.items.insert(it.runtime_id, it.name);
                }
            }
            ids::MOVE_PLAYER => {
                let p = packets::MovePlayer::decode_prefix(body)?;
                let own = self.lock().runtime_id == Some(p.entity_runtime_id);
                if own {
                    let teleport = p.mode == packets::move_mode::TELEPORT
                        || p.mode == packets::move_mode::RESET;
                    self.own_position(p.position, p.yaw, p.pitch, teleport);
                } else {
                    self.move_entity(p.entity_runtime_id, feet(p.position));
                }
            }
            ids::CHANGE_DIMENSION => {
                let p = packets::ChangeDimension::decode_prefix(body)?;
                let dimension = Dimension::from_bedrock_id(p.dimension);
                self.world.clear();
                {
                    let mut st = self.lock();
                    st.dimension_id = p.dimension;
                    st.entities.clear();
                    st.unique_to_runtime.clear();
                }
                self.snapshot.update(|s| s.dimension = dimension.clone());
                self.events.push(Event::DimensionChanged { dimension });
                self.own_position(p.position, 0.0, 0.0, true);
            }
            ids::TEXT => {
                let p = packets::Text::decode_prefix(body)?;
                match p.text_type {
                    text_type::CHAT | text_type::WHISPER | text_type::ANNOUNCEMENT => {
                        self.events.push(Event::Chat {
                            source: (!p.source_name.is_empty()).then_some(p.source_name),
                            message: p.message,
                            outgoing: false,
                        });
                    }
                    t => {
                        self.events.push(Event::Message {
                            kind: text_kind(t).into(),
                            message: format_message(&p.message, &p.parameters),
                        });
                    }
                }
            }
            ids::COMMAND_OUTPUT => {
                self.command_output(packets::CommandOutput::decode_prefix(body)?)
            }
            ids::PLAYER_LIST => {
                let p = packets::PlayerList::decode_prefix(body)?;
                for e in p.entries {
                    match e.add {
                        Some(a) => {
                            let info = PlayerInfo {
                                name: a.username,
                                id: a.xuid,
                            };
                            let new = self
                                .lock()
                                .player_uuids
                                .insert(e.uuid, info.clone())
                                .is_none();
                            self.snapshot.update(|s| {
                                s.players.retain(|p| p.name != info.name);
                                s.players.push(info.clone());
                            });
                            if new {
                                self.events.push(Event::PlayerJoined { player: info });
                            }
                        }
                        None => {
                            let removed = self.lock().player_uuids.remove(&e.uuid);
                            if let Some(info) = removed {
                                self.snapshot.update(|s| s.players.retain(|p| *p != info));
                                self.events.push(Event::PlayerLeft { player: info });
                            }
                        }
                    }
                }
            }
            ids::ADD_PLAYER => {
                let p = packets::AddPlayer::decode_prefix(body)?;
                self.add_entity(
                    p.ability_data.entity_unique_id,
                    Entity {
                        id: p.entity_runtime_id,
                        kind: "minecraft:player".into(),
                        position: v3(p.position),
                        name: Some(p.username),
                    },
                );
            }
            ids::ADD_ACTOR => {
                let p = packets::AddActor::decode_prefix(body)?;
                self.add_entity(
                    p.entity_unique_id,
                    Entity {
                        id: p.entity_runtime_id,
                        kind: p.entity_type,
                        position: v3(p.position),
                        name: None,
                    },
                );
            }
            ids::REMOVE_ACTOR => {
                let p = packets::RemoveActor::decode_prefix(body)?;
                let removed = {
                    let mut st = self.lock();
                    let rid = st.unique_to_runtime.remove(&p.entity_unique_id);
                    rid.and_then(|r| st.entities.remove(&r).map(|_| r))
                };
                if let Some(id) = removed {
                    self.events.push(Event::EntityRemoved { id });
                }
            }
            ids::MOVE_ACTOR_ABSOLUTE => {
                let p = packets::MoveActorAbsolute::decode_prefix(body)?;
                self.move_entity(p.entity_runtime_id, v3(p.position));
            }
            ids::MOVE_ACTOR_DELTA => {
                let p = packets::MoveActorDelta::decode_prefix(body)?;
                let mut st = self.lock();
                if let Some(e) = st.entities.get_mut(&p.entity_runtime_id) {
                    if let Some(x) = p.position_x {
                        e.position.x = x as f64;
                    }
                    if let Some(y) = p.position_y {
                        e.position.y = y as f64;
                    }
                    if let Some(z) = p.position_z {
                        e.position.z = z as f64;
                    }
                }
            }
            ids::SET_TIME => {
                let p = packets::SetTime::decode_prefix(body)?;
                let time = p.time as i64;
                self.snapshot.update(|s| s.world_time = Some(time));
                self.events.push(Event::TimeChanged { time });
            }
            ids::UPDATE_ATTRIBUTES => {
                let p = packets::UpdateAttributes::decode_prefix(body)?;
                if self.lock().runtime_id == Some(p.entity_runtime_id)
                    && let Some(h) = p.attributes.iter().find(|a| a.name == "minecraft:health")
                {
                    self.health(h.value);
                }
            }
            ids::SET_HEALTH => {
                let p = packets::SetHealth::decode_prefix(body)?;
                self.health(p.health as f32);
            }
            ids::INVENTORY_CONTENT => {
                let p = packets::InventoryContent::decode_prefix(body)?;
                self.lock().inventory.insert(p.window_id, p.content);
                self.events.push(Event::InventoryChanged);
            }
            ids::INVENTORY_SLOT => {
                let p = packets::InventorySlot::decode_prefix(body)?;
                {
                    let mut st = self.lock();
                    let slots = st.inventory.entry(p.window_id).or_default();
                    let i = p.slot as usize;
                    if i < 1024 {
                        if slots.len() <= i {
                            slots.resize(i + 1, packets::ItemInstance::default());
                        }
                        slots[i] = p.new_item;
                    }
                    // The server's view replaces what the client told us earlier.
                    if p.window_id == packets::window::INVENTORY
                        && st.client_held.as_ref().is_some_and(|(s, _)| *s == p.slot)
                    {
                        st.client_held = None;
                    }
                }
                self.events.push(Event::InventoryChanged);
            }
            ids::MOB_EQUIPMENT => {
                let p = packets::MobEquipment::decode_prefix(body)?;
                let slot = p.hotbar_slot as u32;
                let changed = {
                    let mut st = self.lock();
                    if st.runtime_id != Some(p.entity_runtime_id)
                        || p.window_id as u32 != packets::window::INVENTORY
                    {
                        return Ok(());
                    }
                    let changed = st.held_slot != Some(slot);
                    st.held_slot = Some(slot);
                    changed
                };
                if changed {
                    self.events.push(Event::HeldSlotChanged { slot });
                }
            }
            ids::PLAYER_HOT_BAR => {
                let p = packets::PlayerHotbar::decode_prefix(body)?;
                if p.select_hotbar_slot && p.window_id as u32 == packets::window::INVENTORY {
                    let slot = p.selected_hotbar_slot;
                    let changed = {
                        let mut st = self.lock();
                        let changed = st.held_slot != Some(slot);
                        st.held_slot = Some(slot);
                        changed
                    };
                    if changed {
                        self.events.push(Event::HeldSlotChanged { slot });
                    }
                }
            }
            ids::UPDATE_BLOCK => {
                let p = packets::UpdateBlock::decode_prefix(body)?;
                if p.layer != 0 {
                    return Ok(());
                }
                let pos = bp(p.position);
                let placed = self.lock().pending_place.remove(&pos);
                let block = {
                    let known = self.registry_read().lookup(p.new_block_runtime_id);
                    match (known, placed) {
                        (Some(b), _) => b,
                        (None, Some(name)) => {
                            let b = BlockState::new(name);
                            self.registry_write()
                                .learn(p.new_block_runtime_id, b.clone());
                            b
                        }
                        (None, None) => chunk::unknown_state(p.new_block_runtime_id),
                    }
                };
                let dim = self.dimension();
                self.world.set_block(&dim, pos, block.clone());
                self.events.push(Event::BlockChanged { pos, block });
            }
            ids::LEVEL_CHUNK => {
                let p = packets::LevelChunk::decode_prefix(body)?;
                let dim_id = p.dimension;
                let mode = SubChunkMode::from_packet(p.sub_chunk_count, p.sub_chunk_limit);
                if p.cache_enabled {
                    let mut st = self.lock();
                    if !st.chunk_cache_warned {
                        st.chunk_cache_warned = true;
                        log::info!(
                            "client blob cache is enabled: cached sub chunks are not decoded"
                        );
                    }
                }
                let data = {
                    let reg = self.registry_read();
                    chunk::decode_level_chunk(
                        &p.raw_payload,
                        mode,
                        p.cache_enabled,
                        DimensionRange::for_dimension(dim_id),
                        &reg,
                    )?
                };
                let dimension = Dimension::from_bedrock_id(dim_id);
                for (y, section) in data.sections {
                    self.world
                        .set_section(&dimension, p.chunk_x, p.chunk_z, y, section);
                }
                self.events.push(Event::ChunkLoaded {
                    dimension,
                    cx: p.chunk_x,
                    cz: p.chunk_z,
                });
            }
            ids::SUB_CHUNK => {
                let p = packets::SubChunk::decode_prefix(body)?;
                let dimension = Dimension::from_bedrock_id(p.dimension);
                let mut decoded: Vec<(i32, i32, i32, Section)> = Vec::new();
                {
                    let reg = self.registry_read();
                    for e in &p.entries {
                        let cx = p.position[0] + e.offset[0] as i32;
                        let sy = p.position[1] + e.offset[1] as i32;
                        let cz = p.position[2] + e.offset[2] as i32;
                        match (e.result, &e.raw_payload) {
                            (packets::sub_chunk_result::SUCCESS, Some(raw)) if !p.cache_enabled => {
                                match chunk::decode_sub_chunk(raw, &reg) {
                                    Ok(d) => decoded.push((cx, sy, cz, d.section)),
                                    Err(err) => self.decode_error(id, &err),
                                }
                            }
                            (packets::sub_chunk_result::SUCCESS_ALL_AIR, _) => {
                                decoded.push((cx, sy, cz, Section::filled(BlockState::air())))
                            }
                            _ => {}
                        }
                    }
                }
                let mut chunks: Vec<(i32, i32)> = Vec::new();
                for (cx, sy, cz, section) in decoded {
                    self.world.set_section(&dimension, cx, cz, sy, section);
                    if !chunks.contains(&(cx, cz)) {
                        chunks.push((cx, cz));
                    }
                }
                for (cx, cz) in chunks {
                    self.events.push(Event::ChunkLoaded {
                        dimension: dimension.clone(),
                        cx,
                        cz,
                    });
                }
            }
            ids::SET_TITLE => {
                let p = packets::SetTitle::decode_prefix(body)?;
                use packets::title_action as t;
                let kind = match p.action_type {
                    t::SET_TITLE | t::TITLE_TEXT_OBJECT => "title",
                    t::SET_SUBTITLE | t::SUBTITLE_TEXT_OBJECT => "subtitle",
                    t::ACTIONBAR_MESSAGE | t::ACTIONBAR_TEXT_OBJECT => "actionbar",
                    _ => return Ok(()),
                };
                if !p.text.is_empty() {
                    self.events.push(Event::Message {
                        kind: kind.into(),
                        message: p.text,
                    });
                }
            }
            ids::RESPAWN => {
                let p = packets::Respawn::decode_prefix(body)?;
                let own = {
                    let st = self.lock();
                    st.runtime_id == Some(p.entity_runtime_id) || p.entity_runtime_id == 0
                };
                if own && p.state == packets::respawn_state::READY_TO_SPAWN {
                    self.own_position(p.position, 0.0, 0.0, true);
                }
            }
            ids::DISCONNECT => {
                let p = packets::Disconnect::decode_prefix(body)?;
                let reason = if p.message.is_empty() {
                    format!("disconnected by server (reason {})", p.reason)
                } else {
                    p.message
                };
                self.events.push(Event::Disconnected { reason });
            }
            _ => {}
        }
        Ok(())
    }

    fn start_game(&self, p: packets::StartGame) {
        let mut reg = BlockRegistry::new(p.use_block_network_id_hashes);
        if p.use_block_network_id_hashes {
            for b in &p.blocks {
                reg.learn_hashed(&b.name, &b.properties);
            }
        }
        *self.registry_write() = reg;
        let dimension = Dimension::from_bedrock_id(p.dimension);
        let mode = if p.player_game_mode == 5 {
            p.world_game_mode
        } else {
            p.player_game_mode
        };
        {
            let mut st = self.lock();
            st.runtime_id = Some(p.entity_runtime_id);
            st.unique_id = p.entity_unique_id;
            st.dimension_id = p.dimension;
            st.level_name = p.world_name.clone();
            st.world_spawn = Some(bp(p.world_spawn));
        }
        self.world.clear();
        self.snapshot.update(|s| {
            s.dimension = dimension.clone();
            s.game_mode = game_mode(mode);
            s.world_time = Some(p.time);
        });
        log::info!(
            "StartGame: level {:?}, entity {}, dimension {}, hashed block ids {}",
            p.world_name,
            p.entity_runtime_id,
            p.dimension,
            p.use_block_network_id_hashes
        );
        self.events.push(Event::DimensionChanged { dimension });
        self.own_position(p.player_position, p.yaw, p.pitch, true);
    }

    fn health(&self, health: f32) {
        let was = self.snapshot.update(|s| s.health.replace(health));
        if was != Some(health) {
            self.events.push(Event::Health { health });
            if health <= 0.0 && was.is_some_and(|w| w > 0.0) {
                self.events.push(Event::Died { message: None });
            }
        }
    }

    fn add_entity(&self, unique_id: i64, e: Entity) {
        {
            let mut st = self.lock();
            if st.runtime_id == Some(e.id) {
                return;
            }
            st.unique_to_runtime.insert(unique_id, e.id);
            st.entities.insert(e.id, e.clone());
        }
        self.events.push(Event::EntityAdded { entity: e });
    }

    fn move_entity(&self, runtime_id: u64, pos: Vec3) {
        if let Some(e) = self.lock().entities.get_mut(&runtime_id) {
            e.position = pos;
        }
    }

    fn command_output(&self, p: packets::CommandOutput) {
        let success = p.success_count > 0;
        let output: Vec<String> = p
            .messages
            .iter()
            .map(|m| format_message(&m.message, &m.parameters))
            .collect();
        let (command, waiter) = {
            let mut st = self.lock();
            let now = Instant::now();
            let idx = st
                .pending_commands
                .iter()
                .position(|c| c.uuid == p.origin.uuid)
                .or_else(|| {
                    (!p.origin.request_id.is_empty())
                        .then(|| {
                            st.pending_commands
                                .iter()
                                .position(|c| c.request_id == p.origin.request_id)
                        })
                        .flatten()
                })
                .or_else(|| {
                    // Not echoed: the oldest recent request that is not a client command.
                    if st.client_commands.contains_key(&p.origin.uuid) {
                        return None;
                    }
                    st.pending_commands
                        .iter()
                        .position(|c| now.duration_since(c.sent) <= UNMATCHED_OUTPUT_WINDOW)
                });
            match idx {
                Some(i) => {
                    let c = st.pending_commands.remove(i);
                    (Some(c.command), Some(c.tx))
                }
                None => (st.client_commands.get(&p.origin.uuid).cloned(), None),
            }
        };
        self.events.push(Event::CommandOutput {
            command,
            success: Some(success),
            output,
        });
        if let Some(tx) = waiter {
            let _ = tx.send(p);
        }
    }
}

impl State {
    pub fn item_name(&self, network_id: i16) -> String {
        self.items
            .get(&network_id)
            .cloned()
            .unwrap_or_else(|| format!("item:{network_id}"))
    }

    /// The item in the held hotbar slot: what the client last said it holds in that slot, else
    /// the server's inventory view.
    pub fn held_item(&self) -> Option<(u32, packets::ItemInstance)> {
        let slot = self.held_slot?;
        if let Some((s, it)) = &self.client_held
            && *s == slot
        {
            return Some((slot, it.clone()));
        }
        let it = self
            .inventory
            .get(&packets::window::INVENTORY)?
            .get(slot as usize)?;
        Some((slot, it.clone()))
    }
}

/// Remember the target of a client placement so the server's UpdateBlock teaches us the
/// runtime id of the placed block.
fn note_placement(st: &mut State, d: &packets::UseItemTransactionData) {
    if d.held_item.is_empty() {
        return;
    }
    let Some((dx, dy, dz)) = face_offset(d.block_face) else {
        return;
    };
    let target = bp(d.block_position).offset(dx, dy, dz);
    let name = st.item_name(d.held_item.network_id);
    if st.pending_place.len() > 64 {
        st.pending_place.clear();
    }
    st.pending_place.insert(target, name);
    if d.hotbar_slot >= 0 {
        st.held_slot = Some(d.hotbar_slot as u32);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::packets::{Packet, StartGame};
    use crate::testutil::*;

    fn obs<P: Packet>(s: &Shared, dir: Direction, p: &P) {
        assert!(is_watched(dir, P::ID), "{} not watched", P::ID);
        s.observe(dir, P::ID, &pk(p));
    }

    pub(crate) fn s2c<P: Packet>(s: &Shared, p: &P) {
        obs(s, Direction::ServerToClient, p)
    }

    pub(crate) fn c2s<P: Packet>(s: &Shared, p: &P) {
        obs(s, Direction::ClientToServer, p)
    }

    fn events(s: &Shared) -> Vec<Event> {
        s.events
            .since(0, 10_000)
            .into_iter()
            .map(|e| e.event)
            .collect()
    }

    pub(crate) fn wv(x: f32, y: f32, z: f32) -> codec::Vec3 {
        codec::Vec3::new(x, y, z)
    }

    pub(crate) fn started() -> Shared {
        let s = Shared::new();
        s2c(
            &s,
            &StartGame {
                entity_unique_id: -7,
                entity_runtime_id: 7,
                player_game_mode: 1,
                player_position: wv(0.5, 65.62, 0.5),
                dimension: 0,
                world_spawn: codec::BlockPos::new(0, 64, 0),
                world_name: "Test World".into(),
                time: 1000,
                use_block_network_id_hashes: true,
                ..Default::default()
            },
        );
        s2c(
            &s,
            &packets::ItemRegistry {
                items: vec![
                    packets::ItemEntry {
                        name: "minecraft:stone".into(),
                        runtime_id: 1,
                        ..Default::default()
                    },
                    packets::ItemEntry {
                        name: "minecraft:dirt".into(),
                        runtime_id: 3,
                        ..Default::default()
                    },
                ],
            },
        );
        s
    }

    #[test]
    fn start_game_sets_identity_mode_position_and_registry() {
        let s = started();
        let snap = s.full_snapshot();
        assert_eq!(snap.game_mode, Some(GameMode::Creative));
        assert_eq!(snap.dimension, Dimension::Overworld);
        assert_eq!(snap.world_time, Some(1000));
        let p = snap.position.unwrap();
        assert!((p.y - 64.0).abs() < 1e-4, "{p:?}");
        let st = s.lock();
        assert_eq!(st.runtime_id, Some(7));
        assert_eq!(st.unique_id, -7);
        assert_eq!(st.level_name, "Test World");
        assert_eq!(st.item_name(1), "minecraft:stone");
        assert_eq!(st.item_name(99), "item:99");
        drop(st);
        assert!(s.registry.read().unwrap().uses_hashes());
        let ev = events(&s);
        assert!(ev.contains(&Event::DimensionChanged {
            dimension: Dimension::Overworld
        }));
        assert!(ev.iter().any(|e| matches!(e, Event::Moved { .. })));
    }

    #[test]
    fn auth_input_moves_and_learns_item_interaction() {
        let s = started();
        let before = events(&s).len();
        let mut input = packets::PlayerAuthInput {
            position: wv(0.6, 65.62, 0.5),
            yaw: 90.0,
            pitch: 10.0,
            ..Default::default()
        };
        c2s(&s, &input);
        assert_eq!(events(&s).len(), before, "same block: no Moved event");
        input.position = wv(3.5, 65.62, 0.5);
        c2s(&s, &input);
        assert!(matches!(events(&s).last(), Some(Event::Moved { yaw, .. }) if *yaw == 90.0));
        let snap = s.snapshot.get();
        assert_eq!(snap.yaw, 90.0);
        assert_eq!(snap.position.unwrap().block_pos(), BlockPos::new(3, 64, 0));
        assert_eq!(s.lock().eye_position, Some(wv(3.5, 65.62, 0.5)));

        input.input_flags = vec![packets::input_flag::PERFORM_ITEM_INTERACTION];
        input.item_interaction = Some(packets::PlayerInventoryAction {
            data: packets::UseItemTransactionData {
                action_type: packets::use_item_action::CLICK_BLOCK,
                block_face: 1,
                held_item: packets::ItemInstance::new(1, 1, 0, 0, &Default::default(), false),
                ..Default::default()
            },
            ..Default::default()
        });
        c2s(&s, &input);
        let l = s.learned();
        assert_eq!(l.places_via_auth_input, Some(true));
        assert!(l.auth_input_use_item.is_some());
    }

    #[test]
    fn move_player_teleport_and_other_entities() {
        let s = started();
        s2c(
            &s,
            &packets::AddActor {
                entity_unique_id: -100,
                entity_runtime_id: 100,
                entity_type: "minecraft:cow".into(),
                position: wv(5.0, 64.0, 5.0),
                ..Default::default()
            },
        );
        s2c(
            &s,
            &packets::MovePlayer {
                entity_runtime_id: 7,
                position: wv(0.5, 65.62, 0.5),
                mode: packets::move_mode::TELEPORT,
                ..Default::default()
            },
        );
        assert!(
            matches!(events(&s).last(), Some(Event::Moved { .. })),
            "teleport always reported"
        );
        s2c(
            &s,
            &packets::MovePlayer {
                entity_runtime_id: 100,
                position: wv(6.0, 65.62, 6.0),
                ..Default::default()
            },
        );
        let e = &s.full_snapshot().entities[0];
        assert_eq!(e.kind, "minecraft:cow");
        assert!((e.position.y - 64.0).abs() < 1e-4);
        s2c(
            &s,
            &packets::MoveActorAbsolute {
                entity_runtime_id: 100,
                position: wv(10.0, 70.0, 10.0),
                ..Default::default()
            },
        );
        assert_eq!(s.full_snapshot().entities[0].position.x, 10.0);
        s2c(
            &s,
            &packets::MoveActorDelta {
                entity_runtime_id: 100,
                position_z: Some(12.0),
                ..Default::default()
            },
        );
        let e = &s.full_snapshot().entities[0];
        assert_eq!((e.position.x, e.position.z), (10.0, 12.0));
        s2c(
            &s,
            &packets::AddPlayer {
                username: "Alex".into(),
                entity_runtime_id: 101,
                ability_data: packets::AbilityData {
                    entity_unique_id: -101,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert_eq!(s.full_snapshot().entities.len(), 2);
        s2c(
            &s,
            &packets::RemoveActor {
                entity_unique_id: -100,
            },
        );
        let snap = s.full_snapshot();
        assert_eq!(snap.entities.len(), 1);
        assert_eq!(snap.entities[0].name.as_deref(), Some("Alex"));
        assert!(events(&s).contains(&Event::EntityRemoved { id: 100 }));
    }

    #[test]
    fn text_chat_and_messages() {
        let s = started();
        s2c(&s, &packets::Text::chat("Alex", "hi", "123"));
        s2c(
            &s,
            &packets::Text {
                category: packets::text_category::MESSAGE_WITH_PARAMETERS,
                text_type: text_type::TRANSLATION,
                message: "%multiplayer.player.joined".into(),
                parameters: vec!["Alex".into()],
                ..Default::default()
            },
        );
        s2c(
            &s,
            &packets::Text {
                text_type: text_type::SYSTEM,
                message: "Server restarting".into(),
                ..Default::default()
            },
        );
        c2s(&s, &packets::Text::chat("Steve", "hello", "456"));
        let ev = events(&s);
        assert!(ev.contains(&Event::Chat {
            source: Some("Alex".into()),
            message: "hi".into(),
            outgoing: false
        }));
        assert!(ev.contains(&Event::Message {
            kind: "translation".into(),
            message: "%multiplayer.player.joined (Alex)".into()
        }));
        assert!(ev.contains(&Event::Message {
            kind: "system".into(),
            message: "Server restarting".into()
        }));
        assert!(ev.contains(&Event::Chat {
            source: Some("Steve".into()),
            message: "hello".into(),
            outgoing: true
        }));
        assert_eq!(s.learned().chat.unwrap().xuid, "456");
    }

    #[test]
    fn client_command_request_is_learned() {
        let s = started();
        let u = uuid::Uuid::new_v4();
        c2s(
            &s,
            &packets::CommandRequest {
                command_line: "/time set day".into(),
                origin: packets::CommandOrigin {
                    origin: "player".into(),
                    uuid: u,
                    request_id: "41".into(),
                    player_unique_id: -7,
                },
                internal: false,
                version: "52".into(),
            },
        );
        let l = s.learned();
        assert_eq!(l.request_id_format, RequestIdFormat::Counter(41));
        assert_eq!(l.command_version.as_deref(), Some("52"));
        assert!(l.command_player_id_is_own);
        // Its output is labelled with the client's command.
        s2c(
            &s,
            &packets::CommandOutput {
                origin: packets::CommandOrigin {
                    uuid: u,
                    ..Default::default()
                },
                output_type: "lastoutput".into(),
                success_count: 1,
                messages: vec![packets::CommandOutputMessage {
                    message: "commands.time.set".into(),
                    success: true,
                    parameters: vec!["1000".into()],
                }],
                data_set: None,
            },
        );
        assert!(events(&s).contains(&Event::CommandOutput {
            command: Some("/time set day".into()),
            success: Some(true),
            output: vec!["commands.time.set (1000)".into()],
        }));
    }

    fn output(uuid: uuid::Uuid, request_id: &str, ok: bool) -> packets::CommandOutput {
        packets::CommandOutput {
            origin: packets::CommandOrigin {
                origin: "player".into(),
                uuid,
                request_id: request_id.into(),
                player_unique_id: 0,
            },
            output_type: "alloutput".into(),
            success_count: ok as u32,
            messages: vec![],
            data_set: None,
        }
    }

    #[test]
    fn command_output_correlation() {
        let s = started();
        let mk = |uuid, rid: &str, cmd: &str| {
            let (tx, rx) = oneshot::channel();
            s.lock().pending_commands.push(PendingCommand {
                uuid,
                request_id: rid.into(),
                command: cmd.into(),
                sent: Instant::now(),
                tx,
            });
            rx
        };
        let (u1, u2, u3) = (
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
        );
        let mut r1 = mk(u1, "", "a");
        let mut r2 = mk(u2, "req-2", "b");
        let mut r3 = mk(u3, "", "c");
        // By UUID, out of order.
        s2c(&s, &output(u3, "", true));
        assert!(r3.try_recv().unwrap().success_count == 1);
        // By request id when the UUID is not echoed.
        s2c(&s, &output(uuid::Uuid::nil(), "req-2", false));
        assert_eq!(r2.try_recv().unwrap().success_count, 0);
        // Neither echoed: the oldest recent request.
        s2c(&s, &output(uuid::Uuid::nil(), "", true));
        assert!(r1.try_recv().is_ok());
        assert!(s.lock().pending_commands.is_empty());
        let ev = events(&s);
        assert!(
            ev.iter()
                .any(|e| matches!(e, Event::CommandOutput { command: Some(c), .. } if c == "c"))
        );
    }

    #[test]
    fn player_list_join_leave() {
        let s = started();
        let u = uuid::Uuid::new_v4();
        let add = packets::PlayerListAdd {
            entity_unique_id: -9,
            username: "Alex".into(),
            xuid: "2535".into(),
            skin: skin_bytes(),
            ..Default::default()
        };
        s2c(
            &s,
            &packets::PlayerList {
                entries: vec![packets::PlayerListEntry::add(u, add)],
            },
        );
        let alex = PlayerInfo {
            name: "Alex".into(),
            id: "2535".into(),
        };
        assert_eq!(s.full_snapshot().players, vec![alex.clone()]);
        s2c(
            &s,
            &packets::PlayerList {
                entries: vec![packets::PlayerListEntry::remove(u)],
            },
        );
        assert!(s.full_snapshot().players.is_empty());
        let ev = events(&s);
        assert!(ev.contains(&Event::PlayerJoined {
            player: alex.clone()
        }));
        assert!(ev.contains(&Event::PlayerLeft { player: alex }));
    }

    #[test]
    fn time_health_attributes_title_respawn_disconnect() {
        let s = started();
        s2c(&s, &packets::SetTime { time: 18000 });
        assert_eq!(s.snapshot.get().world_time, Some(18000));
        s2c(
            &s,
            &packets::UpdateAttributes {
                entity_runtime_id: 7,
                attributes: vec![packets::Attribute {
                    name: "minecraft:health".into(),
                    value: 15.0,
                    max: 20.0,
                    ..Default::default()
                }],
                tick: 1,
            },
        );
        assert_eq!(s.snapshot.get().health, Some(15.0));
        s2c(&s, &packets::SetHealth { health: 0 });
        s2c(
            &s,
            &packets::SetTitle {
                action_type: packets::title_action::SET_TITLE,
                text: "Welcome".into(),
                ..Default::default()
            },
        );
        s2c(
            &s,
            &packets::Respawn {
                position: wv(100.5, 71.62, 100.5),
                state: packets::respawn_state::READY_TO_SPAWN,
                entity_runtime_id: 7,
            },
        );
        assert_eq!(
            s.snapshot.get().position.unwrap().block_pos(),
            BlockPos::new(100, 70, 100)
        );
        s2c(
            &s,
            &packets::Disconnect {
                message: "Kicked".into(),
                ..Default::default()
            },
        );
        let ev = events(&s);
        assert!(ev.contains(&Event::TimeChanged { time: 18000 }));
        assert!(ev.contains(&Event::Health { health: 15.0 }));
        assert!(ev.contains(&Event::Died { message: None }));
        assert!(ev.contains(&Event::Message {
            kind: "title".into(),
            message: "Welcome".into()
        }));
        assert!(ev.contains(&Event::Disconnected {
            reason: "Kicked".into()
        }));
    }

    pub(crate) fn give(s: &Shared, slot: u32, item: packets::ItemInstance) {
        let mut content = vec![packets::ItemInstance::default(); 36];
        content[slot as usize] = item;
        s2c(
            s,
            &packets::InventoryContent {
                window_id: 0,
                content,
                ..Default::default()
            },
        );
        s2c(
            s,
            &packets::PlayerHotbar {
                selected_hotbar_slot: slot,
                window_id: 0,
                select_hotbar_slot: true,
            },
        );
    }

    pub(crate) fn stone_item(stack_id: i32) -> packets::ItemInstance {
        let mut it = packets::ItemInstance::new(1, 64, 0, stone_rid(), &Default::default(), false);
        it.stack_network_id = Some(stack_id);
        it
    }

    #[test]
    fn inventory_and_held_item() {
        let s = started();
        give(&s, 2, stone_item(5));
        let snap = s.full_snapshot();
        assert_eq!(snap.held_slot, Some(2));
        assert_eq!(
            snap.inventory,
            vec![ItemStack {
                slot: 2,
                item: "minecraft:stone".into(),
                count: 64
            }]
        );
        assert_eq!(s.lock().held_item().unwrap().1.stack_network_id, Some(5));
        // The client's own MobEquipment is the freshest view of what it holds.
        c2s(
            &s,
            &packets::MobEquipment {
                entity_runtime_id: 7,
                new_item: stone_item(9),
                inventory_slot: 2,
                hotbar_slot: 2,
                window_id: 0,
            },
        );
        assert_eq!(s.lock().held_item().unwrap().1.stack_network_id, Some(9));
        // A server update of that slot replaces it.
        s2c(
            &s,
            &packets::InventorySlot {
                window_id: 0,
                slot: 2,
                new_item: stone_item(11),
                ..Default::default()
            },
        );
        assert_eq!(s.lock().held_item().unwrap().1.stack_network_id, Some(11));
        // Server-side MobEquipment for our entity changes the held slot.
        s2c(
            &s,
            &packets::MobEquipment {
                entity_runtime_id: 7,
                hotbar_slot: 4,
                ..Default::default()
            },
        );
        assert_eq!(s.full_snapshot().held_slot, Some(4));
        assert!(events(&s).contains(&Event::HeldSlotChanged { slot: 4 }));
    }

    #[test]
    fn chunks_and_block_updates() {
        let s = started();
        s2c(
            &s,
            &packets::LevelChunk {
                chunk_x: 1,
                chunk_z: 2,
                dimension: 0,
                sub_chunk_count: 1,
                raw_payload: uniform_sub_chunk(4, stone_rid()),
                ..Default::default()
            },
        );
        let d = Dimension::Overworld;
        assert_eq!(
            s.world.block_at(&d, BlockPos::new(19, 70, 39)),
            Some(BlockState::new("minecraft:stone"))
        );
        s2c(
            &s,
            &packets::SubChunk {
                cache_enabled: false,
                dimension: 0,
                position: [0, 4, 0],
                entries: vec![
                    packets::SubChunkEntry {
                        offset: [0, 1, 0],
                        result: packets::sub_chunk_result::SUCCESS,
                        raw_payload: Some(uniform_sub_chunk(5, stone_rid())),
                        ..Default::default()
                    },
                    packets::SubChunkEntry {
                        offset: [0, 2, 0],
                        result: packets::sub_chunk_result::SUCCESS_ALL_AIR,
                        ..Default::default()
                    },
                ],
            },
        );
        assert_eq!(
            s.world.block_at(&d, BlockPos::new(1, 85, 1)),
            Some(BlockState::new("minecraft:stone"))
        );
        assert_eq!(
            s.world.block_at(&d, BlockPos::new(1, 100, 1)),
            Some(BlockState::air())
        );
        let ev = events(&s);
        assert!(ev.contains(&Event::ChunkLoaded {
            dimension: d.clone(),
            cx: 1,
            cz: 2
        }));
        assert!(ev.contains(&Event::ChunkLoaded {
            dimension: d.clone(),
            cx: 0,
            cz: 0
        }));

        // A known runtime id.
        s2c(
            &s,
            &packets::UpdateBlock {
                position: codec::BlockPos::new(1, 86, 1),
                new_block_runtime_id: air_rid(),
                ..Default::default()
            },
        );
        assert_eq!(
            s.world.block_at(&d, BlockPos::new(1, 86, 1)),
            Some(BlockState::air())
        );
        // An unknown runtime id is learned from the client's placement of that item there.
        c2s(
            &s,
            &packets::InventoryTransaction {
                legacy_request_id: 0,
                legacy_set_item_slots: None,
                actions: vec![],
                data: packets::TransactionData::UseItem(packets::UseItemTransactionData {
                    action_type: packets::use_item_action::CLICK_BLOCK,
                    block_position: codec::BlockPos::new(1, 85, 1),
                    block_face: 1,
                    hotbar_slot: 3,
                    held_item: packets::ItemInstance::new(3, 1, 0, 0, &Default::default(), false),
                    ..Default::default()
                }),
            },
        );
        assert_eq!(s.learned().places_via_auth_input, Some(false));
        s2c(
            &s,
            &packets::UpdateBlock {
                position: codec::BlockPos::new(1, 86, 1),
                new_block_runtime_id: 424242,
                ..Default::default()
            },
        );
        let dirt = BlockState::new("minecraft:dirt");
        assert_eq!(
            s.world.block_at(&d, BlockPos::new(1, 86, 1)),
            Some(dirt.clone())
        );
        assert_eq!(s.registry.read().unwrap().resolve(424242), dirt);
        assert!(events(&s).contains(&Event::BlockChanged {
            pos: BlockPos::new(1, 86, 1),
            block: dirt
        }));

        // Changing dimension drops the world.
        s2c(
            &s,
            &packets::ChangeDimension {
                dimension: 1,
                position: wv(0.0, 70.0, 0.0),
                respawn: false,
                loading_screen_id: None,
            },
        );
        assert_eq!(s.world.block_at(&d, BlockPos::new(19, 70, 39)), None);
        assert_eq!(s.snapshot.get().dimension, Dimension::Nether);
    }

    #[test]
    fn garbage_is_counted_not_fatal() {
        let s = started();
        for id in [
            ids::START_GAME,
            ids::LEVEL_CHUNK,
            ids::TEXT,
            ids::PLAYER_LIST,
        ] {
            s.observe(Direction::ServerToClient, id, &[id as u8, 0xff, 0xff]);
        }
        s.observe(Direction::ServerToClient, ids::TEXT, &[]);
        assert!(s.stats.decode_errors.load(Ordering::Relaxed) >= 5);
        assert!(!is_watched(Direction::ClientToServer, ids::LEVEL_CHUNK));
        assert!(!is_watched(
            Direction::ServerToClient,
            ids::PLAYER_AUTH_INPUT
        ));
    }

    #[test]
    fn message_formatting() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(format_message("plain", &[]), "plain");
        assert_eq!(
            format_message("Set time to %s", &p(&["1000"])),
            "Set time to 1000"
        );
        assert_eq!(
            format_message("%2$s then %1$s", &p(&["a", "b"])),
            "b then a"
        );
        assert_eq!(format_message("%d%%", &p(&["5"])), "5%%");
        assert_eq!(
            format_message("commands.time.query.daytime", &p(&["1000"])),
            "commands.time.query.daytime (1000)"
        );
    }

    #[test]
    fn request_id_formats() {
        assert_eq!(RequestIdFormat::learn(""), RequestIdFormat::Empty);
        assert_eq!(RequestIdFormat::learn(UUID_A), RequestIdFormat::Uuid);
        let mut c = RequestIdFormat::learn("7");
        assert_eq!(c.next_id(), "8");
        assert_eq!(c.next_id(), "9");
        assert!(uuid::Uuid::parse_str(&RequestIdFormat::Uuid.next_id()).is_ok());
        assert_eq!(RequestIdFormat::learn("x").next_id(), "x");
    }
}
