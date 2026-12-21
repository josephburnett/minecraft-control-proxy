//! Actions as the player: chat, commands and block placement.
//!
//! Every action builds packets the way the real client does (DESIGN.md "Faithful actions") and
//! puts them on the session's injection channel; the client->server relay task sends each as
//! its own batch, serialized with the client's own packets.
//!
//! # Chat
//!
//! `Text` with type chat, `needs_translation = false`, category "authored message",
//! `source_name` and `xuid` of the connecting client, empty `platform_chat_id` and no filtered
//! message (gophertunnel `packet.Text`, as its client writes it). Once the real client has sent a
//! chat message, its `needs_translation`, category, source name, XUID, platform chat id and the
//! presence of a filtered message are mirrored instead.
//!
//! # Commands
//!
//! `CommandRequest` with `command_line = "/" + command`, origin `"player"`, a fresh random UUID
//! per request (Mojang: "a new UUID should be given each time a command runs"), `internal =
//! false`. Defaults when the client has not sent a command yet: `request_id` empty (gophertunnel
//! documents it as non-empty only for websocket origins), `player_unique_id` 0 (gophertunnel:
//! "filling it out with 0 seems to work"), `version` [`DEFAULT_COMMAND_VERSION`]. Once the client
//! has sent a command, its origin string, request id format (empty / UUID / counter / verbatim),
//! player id convention (0 or its own unique id) and version string are mirrored.
//!
//! The reply is the `CommandOutput` whose origin echoes our UUID (or our request id); servers
//! that do not echo the origin get the oldest request younger than
//! [`crate::observe::UNMATCHED_OUTPUT_WINDOW`]. Without a CommandOutput before the timeout, the
//! server messages (Text, non-chat) seen meanwhile are returned with `success: None`.
//!
//! # Block placement
//!
//! The sequence observed from the real client in early 2026 (Go bridge, commit 3b58ea7):
//!
//! 1. `PlayerAction` StartItemUseOn: clicked block, result (target) position, face.
//! 2. `InventoryTransaction` UseItem ClickBlock: trigger player input, clicked block, face,
//!    hotbar slot, held item, player (eye) position, click position, clicked block runtime id,
//!    client prediction success.
//! 3. `InventoryTransaction` UseItem ClickAir: same item and position, zero block position, face
//!    -1 (255 as the u8 protocol 2225 writes), zero click position, runtime id 0.
//! 4. `PlayerAction` StopItemUseOn: target position, zero result position, face 0.
//!
//! with real values: the selected hotbar slot and held `ItemInstance` as observed (the client's
//! own MobEquipment for that slot when newer than the server's inventory), the clicked block's
//! runtime id from the world model (`BlockRegistry::runtime_id_of`), the neighbour chosen in the
//! order below, above-is-last (below, north, south, west, east, above), and the last eye
//! position the client reported. When the real client has placed a block, its trigger type,
//! hand, prediction and cooldown values and its click position style are mirrored.
//!
//! Protocol 2225 also lets the client carry item interactions inside `PlayerAuthInput`
//! (`PerformItemInteraction`). Injecting a PlayerAuthInput would duplicate a client tick, which
//! the design rules out (no synthesized movement). If the observed client places blocks that way,
//! `place_block` returns `Unsupported` instead of sending a form the client does not use.

use crate::codec::{self, BlockPos as WireBlockPos};
use crate::observe::{PendingCommand, Shared, face_offset, is_solid};
use crate::packets::{self, client_prediction, trigger_type, use_item_action};
use mccore::{BlockPos, BlockState, CommandResult, Error, Event, GameMode, Status};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// `CommandRequest.version` used until the client shows its own. Mojang documents the field as
/// the `CurrentCmdVersion` enum serialized as a string; its last member is `Latest`.
/// Unverified against a real client (docs/VERIFY.md).
pub const DEFAULT_COMMAND_VERSION: &str = "latest";

/// Neighbour search order for placement: (offset of the clicked block, face of the clicked
/// block that faces the target). Below first, the four sides, above last.
pub const NEIGHBOURS: [((i32, i32, i32), u8); 6] = [
    ((0, -1, 0), 1),
    ((0, 0, -1), 3),
    ((0, 0, 1), 2),
    ((-1, 0, 0), 5),
    ((1, 0, 0), 4),
    ((0, 1, 0), 0),
];

/// Reach limits (blocks from the eye to the target's centre) beyond which a real client cannot
/// place; injecting such a placement would be detectably invalid.
pub const REACH_SURVIVAL: f64 = 6.5;
pub const REACH_CREATIVE: f64 = 12.0;

/// How the client reports the click position inside the clicked block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClickStyle {
    /// Centre of the clicked face (default; a real click lands somewhere on that face).
    FaceCentre,
    /// (0.5, 0.5, 0.5) for every face.
    BlockCentre,
    /// (0, 0, 0).
    Zero,
}

impl ClickStyle {
    fn learn(v: codec::Vec3) -> ClickStyle {
        if v == codec::Vec3::new(0.5, 0.5, 0.5) {
            ClickStyle::BlockCentre
        } else if v == codec::Vec3::default() {
            ClickStyle::Zero
        } else {
            ClickStyle::FaceCentre
        }
    }

    pub fn position(self, face: u8) -> codec::Vec3 {
        match self {
            ClickStyle::BlockCentre => codec::Vec3::new(0.5, 0.5, 0.5),
            ClickStyle::Zero => codec::Vec3::default(),
            ClickStyle::FaceCentre => match face {
                0 => codec::Vec3::new(0.5, 0.0, 0.5),
                1 => codec::Vec3::new(0.5, 1.0, 0.5),
                2 => codec::Vec3::new(0.5, 0.5, 0.0),
                3 => codec::Vec3::new(0.5, 0.5, 1.0),
                4 => codec::Vec3::new(0.0, 0.5, 0.5),
                _ => codec::Vec3::new(1.0, 0.5, 0.5),
            },
        }
    }
}

fn wire(p: BlockPos) -> WireBlockPos {
    WireBlockPos::new(p.x, p.y, p.z)
}

fn replaceable(b: &BlockState) -> bool {
    !is_solid(b)
        && b.name != "minecraft:unknown"
        && !b.name.starts_with(crate::chunk::UNKNOWN_PREFIX)
}

impl Shared {
    fn require_connected(&self) -> Result<(), Error> {
        if self.snapshot.get().status != Status::Connected {
            return Err(Error::NotConnected);
        }
        Ok(())
    }

    /// Put encoded packets on the injection channel, in order.
    pub fn inject(&self, packets: Vec<Vec<u8>>) -> Result<(), Error> {
        let g = self.inject.lock().unwrap_or_else(|e| e.into_inner());
        let tx = g.as_ref().ok_or(Error::NotConnected)?;
        for p in packets {
            tx.send(p).map_err(|_| Error::NotConnected)?;
        }
        Ok(())
    }

    /// The chat packet `send_chat` would send.
    pub fn build_chat(&self, text: &str) -> Result<packets::Text, Error> {
        if text.is_empty() {
            return Err(Error::Invalid("chat message is empty".into()));
        }
        if text.len() > 65536 {
            return Err(Error::Invalid("chat message too long".into()));
        }
        let st = self.lock();
        if let Some(t) = &st.learned.chat {
            return Ok(packets::Text {
                needs_translation: t.needs_translation,
                category: t.category,
                text_type: packets::text_type::CHAT,
                source_name: t.source_name.clone(),
                message: text.to_string(),
                parameters: Vec::new(),
                xuid: t.xuid.clone(),
                platform_chat_id: t.platform_chat_id.clone(),
                filtered_message: t.filtered_message.as_ref().map(|f| {
                    if f.is_empty() {
                        String::new()
                    } else {
                        text.to_string()
                    }
                }),
            });
        }
        let id = st.client_identity.clone().unwrap_or_default();
        Ok(packets::Text::chat(&id.display_name, text, &id.xuid))
    }

    pub async fn send_chat(&self, text: &str) -> Result<(), Error> {
        self.require_connected()?;
        let pk = self.build_chat(text)?;
        self.inject(vec![packets::encode_packet(&pk)])
    }

    /// The CommandRequest `run_command` would send (advances the learned request id counter).
    pub fn build_command_request(&self, command: &str) -> Result<packets::CommandRequest, Error> {
        let command = command.trim();
        let command = command.strip_prefix('/').unwrap_or(command).trim();
        if command.is_empty() {
            return Err(Error::Invalid("command is empty".into()));
        }
        let mut st = self.lock();
        let unique_id = st.unique_id;
        let l = &mut st.learned;
        let request_id = l.request_id_format.next_id();
        let (origin, player_unique_id) = match &l.command_origin {
            Some(o) => (
                o.origin.clone(),
                if l.command_player_id_is_own {
                    unique_id
                } else {
                    o.player_unique_id
                },
            ),
            None => (packets::CommandOrigin::PLAYER.to_string(), 0),
        };
        Ok(packets::CommandRequest {
            command_line: format!("/{command}"),
            origin: packets::CommandOrigin {
                origin,
                uuid: uuid::Uuid::new_v4(),
                request_id,
                player_unique_id,
            },
            internal: false,
            version: l
                .command_version
                .clone()
                .unwrap_or_else(|| DEFAULT_COMMAND_VERSION.to_string()),
        })
    }

    pub async fn run_command(
        &self,
        command: &str,
        timeout: Duration,
    ) -> Result<CommandResult, Error> {
        self.require_connected()?;
        let req = self.build_command_request(command)?;
        let label = req.command_line[1..].to_string();
        let (tx, rx) = oneshot::channel();
        let start = Instant::now();
        let after = self.events.next_seq().saturating_sub(1);
        {
            let mut st = self.lock();
            st.pending_commands.push(PendingCommand {
                uuid: req.origin.uuid,
                request_id: req.origin.request_id.clone(),
                command: label.clone(),
                sent: start,
                tx,
            });
        }
        if let Err(e) = self.inject(vec![packets::encode_packet(&req)]) {
            self.lock()
                .pending_commands
                .retain(|c| c.uuid != req.origin.uuid);
            return Err(e);
        }
        let reply = tokio::time::timeout(timeout, rx).await;
        let elapsed_ms = start.elapsed().as_millis() as u64;
        match reply {
            Ok(Ok(out)) => Ok(CommandResult {
                command: label,
                success: Some(out.success_count > 0),
                output: out
                    .messages
                    .iter()
                    .map(|m| crate::observe::format_message(&m.message, &m.parameters))
                    .collect(),
                elapsed_ms,
                withheld: 0,
            }),
            Ok(Err(_)) => Err(Error::NotConnected),
            Err(_) => {
                self.lock()
                    .pending_commands
                    .retain(|c| c.uuid != req.origin.uuid);
                let messages: Vec<String> = self
                    .events
                    .since(after, 1000)
                    .into_iter()
                    .filter_map(|s| match s.event {
                        Event::Message { message, .. } => Some(message),
                        _ => None,
                    })
                    .collect();
                if messages.is_empty() {
                    Err(Error::Timeout)
                } else {
                    Ok(CommandResult {
                        command: label,
                        success: None,
                        output: messages,
                        elapsed_ms,
                        withheld: 0,
                    })
                }
            }
        }
    }

    /// The four packets `place_block` would send, or why it cannot.
    pub fn build_placement(
        &self,
        pos: BlockPos,
        block: &BlockState,
    ) -> Result<Vec<Vec<u8>>, Error> {
        let snap = self.snapshot.get();
        if snap.status != Status::Connected {
            return Err(Error::NotConnected);
        }
        let dim = snap.dimension.clone();
        let st = self.lock();
        let learned = &st.learned;
        if learned.places_via_auth_input == Some(true) {
            return Err(Error::Unsupported(
                "the client places blocks through PlayerAuthInput item interactions; \
                 injecting that would duplicate a client tick"
                    .into(),
            ));
        }
        let runtime_id = st
            .runtime_id
            .ok_or_else(|| Error::Precondition("the player has not spawned yet".into()))?;
        let eye = st
            .eye_position
            .ok_or_else(|| Error::Precondition("the player's position is not known yet".into()))?;
        let (slot, held) = st
            .held_item()
            .ok_or_else(|| Error::Precondition("the held hotbar slot is not known yet".into()))?;
        if held.is_empty() {
            return Err(Error::Precondition(format!(
                "hotbar slot {slot} is empty; select {} first",
                block.name
            )));
        }
        let item_name = st.item_name(held.network_id);
        let reg = self.registry.read().unwrap_or_else(|e| e.into_inner());
        let item_block = (held.block_runtime_id != 0)
            .then(|| reg.lookup(held.block_runtime_id))
            .flatten();
        let matches =
            item_name == block.name || item_block.as_ref().is_some_and(|b| b.name == block.name);
        if !matches {
            return Err(Error::Precondition(format!(
                "the held item in hotbar slot {slot} is {item_name}, not {}",
                block.name
            )));
        }
        let reach = if snap.game_mode == Some(GameMode::Creative) {
            REACH_CREATIVE
        } else {
            REACH_SURVIVAL
        };
        let centre = mccore::Vec3::new(pos.x as f64 + 0.5, pos.y as f64 + 0.5, pos.z as f64 + 0.5);
        let eye64 = mccore::Vec3::new(eye.x as f64, eye.y as f64, eye.z as f64);
        if eye64.distance(&centre) > reach {
            return Err(Error::Precondition(format!(
                "{},{},{} is out of reach ({:.1} blocks, limit {reach})",
                pos.x,
                pos.y,
                pos.z,
                eye64.distance(&centre)
            )));
        }
        match self.world.block_at(&dim, pos) {
            None => {
                return Err(Error::Precondition(format!(
                    "the chunk at {},{},{} is not loaded",
                    pos.x, pos.y, pos.z
                )));
            }
            Some(b) if !replaceable(&b) => {
                return Err(Error::Precondition(format!(
                    "{},{},{} is occupied by {b}",
                    pos.x, pos.y, pos.z
                )));
            }
            Some(_) => {}
        }
        let mut clicked = None;
        for ((dx, dy, dz), face) in NEIGHBOURS {
            let n = pos.offset(dx, dy, dz);
            if let Some(b) = self.world.block_at(&dim, n)
                && is_solid(&b)
                && let Some(rid) = reg.runtime_id_of(&b)
            {
                debug_assert_eq!(
                    face_offset(face).map(|(x, y, z)| n.offset(x, y, z)),
                    Some(pos)
                );
                clicked = Some((n, face, rid));
                break;
            }
        }
        let (clicked_pos, face, clicked_rid) = clicked.ok_or_else(|| {
            Error::Precondition(format!(
                "no solid block next to {},{},{} to place against",
                pos.x, pos.y, pos.z
            ))
        })?;
        drop(reg);

        let model = learned.use_item_click_block.as_ref();
        let style = model
            .map(|m| ClickStyle::learn(m.clicked_position))
            .unwrap_or(ClickStyle::FaceCentre);
        let click_block = packets::UseItemTransactionData {
            action_type: use_item_action::CLICK_BLOCK,
            trigger_type: model.map_or(trigger_type::PLAYER_INPUT, |m| m.trigger_type),
            block_position: wire(clicked_pos),
            block_face: face,
            hotbar_slot: slot as i32,
            hand: model.map_or(0, |m| m.hand),
            held_item: held.clone(),
            position: eye,
            clicked_position: style.position(face),
            block_runtime_id: clicked_rid,
            client_prediction: model.map_or(client_prediction::SUCCESS, |m| m.client_prediction),
            client_cooldown_state: model.map_or(0, |m| m.client_cooldown_state),
        };
        let air_model = learned.use_item_click_air.as_ref();
        let click_air = packets::UseItemTransactionData {
            action_type: use_item_action::CLICK_AIR,
            trigger_type: air_model.map_or(click_block.trigger_type, |m| m.trigger_type),
            block_position: WireBlockPos::default(),
            block_face: air_model.map_or(255, |m| m.block_face),
            hotbar_slot: slot as i32,
            hand: air_model.map_or(click_block.hand, |m| m.hand),
            held_item: held,
            position: eye,
            clicked_position: codec::Vec3::default(),
            block_runtime_id: 0,
            client_prediction: air_model
                .map_or(click_block.client_prediction, |m| m.client_prediction),
            client_cooldown_state: air_model.map_or(click_block.client_cooldown_state, |m| {
                m.client_cooldown_state
            }),
        };
        let transaction = |d: packets::UseItemTransactionData| packets::InventoryTransaction {
            legacy_request_id: 0,
            legacy_set_item_slots: None,
            actions: Vec::new(),
            data: packets::TransactionData::UseItem(d),
        };
        Ok(vec![
            packets::encode_packet(&packets::PlayerAction {
                entity_runtime_id: runtime_id,
                action_type: packets::player_action::START_ITEM_USE_ON,
                block_position: wire(clicked_pos),
                result_position: wire(pos),
                block_face: face as i32,
            }),
            packets::encode_packet(&transaction(click_block)),
            packets::encode_packet(&transaction(click_air)),
            packets::encode_packet(&packets::PlayerAction {
                entity_runtime_id: runtime_id,
                action_type: packets::player_action::STOP_ITEM_USE_ON,
                block_position: wire(pos),
                result_position: WireBlockPos::default(),
                block_face: 0,
            }),
        ])
    }

    pub async fn place_block(&self, pos: BlockPos, block: &BlockState) -> Result<(), Error> {
        let packets = self.build_placement(pos, block)?;
        self.inject(packets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::tests::{c2s, give, s2c, started, stone_item, wv};
    use crate::packets::{Packet, decode_packet};
    use crate::testutil::*;
    use mccore::Dimension;
    use std::sync::Arc;
    use tokio::sync::mpsc;

    fn connected() -> (Arc<Shared>, mpsc::UnboundedReceiver<Vec<u8>>) {
        let s = started();
        let (tx, rx) = mpsc::unbounded_channel();
        *s.inject.lock().unwrap() = Some(tx);
        s.begin_session(&identity("Steve"), &identity("Steve"), "srv:19132");
        s.lock().client_identity = Some(login_identity());
        s.set_status(Status::Connected, None);
        (Arc::new(s), rx)
    }

    fn login_identity() -> crate::login::IdentityData {
        crate::login::IdentityData {
            xuid: "2535412345678901".into(),
            display_name: "Steve".into(),
            ..identity("Steve")
        }
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<Vec<u8>> {
        let mut v = Vec::new();
        while let Ok(p) = rx.try_recv() {
            v.push(p);
        }
        v
    }

    #[tokio::test]
    async fn chat_default_and_learned() {
        let (s, mut rx) = connected();
        s.send_chat("hello").await.unwrap();
        assert_eq!(
            drain(&mut rx),
            vec![pk(&packets::Text::chat(
                "Steve",
                "hello",
                "2535412345678901"
            ))]
        );
        // Exact default bytes: needs_translation 0, category 1, type 1, name, message, xuid,
        // empty platform chat id, no filtered message.
        let mut expect = vec![0x09, 0, 1, 1, 5];
        expect.extend_from_slice(b"Steve");
        expect.push(5);
        expect.extend_from_slice(b"hello");
        expect.push(16);
        expect.extend_from_slice(b"2535412345678901");
        expect.extend_from_slice(&[0, 0]);
        assert_eq!(
            pk(&packets::Text::chat("Steve", "hello", "2535412345678901")),
            expect
        );

        let mut seen = packets::Text::chat("SteveXbox", "x", "999");
        seen.platform_chat_id = "pc".into();
        seen.filtered_message = Some(String::new());
        c2s(&s, &seen);
        s.send_chat("again").await.unwrap();
        let mut want = seen.clone();
        want.message = "again".into();
        assert_eq!(drain(&mut rx), vec![pk(&want)]);
        assert!(matches!(s.send_chat("").await, Err(Error::Invalid(_))));
    }

    #[tokio::test]
    async fn command_request_defaults_and_reply() {
        let (s, mut rx) = connected();
        let s2 = s.clone();
        let responder = tokio::spawn(async move {
            let raw = rx.recv().await.unwrap();
            let req: packets::CommandRequest = decode_packet(&raw).unwrap();
            s2c(
                &s2,
                &packets::CommandOutput {
                    origin: req.origin.clone(),
                    output_type: "alloutput".into(),
                    success_count: 1,
                    messages: vec![packets::CommandOutputMessage {
                        message: "commands.time.query.daytime".into(),
                        success: true,
                        parameters: vec!["1000".into()],
                    }],
                    data_set: None,
                },
            );
            (req, rx)
        });
        let r = s
            .run_command("/time query daytime", Duration::from_secs(2))
            .await
            .unwrap();
        let (req, mut rx) = responder.await.unwrap();
        assert_eq!(req.command_line, "/time query daytime");
        assert_eq!(req.origin.origin, "player");
        assert_eq!(req.origin.request_id, "");
        assert_eq!(req.origin.player_unique_id, 0);
        assert_eq!(req.origin.uuid.get_version_num(), 4);
        assert!(!req.internal);
        assert_eq!(req.version, DEFAULT_COMMAND_VERSION);
        // Byte layout: line, origin (string, uuid, request id, i64), internal, version.
        let mut w = codec::Writer::new();
        w.varu32(packets::ids::COMMAND_REQUEST);
        w.string("/time query daytime");
        w.string("player");
        w.uuid(&req.origin.uuid);
        w.string("");
        w.i64(0);
        w.bool(false);
        w.string("latest");
        assert_eq!(pk(&req), w.into_inner());
        assert_eq!(r.command, "time query daytime");
        assert_eq!(r.success, Some(true));
        assert_eq!(
            r.output,
            vec!["commands.time.query.daytime (1000)".to_string()]
        );

        // After the client's own command, its conventions are mirrored.
        c2s(
            &s,
            &packets::CommandRequest {
                command_line: "/say x".into(),
                origin: packets::CommandOrigin {
                    origin: "player".into(),
                    uuid: uuid::Uuid::new_v4(),
                    request_id: "7".into(),
                    player_unique_id: -7,
                },
                internal: false,
                version: "52".into(),
            },
        );
        let req = s.build_command_request("say y").unwrap();
        assert_eq!(req.origin.request_id, "8");
        assert_eq!(req.origin.player_unique_id, -7);
        assert_eq!(req.version, "52");
        assert!(drain(&mut rx).is_empty());
    }

    #[tokio::test]
    async fn command_timeout_and_message_fallback() {
        let (s, _rx) = connected();
        let r = s.run_command("nope", Duration::from_millis(50)).await;
        assert_eq!(r, Err(Error::Timeout));
        assert!(s.lock().pending_commands.is_empty());
        let s2 = s.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            s2c(
                &s2,
                &packets::Text {
                    text_type: packets::text_type::SYSTEM,
                    message: "You do not have permission".into(),
                    ..Default::default()
                },
            );
        });
        let r = s
            .run_command("op me", Duration::from_millis(100))
            .await
            .unwrap();
        assert_eq!(r.success, None);
        assert_eq!(r.output, vec!["You do not have permission".to_string()]);
    }

    #[tokio::test]
    async fn not_connected() {
        let s = Shared::new();
        assert_eq!(s.send_chat("x").await, Err(Error::NotConnected));
        assert!(matches!(
            s.run_command("x", Duration::from_millis(1)).await,
            Err(Error::NotConnected)
        ));
        assert_eq!(
            s.place_block(BlockPos::new(0, 0, 0), &BlockState::new("stone"))
                .await,
            Err(Error::NotConnected)
        );
    }

    /// Player at (0.5, 70, 0.5) holding stone in slot 2; stone floor at y 69 around x/z 0..4.
    fn placement_world() -> (Arc<Shared>, mpsc::UnboundedReceiver<Vec<u8>>) {
        let (s, rx) = connected();
        let d = Dimension::Overworld;
        for x in 0..4 {
            for z in 0..4 {
                s.world
                    .set_block(&d, BlockPos::new(x, 69, z), BlockState::new("stone"));
            }
        }
        c2s(
            &s,
            &packets::PlayerAuthInput {
                position: wv(0.5, 71.62, 0.5),
                ..Default::default()
            },
        );
        give(&s, 2, stone_item(5));
        (s, rx)
    }

    #[tokio::test]
    async fn placement_sequence_is_exact() {
        let (s, mut rx) = placement_world();
        let target = BlockPos::new(2, 70, 1);
        s.place_block(target, &BlockState::new("stone"))
            .await
            .unwrap();
        let sent = drain(&mut rx);
        let clicked = WireBlockPos::new(2, 69, 1);
        let held = stone_item(5);
        let data = |action, pos, face, click, rid| packets::UseItemTransactionData {
            action_type: action,
            trigger_type: trigger_type::PLAYER_INPUT,
            block_position: pos,
            block_face: face,
            hotbar_slot: 2,
            hand: 0,
            held_item: held.clone(),
            position: wv(0.5, 71.62, 0.5),
            clicked_position: click,
            block_runtime_id: rid,
            client_prediction: client_prediction::SUCCESS,
            client_cooldown_state: 0,
        };
        let tx = |d| packets::InventoryTransaction {
            legacy_request_id: 0,
            legacy_set_item_slots: None,
            actions: vec![],
            data: packets::TransactionData::UseItem(d),
        };
        let expect = vec![
            pk(&packets::PlayerAction {
                entity_runtime_id: 7,
                action_type: packets::player_action::START_ITEM_USE_ON,
                block_position: clicked,
                result_position: WireBlockPos::new(2, 70, 1),
                block_face: 1,
            }),
            pk(&tx(data(
                use_item_action::CLICK_BLOCK,
                clicked,
                1,
                wv(0.5, 1.0, 0.5),
                stone_rid(),
            ))),
            pk(&tx(data(
                use_item_action::CLICK_AIR,
                WireBlockPos::default(),
                255,
                codec::Vec3::default(),
                0,
            ))),
            pk(&packets::PlayerAction {
                entity_runtime_id: 7,
                action_type: packets::player_action::STOP_ITEM_USE_ON,
                block_position: WireBlockPos::new(2, 70, 1),
                result_position: WireBlockPos::default(),
                block_face: 0,
            }),
        ];
        assert_eq!(sent, expect);
        // Spot-check the wire form of the ClickBlock body against the field order.
        let body = &sent[1][1..];
        let t = packets::InventoryTransaction::decode(body).unwrap();
        let packets::TransactionData::UseItem(d) = t.data else {
            panic!()
        };
        assert_eq!(d.block_runtime_id, 2_150_698_529);
        assert_eq!(d.held_item.stack_network_id, Some(5));
    }

    #[tokio::test]
    async fn placement_uses_side_neighbour_and_learned_conventions() {
        let (s, mut rx) = placement_world();
        // Target above air (y 71) next to a wall block to its north at z-1.
        let d = Dimension::Overworld;
        s.world
            .set_block(&d, BlockPos::new(1, 71, 0), BlockState::new("stone"));
        s.world
            .set_block(&d, BlockPos::new(1, 70, 1), BlockState::air());
        let mut learned = packets::UseItemTransactionData {
            action_type: use_item_action::CLICK_BLOCK,
            trigger_type: trigger_type::UNKNOWN,
            block_position: WireBlockPos::new(3, 69, 3),
            block_face: 1,
            clicked_position: wv(0.5, 0.5, 0.5),
            client_prediction: client_prediction::SUCCESS,
            hotbar_slot: 2,
            held_item: stone_item(5),
            ..Default::default()
        };
        learned.hand = 0;
        c2s(
            &s,
            &packets::InventoryTransaction {
                legacy_request_id: 0,
                legacy_set_item_slots: None,
                actions: vec![],
                data: packets::TransactionData::UseItem(learned),
            },
        );
        s.place_block(BlockPos::new(1, 71, 1), &BlockState::new("stone"))
            .await
            .unwrap();
        let sent = drain(&mut rx);
        let start: packets::PlayerAction = decode_packet(&sent[0]).unwrap();
        assert_eq!(start.block_position, WireBlockPos::new(1, 71, 0));
        assert_eq!(start.block_face, 3, "south face of the block to the north");
        let t: packets::InventoryTransaction = decode_packet(&sent[1]).unwrap();
        let packets::TransactionData::UseItem(d) = t.data else {
            panic!()
        };
        assert_eq!(d.trigger_type, trigger_type::UNKNOWN);
        assert_eq!(d.clicked_position, wv(0.5, 0.5, 0.5));
    }

    #[tokio::test]
    async fn placement_preconditions_send_nothing() {
        let (s, mut rx) = placement_world();
        let stone = BlockState::new("stone");
        let pre = |r: Result<(), Error>| matches!(r, Err(Error::Precondition(_)));
        assert!(pre(s
            .place_block(BlockPos::new(1, 70, 1), &BlockState::new("dirt"))
            .await));
        assert!(
            pre(s.place_block(BlockPos::new(1, 69, 1), &stone).await),
            "occupied"
        );
        assert!(
            pre(s.place_block(BlockPos::new(1, 75, 1), &stone).await),
            "no neighbour"
        );
        assert!(
            pre(s.place_block(BlockPos::new(1, 200, 1), &stone).await),
            "not loaded"
        );
        s.world.set_block(
            &Dimension::Overworld,
            BlockPos::new(40, 69, 0),
            BlockState::new("stone"),
        );
        assert!(
            pre(s.place_block(BlockPos::new(40, 70, 0), &stone).await),
            "reach"
        );
        // Empty hand.
        give(&s, 3, packets::ItemInstance::default());
        assert!(pre(s.place_block(BlockPos::new(1, 70, 1), &stone).await));
        assert!(drain(&mut rx).is_empty());
        // The client uses the PlayerAuthInput form: refuse rather than send the wrong form.
        give(&s, 2, stone_item(5));
        let mut input = packets::PlayerAuthInput {
            position: wv(0.5, 71.62, 0.5),
            input_flags: vec![packets::input_flag::PERFORM_ITEM_INTERACTION],
            ..Default::default()
        };
        input.item_interaction = Some(packets::PlayerInventoryAction {
            data: packets::UseItemTransactionData {
                action_type: use_item_action::CLICK_BLOCK,
                held_item: stone_item(5),
                ..Default::default()
            },
            ..Default::default()
        });
        c2s(&s, &input);
        assert!(matches!(
            s.place_block(BlockPos::new(1, 70, 1), &stone).await,
            Err(Error::Unsupported(_))
        ));
        assert!(drain(&mut rx).is_empty());
    }
}
