//! Observation: decoded copies of watched packets -> [`SnapshotStore`], [`World`], [`EventLog`].
//!
//! The relay calls [`Observer::watches`] (a match on state, direction and internal id, nothing
//! else) for every packet and hands only watched ones to [`Observer::observe`] with the
//! session's [`Version`], after the original bytes were forwarded. Packets are decoded with that
//! version's wire ids and registries, and text is rendered with its translations. Decoding happens outside every lock; decode errors are counted
//! ([`Observer::decode_errors`]), tallied by packet in the snapshot and logged with the packet's
//! bytes, never propagated.
//!
//! Conventions:
//! - Player and entity ids are hyphenated UUID strings / wire entity ids.
//! - Inventory slots are the player inventory menu's slot indices (window 0): 0 crafting
//!   result, 1-4 crafting grid, 5-8 armor, 9-35 main, 36-44 hotbar, 45 offhand.
//! - `Moved` events are emitted for server teleports (`player_position`) and when the client's
//!   own movement crosses into a different block, not for every movement tick.
//! - `TimeChanged` is emitted when the time of day jumps (e.g. `/time set`), not for the
//!   regular once-a-second clock sync.
//! - The client's `chat_command` packets carry only the command string; they are counted so
//!   the proxy can report that the client uses the unsigned form (see [`Observer::learned`]).

use crate::chunk;
use crate::codec::Reader;
use crate::nbt;
use crate::packets::config::{DimensionType, RegistryData};
use crate::packets::ids;
use crate::packets::play::{self, ChatTypeRef};
use crate::packets::{Packet, Space, Text, split_id};
use crate::session::Phase;
use crate::text;
use crate::version::Version;
use mccore::{
    BlockPos, Dimension, Entity, Event, EventLog, ItemStack, PlayerInfo, SnapshotStore, Status,
    Vec3, World,
};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc;
use uuid::Uuid;

/// Direction a packet travels.
pub use crate::packets::Direction as Dir;

/// One `system_chat` line (not overlay), delivered to a waiting command.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedbackLine {
    pub text: String,
    /// Translation key of the line (top level, or the first child for wrapped failures).
    pub key: Option<String>,
    /// Styled red at the top level (how the server marks command failures).
    pub red: bool,
}

/// What the proxy learned from the real client's own packets.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Learned {
    /// Unsigned `chat_command` packets seen from the client.
    pub unsigned_commands: u64,
    /// `chat_command_signed` packets seen from the client.
    pub signed_commands: u64,
    /// The last command the client sent itself.
    pub last_client_command: Option<String>,
    /// Last teleport id the server sent (the client accepts it; the proxy never does).
    pub last_teleport_id: Option<i32>,
}

#[derive(Default)]
struct State {
    dimension_types: Vec<DimensionType>,
    chat_types: Vec<String>,
    /// `minecraft:world_clock` registry names in id order.
    world_clocks: Vec<String>,
    /// Java id of the current dimension (`minecraft:overworld`).
    dimension_name: Option<String>,
    dimension: Option<Dimension>,
    dimension_type: Option<DimensionType>,
    own_entity: Option<i32>,
    own_uuid: Option<Uuid>,
    players: HashMap<Uuid, String>,
    last_block: Option<BlockPos>,
    position: Option<Vec3>,
    yaw: f32,
    pitch: f32,
    health: Option<f32>,
    day_time: Option<i64>,
    /// World age, time and rate of the day clock when the server last stated it.
    clock_base: Option<(i64, i64, f32)>,
    learned: Learned,
}

/// Turns watched packets into model updates and events. One per proxy; [`reset`](Self::reset)
/// between sessions.
pub struct Observer {
    snapshot: std::sync::Arc<SnapshotStore>,
    world: std::sync::Arc<World>,
    events: std::sync::Arc<EventLog>,
    state: Mutex<State>,
    feedback: Mutex<Option<mpsc::UnboundedSender<FeedbackLine>>>,
    quiet: crate::quiet::Quiet,
    decode_errors: AtomicU64,
}

/// How many failures of one packet are logged with their bytes per session.
const LOGGED_PER_PACKET: u64 = 3;
/// Most bytes of a failed packet written to the log.
const LOGGED_BYTES: usize = 8192;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn uuid_str(u: &Uuid) -> String {
    u.hyphenated().to_string()
}

impl Observer {
    pub fn new(
        snapshot: std::sync::Arc<SnapshotStore>,
        world: std::sync::Arc<World>,
        events: std::sync::Arc<EventLog>,
    ) -> Observer {
        Observer {
            snapshot,
            world,
            events,
            state: Mutex::new(State::default()),
            feedback: Mutex::new(None),
            quiet: crate::quiet::Quiet::default(),
            decode_errors: AtomicU64::new(0),
        }
    }

    /// Forget all per-session state (registries, players, own entity).
    pub fn reset(&self) {
        *lock(&self.state) = State::default();
        *lock(&self.feedback) = None;
        self.quiet.reset();
    }

    /// The filter that withholds injected commands' feedback from the game client.
    pub fn quiet(&self) -> &crate::quiet::Quiet {
        &self.quiet
    }

    /// Number of watched packets that failed to decode.
    pub fn decode_errors(&self) -> u64 {
        self.decode_errors.load(Ordering::Relaxed)
    }

    pub fn learned(&self) -> Learned {
        lock(&self.state).learned.clone()
    }

    /// Current dimension and its dimension type, once known.
    pub fn dimension(&self) -> Option<(Dimension, DimensionType)> {
        let st = lock(&self.state);
        Some((st.dimension.clone()?, st.dimension_type.clone()?))
    }

    /// Route `system_chat` lines to `tx` until [`clear_feedback`](Self::clear_feedback).
    pub fn set_feedback(&self, tx: mpsc::UnboundedSender<FeedbackLine>) {
        *lock(&self.feedback) = Some(tx);
    }

    pub fn clear_feedback(&self) {
        *lock(&self.feedback) = None;
    }

    /// Is this packet decoded at all? Cheap: a match on the internal id.
    pub fn watches(dir: Dir, phase: Phase, id: i32) -> bool {
        use ids::configuration::clientbound as ccb;
        use ids::play::{clientbound as cb, serverbound as sb};
        match (dir, phase) {
            (Dir::Clientbound, Phase::Configuration) => {
                matches!(id, ccb::REGISTRY_DATA | ccb::DISCONNECT)
            }
            (Dir::Clientbound, Phase::Play) => matches!(
                id,
                cb::LOGIN
                    | cb::RESPAWN
                    | cb::PLAYER_POSITION
                    | cb::SET_HEALTH
                    | cb::SET_TIME
                    | cb::SYSTEM_CHAT
                    | cb::PLAYER_CHAT
                    | cb::DISGUISED_CHAT
                    | cb::PLAYER_INFO_UPDATE
                    | cb::PLAYER_INFO_REMOVE
                    | cb::ADD_ENTITY
                    | cb::REMOVE_ENTITIES
                    | cb::MOVE_ENTITY_POS
                    | cb::MOVE_ENTITY_POS_ROT
                    | cb::TELEPORT_ENTITY
                    | cb::ENTITY_POSITION_SYNC
                    | cb::SET_HELD_SLOT
                    | cb::CONTAINER_SET_CONTENT
                    | cb::CONTAINER_SET_SLOT
                    | cb::SET_PLAYER_INVENTORY
                    | cb::BLOCK_UPDATE
                    | cb::SECTION_BLOCKS_UPDATE
                    | cb::LEVEL_CHUNK_WITH_LIGHT
                    | cb::FORGET_LEVEL_CHUNK
                    | cb::SET_TITLE_TEXT
                    | cb::SET_SUBTITLE_TEXT
                    | cb::SET_ACTION_BAR_TEXT
                    | cb::GAME_EVENT
                    | cb::PLAYER_COMBAT_KILL
                    | cb::DISCONNECT
            ),
            (Dir::Serverbound, Phase::Play) => matches!(
                id,
                sb::MOVE_PLAYER_POS
                    | sb::MOVE_PLAYER_POS_ROT
                    | sb::MOVE_PLAYER_ROT
                    | sb::SET_CARRIED_ITEM
                    | sb::CHAT_COMMAND
                    | sb::CHAT_COMMAND_SIGNED
            ),
            _ => false,
        }
    }

    /// Observe one watched packet (a copy, with `v`'s wire id; the original was already
    /// forwarded).
    pub fn observe(&self, v: &'static Version, dir: Dir, phase: Phase, packet: &[u8]) {
        let Ok((wire, _)) = split_id(packet) else {
            return;
        };
        let id = v.internal_id(Space::new(phase, dir), wire);
        let result = match (dir, phase) {
            (Dir::Clientbound, Phase::Configuration) => self.config_clientbound(v, id, packet),
            (Dir::Clientbound, Phase::Play) => self.play_clientbound(v, id, packet),
            (Dir::Serverbound, Phase::Play) => self.play_serverbound(v, id, packet),
            _ => Ok(()),
        };
        if let Err(e) = result {
            let name = crate::packets::internal_name(Space::new(phase, dir), id).unwrap_or("?");
            self.undecoded(
                v,
                name,
                &format!("{dir:?} {phase:?} {wire:#04x}: {e}"),
                packet,
            );
        }
    }

    /// Count a watched packet that did not decode (wholly or in part) and keep the evidence:
    /// the session's tally goes to the snapshot (`status` shows it), and the first few of each
    /// packet are logged with their bytes, which is what a fix and its regression test need.
    /// A protocol the proxy has no exact data for shows up here first.
    fn undecoded(&self, v: &'static Version, name: &str, what: &str, packet: &[u8]) {
        self.decode_errors.fetch_add(1, Ordering::Relaxed);
        let seen = self.snapshot.update(|s| {
            let n = s.undecoded.entry(name.to_string()).or_insert(0);
            *n += 1;
            *n
        });
        if seen > LOGGED_PER_PACKET {
            log::debug!("observe {} {name}: {what}", v.name());
            return;
        }
        let shown = &packet[..packet.len().min(LOGGED_BYTES)];
        let hex: String = shown.iter().map(|b| format!("{b:02x}")).collect();
        log::warn!(
            "could not decode {name} (Minecraft {}, {what}); {} bytes{}: {hex}",
            v.name(),
            packet.len(),
            if shown.len() < packet.len() {
                format!(", first {}", shown.len())
            } else {
                String::new()
            }
        );
    }

    fn push(&self, e: Event) {
        self.events.push(e);
    }

    fn config_clientbound(
        &self,
        v: &'static Version,
        id: i32,
        p: &[u8],
    ) -> crate::codec::Result<()> {
        use ids::configuration::clientbound as ccb;
        match id {
            ccb::REGISTRY_DATA => {
                // Peek the registry name; only a few registries matter.
                let mut r = Reader::with_version(p, v);
                r.varint()?;
                let name = r.identifier()?;
                if name != RegistryData::DIMENSION_TYPE
                    && name != RegistryData::CHAT_TYPE
                    && name != RegistryData::WORLD_CLOCK
                {
                    return Ok(());
                }
                let reg = RegistryData::decode_for(v, p)?;
                let mut st = lock(&self.state);
                if name == RegistryData::DIMENSION_TYPE {
                    let (types, unknown) = reg.dimension_types();
                    if !unknown.is_empty() {
                        log::warn!("dimension types without height data: {unknown:?}");
                    }
                    st.dimension_types = types;
                } else if name == RegistryData::WORLD_CLOCK {
                    st.world_clocks = reg.names().into_iter().map(String::from).collect();
                } else {
                    st.chat_types = reg.names().into_iter().map(String::from).collect();
                }
            }
            ccb::DISCONNECT => {
                let d = crate::packets::config::Disconnect::decode_for(v, p)?;
                self.push(Event::Disconnected {
                    reason: d.0.0.plain_in(v.lang()),
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn enter_dimension(&self, spawn: &play::SpawnInfo, login: bool) {
        let dimension = Dimension::from_java_id(&spawn.dimension_name);
        let changed;
        {
            let mut st = lock(&self.state);
            let dt = st
                .dimension_types
                .get(spawn.dimension_type as usize)
                .cloned()
                .or_else(|| DimensionType::vanilla(&spawn.dimension_name))
                .unwrap_or_else(|| DimensionType {
                    name: spawn.dimension_name.clone(),
                    min_y: -64,
                    height: 384,
                });
            changed = login || st.dimension.as_ref() != Some(&dimension);
            st.dimension = Some(dimension.clone());
            st.dimension_name = Some(spawn.dimension_name.clone());
            st.dimension_type = Some(dt);
            st.last_block = None;
        }
        if changed {
            self.world.clear();
        }
        let mode = play::game_mode(spawn.game_mode);
        self.snapshot.update(|s| {
            s.dimension = dimension.clone();
            if mode.is_some() {
                s.game_mode = mode;
            }
            if changed {
                s.entities.clear();
            }
        });
        if changed {
            self.push(Event::DimensionChanged { dimension });
        }
    }

    fn current_dimension(&self) -> Option<(Dimension, DimensionType)> {
        self.dimension()
    }

    fn play_clientbound(&self, v: &'static Version, id: i32, p: &[u8]) -> crate::codec::Result<()> {
        use ids::play::clientbound as cb;
        match id {
            cb::LOGIN => {
                let l = play::Login::decode_for(v, p)?;
                lock(&self.state).own_entity = Some(l.entity_id);
                self.enter_dimension(&l.spawn, true);
                let became_connected = self.snapshot.update(|s| {
                    let was = s.status;
                    s.status = Status::Connected;
                    was != Status::Connected
                });
                if became_connected {
                    self.push(Event::Status {
                        status: Status::Connected,
                        detail: None,
                    });
                }
            }
            cb::RESPAWN => {
                let r = play::Respawn::decode_for(v, p)?;
                self.enter_dimension(&r.spawn, false);
            }
            cb::PLAYER_POSITION => {
                let t = play::PlayerPosition::decode_for(v, p)?;
                let (pos, yaw, pitch) = {
                    let mut st = lock(&self.state);
                    st.learned.last_teleport_id = Some(t.teleport_id);
                    let (pos, yaw, pitch) =
                        t.apply(st.position.unwrap_or_default(), st.yaw, st.pitch);
                    st.position = Some(pos);
                    st.yaw = yaw;
                    st.pitch = pitch;
                    st.last_block = Some(pos.block_pos());
                    (pos, yaw, pitch)
                };
                self.snapshot.update(|s| {
                    s.position = Some(pos);
                    s.yaw = yaw;
                    s.pitch = pitch;
                });
                self.push(Event::Moved {
                    position: pos,
                    yaw,
                    pitch,
                });
            }
            cb::SET_HEALTH => {
                let h = play::SetHealth::decode_for(v, p)?;
                let changed = {
                    let mut st = lock(&self.state);
                    let changed = st.health != Some(h.health);
                    st.health = Some(h.health);
                    changed
                };
                self.snapshot.update(|s| s.health = Some(h.health));
                if changed {
                    self.push(Event::Health { health: h.health });
                }
            }
            cb::SET_TIME => {
                let t = play::SetTime::decode_for(v, p)?;
                // The server sends every world clock. The day clock of the player's
                // dimension is the one named like the dimension, else the overworld's (the
                // nether has none of its own); without the registry, the first.
                //
                // A server may state the clocks only when they change (Paper behind
                // ViaVersion states them once, at join) and send just the world age after
                // that; the game client then advances each clock by its rate, and so do we.
                let time = {
                    let mut st = lock(&self.state);
                    let named = |name: &str| {
                        let id = st.world_clocks.iter().position(|c| c == name)?;
                        t.clocks.iter().find(|c| c.clock_id as usize == id)
                    };
                    let clock = st
                        .dimension_name
                        .as_deref()
                        .and_then(named)
                        .or_else(|| named("minecraft:overworld"))
                        .or(t.clocks.first())
                        .copied();
                    match (clock, st.clock_base) {
                        (Some(c), _) => {
                            st.clock_base = Some((t.world_age, c.time, c.rate));
                            c.time
                        }
                        (None, Some((age, time, rate))) => {
                            time + ((t.world_age - age) as f64 * rate as f64).round() as i64
                        }
                        (None, None) => return Ok(()),
                    }
                };
                let jumped = {
                    let mut st = lock(&self.state);
                    let jumped = match st.day_time {
                        None => false,
                        // Regular sync: up to a few seconds of ticks forward (or frozen).
                        Some(prev) => !(0..=200).contains(&(time - prev)),
                    };
                    st.day_time = Some(time);
                    jumped
                };
                self.snapshot.update(|s| s.world_time = Some(time));
                if jumped {
                    self.push(Event::TimeChanged { time });
                }
            }
            cb::SYSTEM_CHAT => {
                let c = play::SystemChat::decode_for(v, p)?;
                let message = c.content.plain_in(v.lang());
                if c.overlay {
                    self.push(Event::Message {
                        kind: "action_bar".into(),
                        message,
                    });
                    return Ok(());
                }
                let line = FeedbackLine {
                    text: message.clone(),
                    key: text_key(&c.content.0),
                    red: c
                        .content
                        .0
                        .get("color")
                        .and_then(|v| v.as_str())
                        .is_some_and(|c| c == "red"),
                };
                if let Some(tx) = lock(&self.feedback).as_ref() {
                    let _ = tx.send(line);
                }
                self.push(Event::Message {
                    kind: "system".into(),
                    message,
                });
            }
            cb::PLAYER_CHAT => {
                let c = play::PlayerChat::decode_for(v, p)?;
                let content = c
                    .unsigned_content
                    .as_ref()
                    .map(|t| t.plain_in(v.lang()))
                    .unwrap_or_else(|| c.message.clone());
                let sender = c.sender_name.plain_in(v.lang());
                let own = lock(&self.state).own_uuid == Some(c.sender);
                let message =
                    self.render_chat(v, &c.chat_type, &sender, c.target_name.as_ref(), &content);
                self.push(Event::Chat {
                    source: Some(sender),
                    message,
                    outgoing: own,
                });
            }
            cb::DISGUISED_CHAT => {
                let c = play::DisguisedChat::decode_for(v, p)?;
                let sender = c.sender_name.plain_in(v.lang());
                let message = self.render_chat(
                    v,
                    &c.chat_type,
                    &sender,
                    c.target_name.as_ref(),
                    &c.message.plain_in(v.lang()),
                );
                self.push(Event::Chat {
                    source: Some(sender),
                    message,
                    outgoing: false,
                });
            }
            cb::PLAYER_INFO_UPDATE => {
                let u = play::PlayerInfoUpdate::decode_for(v, p)?;
                let mut joined = Vec::new();
                let mut own_mode = None;
                {
                    let mut st = lock(&self.state);
                    for e in &u.entries {
                        if let Some((name, _)) = &e.add
                            && st.players.insert(e.uuid, name.clone()).is_none()
                        {
                            joined.push(PlayerInfo {
                                name: name.clone(),
                                id: uuid_str(&e.uuid),
                            });
                        }
                        if st.own_uuid == Some(e.uuid)
                            && let Some(m) = e.game_mode.and_then(play::game_mode)
                        {
                            own_mode = Some(m);
                        }
                    }
                }
                self.snapshot.update(|s| {
                    for p in &joined {
                        if !s.players.iter().any(|x| x.id == p.id) {
                            s.players.push(p.clone());
                        }
                    }
                    if own_mode.is_some() {
                        s.game_mode = own_mode;
                    }
                });
                for player in joined {
                    self.push(Event::PlayerJoined { player });
                }
            }
            cb::PLAYER_INFO_REMOVE => {
                let r = play::PlayerInfoRemove::decode_for(v, p)?;
                let mut left = Vec::new();
                {
                    let mut st = lock(&self.state);
                    for u in &r.uuids {
                        if let Some(name) = st.players.remove(u) {
                            left.push(PlayerInfo {
                                name,
                                id: uuid_str(u),
                            });
                        }
                    }
                }
                self.snapshot.update(|s| {
                    s.players.retain(|x| !left.iter().any(|l| l.id == x.id));
                });
                for player in left {
                    self.push(Event::PlayerLeft { player });
                }
            }
            cb::ADD_ENTITY => {
                let a = play::AddEntity::decode_for(v, p)?;
                let kind = v
                    .entity_types()
                    .name(a.entity_type)
                    .map(String::from)
                    .unwrap_or_else(|| format!("entity_type#{}", a.entity_type));
                let name = if kind == "minecraft:player" {
                    lock(&self.state).players.get(&a.uuid).cloned()
                } else {
                    None
                };
                let entity = Entity {
                    id: a.entity_id as u32 as u64,
                    kind,
                    position: a.position,
                    name,
                };
                self.snapshot.update(|s| {
                    s.entities.retain(|e| e.id != entity.id);
                    s.entities.push(entity.clone());
                });
                self.push(Event::EntityAdded { entity });
            }
            cb::REMOVE_ENTITIES => {
                let r = play::RemoveEntities::decode_for(v, p)?;
                let ids: Vec<u64> = r.entity_ids.iter().map(|i| *i as u32 as u64).collect();
                let removed = self.snapshot.update(|s| {
                    let before: Vec<u64> = s.entities.iter().map(|e| e.id).collect();
                    s.entities.retain(|e| !ids.contains(&e.id));
                    ids.iter()
                        .copied()
                        .filter(|i| before.contains(i))
                        .collect::<Vec<_>>()
                });
                for id in removed {
                    self.push(Event::EntityRemoved { id });
                }
            }
            cb::MOVE_ENTITY_POS => {
                let m = play::MoveEntityPos::decode_for(v, p)?;
                self.move_entity(m.entity_id, m.delta.total(), false);
            }
            cb::MOVE_ENTITY_POS_ROT => {
                let m = play::MoveEntityPosRot::decode_for(v, p)?;
                self.move_entity(m.entity_id, m.delta.total(), false);
            }
            cb::TELEPORT_ENTITY => {
                let t = play::TeleportEntity::decode_for(v, p)?;
                let rel = |b: i32| t.flags & b != 0;
                if rel(play::relative::X) || rel(play::relative::Y) || rel(play::relative::Z) {
                    let id = t.entity_id as u32 as u64;
                    self.snapshot.update(|s| {
                        if let Some(e) = s.entities.iter_mut().find(|e| e.id == id) {
                            if rel(play::relative::X) {
                                e.position.x += t.position.x;
                            } else {
                                e.position.x = t.position.x;
                            }
                            if rel(play::relative::Y) {
                                e.position.y += t.position.y;
                            } else {
                                e.position.y = t.position.y;
                            }
                            if rel(play::relative::Z) {
                                e.position.z += t.position.z;
                            } else {
                                e.position.z = t.position.z;
                            }
                        }
                    });
                } else {
                    self.move_entity(t.entity_id, t.position, true);
                }
            }
            cb::ENTITY_POSITION_SYNC => {
                let s = play::EntityPositionSync::decode_for(v, p)?;
                if let Some(end) = s.path.end() {
                    self.move_entity(s.entity_id, end, true);
                }
            }
            cb::SET_HELD_SLOT => {
                let h = play::SetHeldSlot::decode_for(v, p)?;
                self.held_slot(h.slot as u32);
            }
            cb::CONTAINER_SET_CONTENT => self.container_content(v, p)?,
            cb::CONTAINER_SET_SLOT => {
                let c = play::ContainerSetSlot::decode_for(v, p)?;
                if c.window_id == 0 {
                    self.set_slot(v, c.slot as i32, c.item.as_ref());
                }
            }
            cb::SET_PLAYER_INVENTORY => {
                // VarInt inventory index (0-8 hotbar, 9-35 main, 36-39 armor feet..head,
                // 40 offhand) and a slot.
                let mut r = Reader::with_version(p, v);
                r.varint()?;
                let index = r.varint()?;
                let item = crate::packets::slot::ItemStack::read_slot(&mut r)?;
                let slot = match index {
                    0..=8 => 36 + index,
                    9..=35 => index,
                    36..=39 => 8 - (index - 36),
                    40 => 45,
                    _ => return Ok(()),
                };
                self.set_slot(v, slot, item.as_ref());
            }
            cb::BLOCK_UPDATE => {
                let b = play::BlockUpdate::decode_for(v, p)?;
                let Some((dim, _)) = self.current_dimension() else {
                    return Ok(());
                };
                let (pos, block) = chunk::block_update(v.blocks(), &b);
                self.world.set_block(&dim, pos, block.clone());
                self.push(Event::BlockChanged { pos, block });
            }
            cb::SECTION_BLOCKS_UPDATE => {
                let u = play::SectionBlocksUpdate::decode_for(v, p)?;
                let Some((dim, _)) = self.current_dimension() else {
                    return Ok(());
                };
                for (pos, block) in chunk::section_updates(v.blocks(), &u) {
                    self.world.set_block(&dim, pos, block.clone());
                    self.push(Event::BlockChanged { pos, block });
                }
            }
            cb::LEVEL_CHUNK_WITH_LIGHT => {
                let c = play::LevelChunkWithLight::decode_for(v, p)?;
                let Some((dim, dt)) = self.current_dimension() else {
                    return Ok(());
                };
                chunk::apply_chunk(&self.world, v, &dim, &dt, &c)?;
                self.push(Event::ChunkLoaded {
                    dimension: dim,
                    cx: c.chunk_x,
                    cz: c.chunk_z,
                });
            }
            cb::FORGET_LEVEL_CHUNK => {
                let f = play::ForgetLevelChunk::decode_for(v, p)?;
                let Some((dim, _)) = self.current_dimension() else {
                    return Ok(());
                };
                self.world.remove_chunk(&dim, f.chunk_x, f.chunk_z);
                self.push(Event::ChunkUnloaded {
                    dimension: dim,
                    cx: f.chunk_x,
                    cz: f.chunk_z,
                });
            }
            cb::SET_TITLE_TEXT | cb::SET_SUBTITLE_TEXT | cb::SET_ACTION_BAR_TEXT => {
                let mut r = Reader::with_version(p, v);
                r.varint()?;
                let t = Text::read(&mut r)?;
                let kind = match id {
                    cb::SET_TITLE_TEXT => "title",
                    cb::SET_SUBTITLE_TEXT => "subtitle",
                    _ => "action_bar",
                };
                self.push(Event::Message {
                    kind: kind.into(),
                    message: t.plain_in(v.lang()),
                });
            }
            cb::GAME_EVENT => {
                let g = play::GameEvent::decode_for(v, p)?;
                if g.event == play::GameEvent::CHANGE_GAME_MODE
                    && let Some(m) = play::game_mode(g.value as i32)
                {
                    self.snapshot.update(|s| s.game_mode = Some(m));
                }
            }
            cb::PLAYER_COMBAT_KILL => {
                // VarInt player entity id, text component death message.
                let mut r = Reader::with_version(p, v);
                r.varint()?;
                let player = r.varint()?;
                let msg = Text::read(&mut r)?.plain_in(v.lang());
                if lock(&self.state).own_entity.is_none_or(|e| e == player) {
                    self.push(Event::Died {
                        message: (!msg.is_empty()).then_some(msg),
                    });
                }
            }
            cb::DISCONNECT => {
                let d = play::Disconnect::decode_for(v, p)?;
                self.push(Event::Disconnected {
                    reason: d.0.0.plain_in(v.lang()),
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn render_chat(
        &self,
        v: &Version,
        chat_type: &ChatTypeRef,
        sender: &str,
        target: Option<&Text>,
        content: &str,
    ) -> String {
        let target = target.map(|t| t.plain_in(v.lang()));
        match chat_type {
            ChatTypeRef::Registry(i) => {
                let name = lock(&self.state).chat_types.get(*i as usize).cloned();
                match name.as_deref() {
                    // Plain chat: the message itself (the sender is the event's source).
                    Some("minecraft:chat") | None => content.to_string(),
                    Some(n) => match text::vanilla_chat_decoration(n) {
                        Some((key, params)) => {
                            v.lang()
                                .format_chat(key, params, sender, target.as_deref(), content)
                        }
                        None => content.to_string(),
                    },
                }
            }
            ChatTypeRef::Inline { chat, .. } => {
                if chat.translation_key == "chat.type.text" {
                    return content.to_string();
                }
                let params: Vec<text::ChatParam> = chat
                    .parameters
                    .iter()
                    .filter_map(|p| text::ChatParam::from_id(*p))
                    .collect();
                v.lang().format_chat(
                    &chat.translation_key,
                    &params,
                    sender,
                    target.as_deref(),
                    content,
                )
            }
        }
    }

    fn move_entity(&self, entity_id: i32, v: Vec3, absolute: bool) {
        let id = entity_id as u32 as u64;
        self.snapshot.update(|s| {
            if let Some(e) = s.entities.iter_mut().find(|e| e.id == id) {
                if absolute {
                    e.position = v;
                } else {
                    e.position.x += v.x;
                    e.position.y += v.y;
                    e.position.z += v.z;
                }
            }
        });
    }

    fn held_slot(&self, slot: u32) {
        let changed = self.snapshot.update(|s| {
            let changed = s.held_slot != Some(slot);
            s.held_slot = Some(slot);
            changed
        });
        if changed {
            self.push(Event::HeldSlotChanged { slot });
        }
    }

    fn container_content(&self, v: &'static Version, p: &[u8]) -> crate::codec::Result<()> {
        let (window, slots) = match play::ContainerSetContent::decode_for(v, p) {
            Ok(c) => (c.window_id, c.slots),
            Err(e) => {
                // Unknown item component: keep the slots that decoded.
                let (window, _, prefix) = play::ContainerSetContent::decode_prefix_for(v, p)?;
                self.undecoded(
                    v,
                    "container_set_content",
                    &format!("kept the first {} slots: {e}", prefix.slots.len()),
                    p,
                );
                (window, prefix.slots)
            }
        };
        if window != 0 {
            return Ok(());
        }
        let items: Vec<ItemStack> = slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|s| item(v, i as u32, s)))
            .collect();
        self.snapshot.update(|s| s.inventory = items);
        self.push(Event::InventoryChanged);
        Ok(())
    }

    fn set_slot(&self, v: &Version, slot: i32, stack: Option<&crate::packets::slot::ItemStack>) {
        if slot < 0 {
            return;
        }
        let slot = slot as u32;
        self.snapshot.update(|s| {
            s.inventory.retain(|i| i.slot != slot);
            if let Some(st) = stack {
                s.inventory.push(item(v, slot, st));
                s.inventory.sort_by_key(|i| i.slot);
            }
        });
        self.push(Event::InventoryChanged);
    }

    fn play_serverbound(&self, v: &'static Version, id: i32, p: &[u8]) -> crate::codec::Result<()> {
        use ids::play::serverbound as sb;
        let (pos, rot) = match id {
            sb::MOVE_PLAYER_POS => {
                let m = play::MovePlayerPos::decode_for(v, p)?;
                (Some(m.position), None)
            }
            sb::MOVE_PLAYER_POS_ROT => {
                let m = play::MovePlayerPosRot::decode_for(v, p)?;
                (Some(m.position), Some((m.yaw, m.pitch)))
            }
            sb::MOVE_PLAYER_ROT => {
                let m = play::MovePlayerRot::decode_for(v, p)?;
                (None, Some((m.yaw, m.pitch)))
            }
            sb::SET_CARRIED_ITEM => {
                let c = play::SetCarriedItem::decode_for(v, p)?;
                if c.slot >= 0 {
                    self.held_slot(c.slot as u32);
                }
                return Ok(());
            }
            sb::CHAT_COMMAND => {
                let c = play::ChatCommand::decode_for(v, p)?;
                let mut st = lock(&self.state);
                st.learned.unsigned_commands += 1;
                st.learned.last_client_command = Some(c.command);
                return Ok(());
            }
            sb::CHAT_COMMAND_SIGNED => {
                let c = play::ChatCommandSigned::decode_for(v, p)?;
                let mut st = lock(&self.state);
                st.learned.signed_commands += 1;
                st.learned.last_client_command = Some(c.command);
                return Ok(());
            }
            _ => return Ok(()),
        };
        let moved = {
            let mut st = lock(&self.state);
            if let Some(p) = pos {
                st.position = Some(p);
            }
            if let Some((y, pi)) = rot {
                st.yaw = y;
                st.pitch = pi;
            }
            let block = st.position.map(|p| p.block_pos());
            let crossed = pos.is_some() && block != st.last_block;
            if crossed {
                st.last_block = block;
            }
            crossed.then(|| (st.position.unwrap_or_default(), st.yaw, st.pitch))
        };
        self.snapshot.update(|s| {
            if let Some(p) = pos {
                s.position = Some(p);
            }
            if let Some((y, pi)) = rot {
                s.yaw = y;
                s.pitch = pi;
            }
        });
        if let Some((position, yaw, pitch)) = moved {
            self.push(Event::Moved {
                position,
                yaw,
                pitch,
            });
        }
        Ok(())
    }

    /// Record the identity the client was told in `LoginFinished`.
    pub fn set_profile(&self, uuid: Uuid, name: &str) {
        lock(&self.state).own_uuid = Some(uuid);
        self.snapshot.update(|s| {
            s.player_name = Some(name.to_string());
            s.player_id = Some(uuid_str(&uuid));
        });
    }
}

/// Translation key of a text component: the top-level `translate`, or that of the first child
/// (failures are sent as an empty red component wrapping the message).
pub fn text_key(v: &nbt::Value) -> Option<String> {
    if let Some(k) = v.get("translate").and_then(|k| k.as_str()) {
        return Some(k.to_string());
    }
    let first = match v.get("extra")? {
        nbt::Value::List(_, items) => items.first()?,
        _ => return None,
    };
    first
        .get("translate")
        .and_then(|k| k.as_str())
        .map(String::from)
}

fn item(v: &Version, slot: u32, s: &crate::packets::slot::ItemStack) -> ItemStack {
    ItemStack {
        slot,
        item: s
            .item_name(v)
            .map(String::from)
            .unwrap_or_else(|| format!("item#{}", s.item_id)),
        count: s.count.max(0) as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{ContainerKind, PalettedIds, write_container};
    use crate::codec::Writer;
    use crate::packets::config::RegistryEntry;
    use crate::packets::play::*;
    use crate::packets::slot::ItemStack as WireItem;
    use crate::packets::{Property, Reason};
    use mccore::{BlockState, GameMode};
    use std::sync::Arc;

    struct T {
        obs: Observer,
        snap: Arc<SnapshotStore>,
        world: Arc<World>,
        events: Arc<EventLog>,
        seen: u64,
    }

    impl T {
        fn new() -> T {
            let snap = Arc::new(SnapshotStore::new());
            let world = Arc::new(World::new());
            let events = Arc::new(EventLog::new(100_000));
            T {
                obs: Observer::new(snap.clone(), world.clone(), events.clone()),
                snap,
                world,
                events,
                seen: 0,
            }
        }
        fn cb(&self, p: Vec<u8>) {
            let (id, _) = split_id(&p).unwrap();
            assert!(
                Observer::watches(Dir::Clientbound, Phase::Play, id),
                "{id:#x}"
            );
            self.obs
                .observe(crate::version::oldest(), Dir::Clientbound, Phase::Play, &p);
        }
        fn sb(&self, p: Vec<u8>) {
            let (id, _) = split_id(&p).unwrap();
            assert!(
                Observer::watches(Dir::Serverbound, Phase::Play, id),
                "{id:#x}"
            );
            self.obs
                .observe(crate::version::oldest(), Dir::Serverbound, Phase::Play, &p);
        }
        fn config(&self, p: Vec<u8>) {
            self.obs.observe(
                crate::version::oldest(),
                Dir::Clientbound,
                Phase::Configuration,
                &p,
            );
        }
        /// Events since the last call.
        fn new_events(&mut self) -> Vec<Event> {
            let got = self.events.since(self.seen, 100_000);
            if let Some(last) = got.last() {
                self.seen = last.seq;
            }
            got.into_iter().map(|s| s.event).collect()
        }
    }

    fn spawn(dimension_type: i32, name: &str) -> SpawnInfo {
        SpawnInfo {
            dimension_type,
            dimension_name: name.into(),
            hashed_seed: 0,
            game_mode: 1,
            previous_game_mode: None,
            is_debug: false,
            is_flat: true,
            death_location: None,
            portal_cooldown: 0,
            sea_level: 63,
        }
    }

    fn registry(name: &str, ids: &[&str]) -> Vec<u8> {
        RegistryData {
            registry: name.into(),
            entries: ids
                .iter()
                .map(|i| RegistryEntry {
                    id: i.to_string(),
                    data: None,
                })
                .collect(),
        }
        .encode()
    }

    /// Registries and `login`, as at the start of play.
    fn logged_in() -> T {
        let mut t = T::new();
        t.config(registry(
            RegistryData::DIMENSION_TYPE,
            &["minecraft:overworld", "minecraft:the_nether"],
        ));
        t.config(registry(
            RegistryData::CHAT_TYPE,
            &["minecraft:chat", "minecraft:say_command"],
        ));
        let mut login = match play::Login::decode(&crate::relay::tests::login_packet()) {
            Ok(l) => l,
            Err(e) => panic!("{e}"),
        };
        login.spawn = spawn(0, "minecraft:overworld");
        t.obs.set_profile(Uuid::from_u128(1), "Steve");
        t.cb(login.encode());
        t.new_events();
        t
    }

    fn text(s: &str) -> Text {
        Text::literal(s)
    }

    #[test]
    fn login_and_respawn_set_dimension_and_clear_world() {
        let mut t = T::new();
        t.config(registry(
            RegistryData::DIMENSION_TYPE,
            &["minecraft:overworld", "minecraft:the_nether"],
        ));
        t.cb(crate::relay::tests::login_packet());
        let s = t.snap.get();
        assert_eq!(s.status, Status::Connected);
        assert_eq!(s.dimension, Dimension::Overworld);
        assert_eq!(s.game_mode, Some(GameMode::Creative));
        let ev = t.new_events();
        assert!(ev.contains(&Event::DimensionChanged {
            dimension: Dimension::Overworld
        }));
        assert!(ev.iter().any(|e| matches!(
            e,
            Event::Status {
                status: Status::Connected,
                ..
            }
        )));
        let (_, dt) = t.obs.dimension().unwrap();
        assert_eq!((dt.min_y, dt.height), (-64, 384));

        t.world.set_block(
            &Dimension::Overworld,
            BlockPos::new(0, 0, 0),
            BlockState::new("stone"),
        );
        // Respawn in the same dimension keeps the world; a new dimension clears it.
        t.cb(Respawn {
            spawn: spawn(0, "minecraft:overworld"),
            data_kept: 0,
        }
        .encode());
        assert!(t.new_events().is_empty());
        assert!(
            t.world
                .block_at(&Dimension::Overworld, BlockPos::new(0, 0, 0))
                .is_some()
        );
        t.cb(Respawn {
            spawn: spawn(1, "minecraft:the_nether"),
            data_kept: 0,
        }
        .encode());
        assert_eq!(
            t.new_events(),
            vec![Event::DimensionChanged {
                dimension: Dimension::Nether
            }]
        );
        assert!(
            t.world
                .block_at(&Dimension::Overworld, BlockPos::new(0, 0, 0))
                .is_none()
        );
        let (dim, dt) = t.obs.dimension().unwrap();
        assert_eq!(dim, Dimension::Nether);
        assert_eq!((dt.min_y, dt.height), (0, 256));
    }

    #[test]
    fn positions_from_teleports_and_client_movement() {
        let mut t = logged_in();
        t.cb(PlayerPosition {
            teleport_id: 3,
            position: Vec3::new(10.5, 64.0, -3.5),
            velocity: Vec3::default(),
            yaw: 90.0,
            pitch: 0.0,
            flags: 0,
        }
        .encode());
        assert_eq!(
            t.new_events(),
            vec![Event::Moved {
                position: Vec3::new(10.5, 64.0, -3.5),
                yaw: 90.0,
                pitch: 0.0
            }]
        );
        assert_eq!(t.obs.learned().last_teleport_id, Some(3));
        // Relative teleport.
        t.cb(PlayerPosition {
            teleport_id: 4,
            position: Vec3::new(1.0, 0.0, 0.0),
            velocity: Vec3::default(),
            yaw: 10.0,
            pitch: 0.0,
            flags: relative::X | relative::Y | relative::Z | relative::YAW,
        }
        .encode());
        let s = t.snap.get();
        assert_eq!(s.position, Some(Vec3::new(11.5, 64.0, -3.5)));
        assert_eq!(s.yaw, 100.0);
        t.new_events();

        // Client movement inside the same block: snapshot only.
        t.sb(MovePlayerPos {
            position: Vec3::new(11.9, 64.0, -3.1),
            flags: 1,
        }
        .encode());
        assert!(t.new_events().is_empty());
        assert_eq!(t.snap.get().position, Some(Vec3::new(11.9, 64.0, -3.1)));
        t.sb(MovePlayerRot {
            yaw: 5.0,
            pitch: -10.0,
            flags: 1,
        }
        .encode());
        assert!(t.new_events().is_empty());
        assert_eq!((t.snap.get().yaw, t.snap.get().pitch), (5.0, -10.0));
        // Crossing into another block: one Moved event.
        t.sb(MovePlayerPosRot {
            position: Vec3::new(12.1, 64.0, -3.1),
            yaw: 6.0,
            pitch: -10.0,
            flags: 1,
        }
        .encode());
        assert_eq!(
            t.new_events(),
            vec![Event::Moved {
                position: Vec3::new(12.1, 64.0, -3.1),
                yaw: 6.0,
                pitch: -10.0
            }]
        );
    }

    #[test]
    fn health_time_titles_game_mode_death_disconnect() {
        let mut t = logged_in();
        let health = |h| {
            SetHealth {
                health: h,
                food: 20,
                saturation: 5.0,
            }
            .encode()
        };
        t.cb(health(20.0));
        t.cb(health(20.0));
        t.cb(health(15.5));
        assert_eq!(
            t.new_events(),
            vec![
                Event::Health { health: 20.0 },
                Event::Health { health: 15.5 }
            ]
        );
        assert_eq!(t.snap.get().health, Some(15.5));

        let time = |v| {
            SetTime {
                world_age: 100,
                clocks: vec![ClockState {
                    clock_id: 0,
                    time: v,
                    fraction: 0.0,
                    rate: 1.0,
                }],
            }
            .encode()
        };
        t.cb(time(1000));
        t.cb(time(1020));
        assert!(t.new_events().is_empty(), "regular clock sync is quiet");
        t.cb(time(13000));
        assert_eq!(t.new_events(), vec![Event::TimeChanged { time: 13000 }]);
        assert_eq!(t.snap.get().world_time, Some(13000));

        // With the clock registry known, the clock of the player's dimension is the one that
        // counts, wherever it is in the packet (`time set` moves only that one; the others
        // keep following the world age).
        t.config(registry(
            RegistryData::WORLD_CLOCK,
            &["minecraft:overworld", "minecraft:the_end"],
        ));
        let clock = |clock_id, time| ClockState {
            clock_id,
            time,
            fraction: 0.0,
            rate: 1.0,
        };
        t.cb(SetTime {
            world_age: 5000,
            clocks: vec![clock(1, 5000), clock(0, 13010)],
        }
        .encode());
        assert_eq!(t.snap.get().world_time, Some(13010));
        assert!(t.new_events().is_empty());

        // A server that states the clocks once and then sends only the world age: the clock
        // advances by its rate, as it does in the game client.
        let age_only = |world_age| {
            SetTime {
                world_age,
                clocks: vec![],
            }
            .encode()
        };
        t.cb(age_only(5020));
        assert_eq!(t.snap.get().world_time, Some(13030));
        t.cb(age_only(5040));
        assert_eq!(t.snap.get().world_time, Some(13050));
        assert!(t.new_events().is_empty(), "an advancing clock is quiet");

        t.cb(SetTitleText(text("Welcome")).encode());
        t.cb(SetActionBarText(text("bar")).encode());
        let mut w = Writer::new();
        w.varint(ids::play::clientbound::SET_SUBTITLE_TEXT);
        text("sub").write(&mut w);
        t.cb(w.into_inner());
        assert_eq!(
            t.new_events(),
            vec![
                Event::Message {
                    kind: "title".into(),
                    message: "Welcome".into()
                },
                Event::Message {
                    kind: "action_bar".into(),
                    message: "bar".into()
                },
                Event::Message {
                    kind: "subtitle".into(),
                    message: "sub".into()
                },
            ]
        );

        t.cb(GameEvent {
            event: GameEvent::CHANGE_GAME_MODE,
            value: 3.0,
        }
        .encode());
        assert_eq!(t.snap.get().game_mode, Some(GameMode::Spectator));

        let mut w = Writer::new();
        w.varint(ids::play::clientbound::PLAYER_COMBAT_KILL)
            .varint(42);
        text("Steve fell from a high place").write(&mut w);
        t.cb(w.into_inner());
        assert_eq!(
            t.new_events(),
            vec![Event::Died {
                message: Some("Steve fell from a high place".into())
            }]
        );

        t.cb(Disconnect(Reason(text("Kicked"))).encode());
        t.config(crate::packets::config::Disconnect(Reason(text("Bye"))).encode());
        assert_eq!(
            t.new_events(),
            vec![
                Event::Disconnected {
                    reason: "Kicked".into()
                },
                Event::Disconnected {
                    reason: "Bye".into()
                }
            ]
        );
    }

    #[test]
    fn chat_and_feedback() {
        let mut t = logged_in();
        let (tx, mut rx) = mpsc::unbounded_channel();
        t.obs.set_feedback(tx);
        t.cb(SystemChat {
            content: text("Set the time to 1000"),
            overlay: false,
        }
        .encode());
        t.cb(SystemChat {
            content: text("overlay"),
            overlay: true,
        }
        .encode());
        let red = nbt::Value::Compound(vec![
            ("text".into(), nbt::Value::String(String::new())),
            ("color".into(), nbt::Value::String("red".into())),
            (
                "extra".into(),
                nbt::Value::list(vec![nbt::Value::Compound(vec![(
                    "translate".into(),
                    nbt::Value::String("command.unknown.command".into()),
                )])]),
            ),
        ]);
        t.cb(SystemChat {
            content: Text(red),
            overlay: false,
        }
        .encode());
        t.obs.clear_feedback();
        t.cb(SystemChat {
            content: text("not collected"),
            overlay: false,
        }
        .encode());
        assert_eq!(
            rx.try_recv().unwrap(),
            FeedbackLine {
                text: "Set the time to 1000".into(),
                key: None,
                red: false
            }
        );
        let l = rx.try_recv().unwrap();
        assert_eq!(l.key.as_deref(), Some("command.unknown.command"));
        assert!(l.red);
        assert!(rx.try_recv().is_err());
        let ev = t.new_events();
        assert_eq!(
            ev[1],
            Event::Message {
                kind: "action_bar".into(),
                message: "overlay".into()
            }
        );
        assert_eq!(ev.len(), 4);

        let chat = |sender: u128, name: &str, kind: i32, msg: &str| PlayerChat {
            global_index: 0,
            sender: Uuid::from_u128(sender),
            index: 0,
            signature: None,
            message: msg.into(),
            timestamp: 0,
            salt: 0,
            previous: vec![],
            unsigned_content: None,
            filter_type: 0,
            filter_bits: None,
            chat_type: ChatTypeRef::Registry(kind),
            sender_name: text(name),
            target_name: None,
        };
        t.cb(chat(2, "Alex", 0, "hello").encode());
        t.cb(chat(1, "Steve", 0, "hi Alex").encode());
        t.cb(chat(2, "Alex", 1, "announcement").encode());
        t.cb(DisguisedChat {
            message: text("from console"),
            chat_type: ChatTypeRef::Registry(1),
            sender_name: text("Server"),
            target_name: None,
        }
        .encode());
        assert_eq!(
            t.new_events(),
            vec![
                Event::Chat {
                    source: Some("Alex".into()),
                    message: "hello".into(),
                    outgoing: false
                },
                Event::Chat {
                    source: Some("Steve".into()),
                    message: "hi Alex".into(),
                    outgoing: true
                },
                Event::Chat {
                    source: Some("Alex".into()),
                    message: "[Alex] announcement".into(),
                    outgoing: false
                },
                Event::Chat {
                    source: Some("Server".into()),
                    message: "[Server] from console".into(),
                    outgoing: false
                },
            ]
        );
    }

    #[test]
    fn players_and_entities() {
        let mut t = logged_in();
        let alex = Uuid::from_u128(2);
        let entry = |u: Uuid, name: &str| PlayerInfoEntry {
            uuid: u,
            add: Some((name.into(), Vec::<Property>::new())),
            game_mode: Some(0),
            listed: Some(true),
            ..Default::default()
        };
        t.cb(PlayerInfoUpdate {
            actions: PlayerInfoUpdate::ADD_PLAYER
                | PlayerInfoUpdate::UPDATE_GAME_MODE
                | PlayerInfoUpdate::UPDATE_LISTED,
            entries: vec![entry(Uuid::from_u128(1), "Steve"), entry(alex, "Alex")],
        }
        .encode());
        let ev = t.new_events();
        assert_eq!(ev.len(), 2);
        assert_eq!(
            ev[1],
            Event::PlayerJoined {
                player: PlayerInfo {
                    name: "Alex".into(),
                    id: "00000000-0000-0000-0000-000000000002".into()
                }
            }
        );
        // Own game mode follows the player list too.
        assert_eq!(t.snap.get().game_mode, Some(GameMode::Survival));
        assert_eq!(t.snap.get().players.len(), 2);

        let add = |id: i32, uuid: Uuid, kind: &str, pos: Vec3| {
            AddEntity {
                entity_id: id,
                uuid,
                entity_type: crate::version::oldest().entity_types().id(kind).unwrap() as i32,
                position: pos,
                velocity: LpVec3::zero(),
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }
            .encode()
        };
        t.cb(add(
            7,
            Uuid::from_u128(99),
            "minecraft:cow",
            Vec3::new(0.0, 64.0, 0.0),
        ));
        t.cb(add(8, alex, "minecraft:player", Vec3::new(5.0, 64.0, 5.0)));
        let ev = t.new_events();
        assert_eq!(ev.len(), 2);
        let s = t.snap.get();
        assert_eq!(s.entities[0].kind, "minecraft:cow");
        assert_eq!(s.entities[1].name.as_deref(), Some("Alex"));

        let pos = |id: u64| {
            t.snap
                .get()
                .entities
                .iter()
                .find(|e| e.id == id)
                .unwrap()
                .position
        };
        t.cb(MoveEntityPos {
            entity_id: 7,
            delta: VecDelta::Linear {
                dx: 4096,
                dy: 0,
                dz: -2048,
            },
            on_ground: true,
        }
        .encode());
        assert_eq!(pos(7), Vec3::new(1.0, 64.0, -0.5));
        // 26.x stepped deltas: the total of all steps.
        t.cb(MoveEntityPosRot {
            entity_id: 7,
            delta: VecDelta::Stepped {
                steps: vec![
                    DeltaStep {
                        tick_offset: 0,
                        dx: 2048,
                        dy: 0,
                        dz: 0,
                    },
                    DeltaStep {
                        tick_offset: 1,
                        dx: 2048,
                        dy: 4096,
                        dz: 0,
                    },
                ],
                start_immediately: false,
            },
            on_ground: false,
            yaw: 0,
            pitch: 0,
        }
        .encode());
        assert_eq!(pos(7), Vec3::new(2.0, 65.0, -0.5));
        t.cb(TeleportEntity {
            entity_id: 7,
            position: Vec3::new(100.0, 70.0, 100.0),
            velocity: Vec3::default(),
            yaw: 0.0,
            pitch: 0.0,
            flags: 0,
            on_ground: true,
        }
        .encode());
        assert_eq!(pos(7), Vec3::new(100.0, 70.0, 100.0));
        t.cb(TeleportEntity {
            entity_id: 7,
            position: Vec3::new(1.0, 0.0, -1.0),
            velocity: Vec3::default(),
            yaw: 0.0,
            pitch: 0.0,
            flags: relative::X | relative::Y | relative::Z,
            on_ground: true,
        }
        .encode());
        assert_eq!(pos(7), Vec3::new(101.0, 70.0, 99.0));
        t.cb(EntityPositionSync {
            entity_id: 8,
            path: PositionPath::Stepped {
                steps: vec![
                    PositionStep {
                        position: Vec3::new(6.0, 64.0, 5.0),
                        tick_offset: 0,
                    },
                    PositionStep {
                        position: Vec3::new(7.0, 64.0, 5.0),
                        tick_offset: 1,
                    },
                ],
                start_immediately: false,
            },
            yaw: 0.0,
            pitch: 0.0,
            head_yaw: 0.0,
            on_ground: true,
        }
        .encode());
        assert_eq!(pos(8), Vec3::new(7.0, 64.0, 5.0));
        assert!(t.new_events().is_empty(), "moves are not events");

        t.cb(RemoveEntities {
            entity_ids: vec![7, 1234],
        }
        .encode());
        assert_eq!(t.new_events(), vec![Event::EntityRemoved { id: 7 }]);
        t.cb(PlayerInfoRemove { uuids: vec![alex] }.encode());
        assert_eq!(
            t.new_events(),
            vec![Event::PlayerLeft {
                player: PlayerInfo {
                    name: "Alex".into(),
                    id: alex.to_string()
                }
            }]
        );
        assert_eq!(t.snap.get().players.len(), 1);
    }

    #[test]
    fn inventory_and_held_slot() {
        let mut t = logged_in();
        let item = |name: &str, n| {
            Some(WireItem::new(
                crate::version::oldest().items().id(name).unwrap() as i32,
                n,
            ))
        };
        let mut slots = vec![None; 46];
        slots[36] = item("minecraft:diamond_sword", 1);
        slots[9] = item("minecraft:stone", 64);
        t.cb(ContainerSetContent {
            window_id: 0,
            state_id: 1,
            slots: slots.clone(),
            carried: None,
        }
        .encode());
        let inv = t.snap.get().inventory;
        assert_eq!(
            inv,
            vec![
                ItemStack {
                    slot: 9,
                    item: "minecraft:stone".into(),
                    count: 64
                },
                ItemStack {
                    slot: 36,
                    item: "minecraft:diamond_sword".into(),
                    count: 1
                },
            ]
        );
        t.cb(ContainerSetSlot {
            window_id: 0,
            state_id: 2,
            slot: 9,
            item: None,
        }
        .encode());
        t.cb(ContainerSetSlot {
            window_id: 3,
            state_id: 2,
            slot: 0,
            item: item("minecraft:dirt", 1),
        }
        .encode());
        assert_eq!(t.snap.get().inventory.len(), 1);
        // set_player_inventory uses inventory indices: hotbar 1 is menu slot 37.
        let mut w = Writer::new();
        w.varint(ids::play::clientbound::SET_PLAYER_INVENTORY)
            .varint(1);
        WireItem::write_slot(&mut w, &item("minecraft:dirt", 3));
        t.cb(w.into_inner());
        assert!(t.snap.get().inventory.contains(&ItemStack {
            slot: 37,
            item: "minecraft:dirt".into(),
            count: 3
        }));

        // An item with an unsupported component: the slots before it are kept.
        let mut w = Writer::new();
        w.varint(ids::play::clientbound::CONTAINER_SET_CONTENT)
            .varint(0)
            .varint(5)
            .length(3);
        WireItem::write_slot(&mut w, &item("minecraft:stone", 2));
        WireItem::write_slot(&mut w, &None);
        w.varint(1).varint(1).length(1).length(0).varint(9999);
        let before = t.obs.decode_errors();
        t.cb(w.into_inner());
        assert_eq!(t.obs.decode_errors(), before + 1);
        assert_eq!(
            t.snap.get().undecoded.get("container_set_content"),
            Some(&1),
            "status names the packet that did not decode"
        );
        assert_eq!(
            t.snap.get().inventory,
            vec![ItemStack {
                slot: 0,
                item: "minecraft:stone".into(),
                count: 2
            }]
        );
        t.new_events();

        t.cb(SetHeldSlot { slot: 4 }.encode());
        t.sb(SetCarriedItem { slot: 4 }.encode());
        t.sb(SetCarriedItem { slot: 2 }.encode());
        assert_eq!(
            t.new_events(),
            vec![
                Event::HeldSlotChanged { slot: 4 },
                Event::HeldSlotChanged { slot: 2 }
            ]
        );
        assert_eq!(t.snap.get().held_slot, Some(2));
    }

    /// The packets that failed in a 26.4.1 session through ViaVersion (enchanted items with
    /// `tooltip_display`) now decode: no errors, and the armor and shield land in the inventory.
    #[test]
    fn viaversion_items_779() {
        let v = crate::version::by_protocol(779).unwrap();
        let t = logged_in();
        let packets = include_str!("../tests/items/viaversion_779.txt");
        for line in packets.lines().filter(|l| !l.starts_with('#')) {
            let (_, h) = line.split_once(' ').unwrap();
            let p: Vec<u8> = (0..h.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap())
                .collect();
            t.obs.observe(v, Dir::Clientbound, Phase::Play, &p);
        }
        assert_eq!(t.obs.decode_errors(), 0);
        assert!(t.snap.get().undecoded.is_empty());
        let inv: Vec<(u32, String, u32)> = t
            .snap
            .get()
            .inventory
            .into_iter()
            .map(|i| (i.slot, i.item, i.count))
            .collect();
        assert_eq!(
            inv,
            vec![
                (6, "minecraft:diamond_chestplate".into(), 1),
                (7, "minecraft:diamond_leggings".into(), 1),
                (8, "minecraft:diamond_boots".into(), 1),
                (37, "minecraft:shield".into(), 1),
            ]
        );
    }

    fn chunk_data(bottom: &str) -> Vec<u8> {
        let stone = crate::version::oldest()
            .blocks()
            .state_id_with_defaults(&BlockState::new(bottom))
            .unwrap();
        let mut w = Writer::new();
        for i in 0..24 {
            let id = if i == 0 { stone } else { 0 };
            w.i16(if i == 0 { 4096 } else { 0 }).i16(0);
            write_container(
                &mut w,
                ContainerKind::BlockStates,
                0,
                &PalettedIds::single(id, 4096),
            );
            write_container(
                &mut w,
                ContainerKind::Biomes,
                0,
                &PalettedIds::single(0, 64),
            );
        }
        w.into_inner()
    }

    #[test]
    fn chunks_and_block_updates() {
        let mut t = logged_in();
        t.cb(LevelChunkWithLight {
            chunk_x: 1,
            chunk_z: -1,
            heightmaps: vec![],
            data: chunk_data("stone"),
            block_entities: vec![],
            light: LightData::default(),
        }
        .encode());
        let ow = Dimension::Overworld;
        assert_eq!(
            t.new_events(),
            vec![Event::ChunkLoaded {
                dimension: ow.clone(),
                cx: 1,
                cz: -1
            }]
        );
        let p = BlockPos::new(16, -64, -16);
        assert_eq!(t.world.block_at(&ow, p).unwrap().name, "minecraft:stone");
        assert!(t.world.block_at(&ow, p.offset(0, 16, 0)).unwrap().is_air());

        let dirt = crate::version::oldest()
            .blocks()
            .state_id_with_defaults(&BlockState::new("dirt"))
            .unwrap() as i32;
        t.cb(BlockUpdate {
            pos: p,
            state_id: dirt,
        }
        .encode());
        t.cb(SectionBlocksUpdate {
            section_x: 1,
            section_y: -4,
            section_z: -1,
            changes: vec![SectionBlockChange {
                local_x: 1,
                local_y: 2,
                local_z: 3,
                state_id: dirt,
            }],
        }
        .encode());
        let ev = t.new_events();
        assert_eq!(
            ev,
            vec![
                Event::BlockChanged {
                    pos: p,
                    block: BlockState::new("dirt")
                },
                Event::BlockChanged {
                    pos: BlockPos::new(17, -62, -13),
                    block: BlockState::new("dirt")
                },
            ]
        );
        assert_eq!(t.world.block_at(&ow, p).unwrap().name, "minecraft:dirt");

        t.cb(ForgetLevelChunk {
            chunk_x: 1,
            chunk_z: -1,
        }
        .encode());
        assert_eq!(
            t.new_events(),
            vec![Event::ChunkUnloaded {
                dimension: ow.clone(),
                cx: 1,
                cz: -1
            }]
        );
        assert!(t.world.block_at(&ow, p).is_none());
    }

    #[test]
    fn learns_client_commands_and_counts_decode_errors() {
        let t = logged_in();
        t.sb(ChatCommand {
            command: "gamemode creative".into(),
        }
        .encode());
        let l = t.obs.learned();
        assert_eq!(l.unsigned_commands, 1);
        assert_eq!(l.last_client_command.as_deref(), Some("gamemode creative"));

        // Truncated packets never panic and are counted.
        t.cb(vec![ids::play::clientbound::SET_HEALTH as u8, 1]);
        t.cb(vec![ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT as u8]);
        assert_eq!(t.obs.decode_errors(), 2);
        // Unwatched ids and other phases are ignored.
        assert!(!Observer::watches(
            Dir::Clientbound,
            Phase::Configuration,
            ids::play::clientbound::SYSTEM_CHAT
        ));
        assert!(!Observer::watches(Dir::Serverbound, Phase::Play, 0x3f));
        t.obs.reset();
        assert!(t.obs.dimension().is_none());
    }
}
