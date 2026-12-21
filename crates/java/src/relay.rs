//! The hot path: two tasks forwarding packets raw between the legs.
//!
//! Per direction: read what the socket has, decrypt and deframe it on the receiving leg,
//! re-frame every packet's identical bytes for the other leg (its compression and
//! encryption), write it all now with one `write_all`, then observe decoded copies of the
//! watched packets. There is no flush timer and no packet is rewritten. The one packet ever
//! dropped is the feedback of a quiet command the proxy injected ([`crate::quiet`]); it is still
//! observed.
//!
//! Injected packets ([`Injection`]) are consumed by the client-to-server task, so they
//! serialize with the client's own packets; they are only sent while the serverbound
//! direction is in the play state.
//!
//! Each direction tracks its own state from the packets it carries: serverbound
//! `configuration_acknowledged` (play -> configuration) and `finish_configuration`
//! (configuration -> play); clientbound `start_configuration` and `finish_configuration`.
//! Framing does not change after login, so only the watched-id tables depend on it.
//!
//! Both legs speak the session's [`Version`]. Each packet's wire id is mapped to its internal
//! id ([`ids`]) with one table lookup, and only internal ids are matched; injected packets carry
//! internal ids and are renumbered to wire ids before they are framed.
//!
//! **Opaque mode** (a client protocol newer than every bundled version, [`Leg::unsupported`]):
//! configuration and play ids are unknown, so no id is looked at. Packets are deframed and
//! re-framed exactly as above (the framing of each leg was fixed at login and no later packet
//! changes it), nothing is observed, the phase is never tracked (it stays `configuration`, so
//! actions see no play state), injections are refused, and the session ends only when a side
//! closes its connection or fails: a vanilla server closes the connection right after its
//! `disconnect`, which is relayed like any other packet. Reading an unknown id as a known one
//! would be wrong in both directions: a renumbered `disconnect` or `start_configuration` id
//! could end the session or switch the tables on an ordinary packet.

use crate::codec::{Reader, Writer};
use crate::observe::{Dir, Observer};
use crate::packets::Packet as _;
use crate::packets::{Space, ids, packet_id};
use crate::session::{Leg, Phase};
use crate::version::Version;
use mccore::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};

/// A packet to send to the server as if the client sent it.
pub struct Injection {
    /// `VarInt id | fields`, with the internal (play, serverbound) id: what
    /// [`crate::packets::Packet::encode`] produces.
    pub packet: Vec<u8>,
    /// Told when the packet was written (or why it was not).
    pub done: Option<oneshot::Sender<Result<(), Error>>>,
}

/// Which side ended the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Client,
    Server,
}

/// Why the relay stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayEnd {
    pub side: Side,
    pub reason: String,
}

/// Shared view of the serverbound state (for actions): play or not.
#[derive(Debug, Default)]
pub struct PhaseCell(AtomicU8);

impl PhaseCell {
    pub fn set(&self, p: Phase) {
        self.0.store(p as u8, Ordering::Relaxed);
    }
    pub fn is_play(&self) -> bool {
        self.0.load(Ordering::Relaxed) == Phase::Play as u8
    }
}

/// Phase that follows a serverbound packet.
fn next_serverbound(phase: Phase, id: i32) -> Phase {
    match (phase, id) {
        (Phase::Configuration, ids::configuration::serverbound::FINISH_CONFIGURATION) => {
            Phase::Play
        }
        (Phase::Play, ids::play::serverbound::CONFIGURATION_ACKNOWLEDGED) => Phase::Configuration,
        _ => phase,
    }
}

/// Phase that follows a clientbound packet, and whether it ends the session.
fn next_clientbound(phase: Phase, id: i32) -> (Phase, bool) {
    use ids::configuration::clientbound as ccb;
    use ids::play::clientbound as pcb;
    match (phase, id) {
        (Phase::Configuration, ccb::FINISH_CONFIGURATION) => (Phase::Play, false),
        (Phase::Configuration, ccb::DISCONNECT) => (phase, true),
        (Phase::Play, pcb::START_CONFIGURATION) => (Phase::Configuration, false),
        (Phase::Play, pcb::DISCONNECT) => (phase, true),
        _ => (phase, false),
    }
}

/// Renumber a packet from its internal id to `v`'s wire id in `space`.
pub fn to_wire(v: &Version, space: Space, packet: &[u8]) -> Result<Vec<u8>, Error> {
    let mut r = Reader::new(packet);
    let internal = r
        .varint()
        .map_err(|e| Error::Protocol(format!("injected packet: {e}")))?;
    let wire = v.wire_id(space, internal).ok_or_else(|| {
        let name = crate::packets::internal_name(space, internal).unwrap_or("unknown");
        Error::Unsupported(format!("{name} does not exist in {}", v.name()))
    })?;
    if wire == internal {
        return Ok(packet.to_vec());
    }
    let mut w = Writer::with_capacity(packet.len() + 1);
    w.varint(wire).bytes(r.rest());
    Ok(w.into_inner())
}

/// Whether a clientbound packet is withheld from the game client: only `system_chat` that the
/// quiet filter attributes to a command the proxy injected ([`crate::quiet`]). Costs one atomic
/// load per `system_chat` while no quiet command runs; anything that fails to decode goes
/// through.
fn withhold(v: &'static Version, observer: &Observer, phase: Phase, id: i32, p: &[u8]) -> bool {
    if phase != Phase::Play
        || id != ids::play::clientbound::SYSTEM_CHAT
        || !observer.quiet().armed()
    {
        return false;
    }
    match crate::packets::play::SystemChat::decode_for(v, p) {
        Ok(c) => observer.quiet().withhold(&c.content.0, c.overlay),
        Err(_) => false,
    }
}

const READ_CHUNK: usize = 32 * 1024;

enum Stop {
    Ended(RelayEnd),
    Stopped,
}

/// Client to server, with injection.
#[allow(clippy::too_many_arguments)]
async fn client_to_server<CR, UW>(
    reader: &mut CR,
    inbound: &mut crate::frame::Inbound,
    writer: &mut UW,
    outbound: &mut crate::frame::Outbound,
    mut phase: Phase,
    v: &'static Version,
    observer: &Observer,
    phase_cell: &PhaseCell,
    inject: &mut mpsc::Receiver<Injection>,
    stop: &mut watch::Receiver<bool>,
    opaque: Option<i32>,
) -> Stop
where
    CR: AsyncRead + Unpin,
    UW: AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; READ_CHUNK];
    let mut out = Vec::with_capacity(READ_CHUNK);
    let mut watched: Vec<(Phase, Vec<u8>)> = Vec::new();
    let mut inject_open = true;
    phase_cell.set(phase);
    let end = |reason: String| {
        Stop::Ended(RelayEnd {
            side: Side::Client,
            reason,
        })
    };
    // Packets that arrived with the last login packet are already buffered: forward them
    // before waiting on the socket.
    let mut pending = true;
    loop {
        if pending {
            pending = false;
            out.clear();
            loop {
                let p = match inbound.next_packet() {
                    Ok(Some(p)) => p,
                    Ok(None) => break,
                    Err(e) => return end(format!("client stream: {e}")),
                };
                if opaque.is_some() {
                    outbound.encode_into(&p, &mut out);
                    continue;
                }
                let wire = packet_id(&p).unwrap_or(-1);
                let id = v.internal_id(Space::new(phase, Dir::Serverbound), wire);
                if phase == Phase::Play
                    && matches!(
                        id,
                        ids::play::serverbound::CHAT_COMMAND
                            | ids::play::serverbound::CHAT_COMMAND_SIGNED
                    )
                {
                    observer.quiet().client_command();
                }
                outbound.encode_into(&p, &mut out);
                if Observer::watches(Dir::Serverbound, phase, id) {
                    watched.push((phase, p));
                }
                phase = next_serverbound(phase, id);
            }
            phase_cell.set(phase);
            if !out.is_empty()
                && let Err(e) = writer.write_all(&out).await
            {
                return Stop::Ended(RelayEnd {
                    side: Side::Server,
                    reason: format!("server write: {e}"),
                });
            }
            for (ph, p) in watched.drain(..) {
                observer.observe(v, Dir::Serverbound, ph, &p);
            }
        }
        tokio::select! {
            _ = stop.changed() => return Stop::Stopped,
            r = reader.read(&mut buf) => {
                match r {
                    Ok(0) => return end("client closed the connection".into()),
                    Ok(n) => inbound.push(&buf[..n]),
                    Err(e) => return end(format!("client read: {e}")),
                }
                pending = true;
            }
            inj = inject.recv(), if inject_open => {
                let Some(inj) = inj else {
                    inject_open = false;
                    continue;
                };
                if let Some(protocol) = opaque {
                    if let Some(done) = inj.done {
                        let note = crate::version::unsupported_note(protocol);
                        let _ = done.send(Err(Error::Unsupported(note)));
                    }
                    continue;
                }
                if phase != Phase::Play {
                    if let Some(done) = inj.done {
                        let _ = done.send(Err(Error::NotConnected));
                    }
                    continue;
                }
                let packet = match to_wire(v, Space::new(Phase::Play, Dir::Serverbound), &inj.packet) {
                    Ok(p) => p,
                    Err(e) => {
                        if let Some(done) = inj.done {
                            let _ = done.send(Err(e));
                        }
                        continue;
                    }
                };
                out.clear();
                outbound.encode_into(&packet, &mut out);
                let res = writer.write_all(&out).await;
                let failed = res.as_ref().err().map(|e| format!("server write: {e}"));
                if let Some(done) = inj.done {
                    let _ = done.send(res.map_err(|e| Error::Io(e.to_string())));
                }
                if let Some(reason) = failed {
                    return Stop::Ended(RelayEnd { side: Side::Server, reason });
                }
            }
        }
    }
}

/// Server to client.
#[allow(clippy::too_many_arguments)]
async fn server_to_client<UR, CW>(
    reader: &mut UR,
    inbound: &mut crate::frame::Inbound,
    writer: &mut CW,
    outbound: &mut crate::frame::Outbound,
    mut phase: Phase,
    v: &'static Version,
    observer: &Observer,
    stop: &mut watch::Receiver<bool>,
    opaque: bool,
) -> Stop
where
    UR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; READ_CHUNK];
    let mut out = Vec::with_capacity(READ_CHUNK);
    let mut watched: Vec<(Phase, Vec<u8>)> = Vec::new();
    let end = |reason: String| {
        Stop::Ended(RelayEnd {
            side: Side::Server,
            reason,
        })
    };
    // Buffered packets first (see client_to_server), then one batch per read.
    loop {
        {
            out.clear();
            let mut disconnect = false;
            loop {
                let p = match inbound.next_packet() {
                    Ok(Some(p)) => p,
                    Ok(None) => break,
                    Err(e) => return end(format!("server stream: {e}")),
                };
                if opaque {
                    outbound.encode_into(&p, &mut out);
                    continue;
                }
                let wire = packet_id(&p).unwrap_or(-1);
                let id = v.internal_id(Space::new(phase, Dir::Clientbound), wire);
                if !withhold(v, observer, phase, id, &p) {
                    outbound.encode_into(&p, &mut out);
                }
                if Observer::watches(Dir::Clientbound, phase, id) {
                    watched.push((phase, p));
                }
                let (next, ends) = next_clientbound(phase, id);
                phase = next;
                if ends {
                    disconnect = true;
                    break;
                }
            }
            if !out.is_empty()
                && let Err(e) = writer.write_all(&out).await
            {
                return Stop::Ended(RelayEnd {
                    side: Side::Client,
                    reason: format!("client write: {e}"),
                });
            }
            for (ph, p) in watched.drain(..) {
                observer.observe(v, Dir::Clientbound, ph, &p);
            }
            if disconnect {
                return end("server sent disconnect".into());
            }
        }
        tokio::select! {
            _ = stop.changed() => return Stop::Stopped,
            r = reader.read(&mut buf) => {
                match r {
                    Ok(0) => return end("server closed the connection".into()),
                    Ok(n) => inbound.push(&buf[..n]),
                    Err(e) => return end(format!("server read: {e}")),
                }
            }
        }
    }
}

/// Relay until either side closes, errors or the server sends `disconnect`; then close both
/// legs. Both legs must have finished login (configuration state) and speak the same version
/// (the client leg's is used). A client leg marked [`Leg::unsupported`] is relayed in opaque
/// mode (see the module documentation).
pub async fn run<CR, CW, UR, UW>(
    client: Leg<CR, CW>,
    upstream: Leg<UR, UW>,
    mut inject: mpsc::Receiver<Injection>,
    observer: Arc<Observer>,
    phase_cell: Arc<PhaseCell>,
) -> RelayEnd
where
    CR: AsyncRead + Unpin + Send + 'static,
    CW: AsyncWrite + Unpin + Send + 'static,
    UR: AsyncRead + Unpin + Send + 'static,
    UW: AsyncWrite + Unpin + Send + 'static,
{
    let (stop_tx, stop_rx) = watch::channel(false);
    let stop_tx = Arc::new(stop_tx);
    let v = client.version;
    let opaque = client.unsupported;
    if let Some(protocol) = opaque {
        log::info!(
            "relay: protocol {protocol} is not bundled: relaying opaquely, observation and \
             injection off"
        );
    }
    if upstream.version != v {
        log::warn!(
            "relay: client speaks {}, upstream leg {}; using the client's",
            v.name(),
            upstream.version.name()
        );
    }
    let Leg {
        reader: mut c_r,
        writer: mut c_w,
        inbound: mut c_in,
        outbound: mut c_out,
        phase: c_phase,
        ..
    } = client;
    let Leg {
        reader: mut u_r,
        writer: mut u_w,
        inbound: mut u_in,
        outbound: mut u_out,
        phase: u_phase,
        ..
    } = upstream;

    let obs = observer.clone();
    let mut stop = stop_rx.clone();
    let tx = stop_tx.clone();
    let c2s = tokio::spawn(async move {
        let r = client_to_server(
            &mut c_r,
            &mut c_in,
            &mut u_w,
            &mut u_out,
            c_phase,
            v,
            &obs,
            &phase_cell,
            &mut inject,
            &mut stop,
            opaque,
        )
        .await;
        phase_cell.set(Phase::Handshake);
        // Whichever direction ends first stops the other.
        let _ = tx.send(true);
        (r, c_r, u_w)
    });
    let obs = observer;
    let mut stop = stop_rx;
    let tx = stop_tx;
    let s2c = tokio::spawn(async move {
        let r = server_to_client(
            &mut u_r,
            &mut u_in,
            &mut c_w,
            &mut c_out,
            u_phase,
            v,
            &obs,
            &mut stop,
            opaque.is_some(),
        )
        .await;
        let _ = tx.send(true);
        (r, u_r, c_w)
    });

    let (a, b) = tokio::join!(c2s, s2c);
    let mut end = None;
    let mut note = |stop: &Stop| {
        if let Stop::Ended(e) = stop
            && end.is_none()
        {
            end = Some(e.clone());
        }
    };
    // Half-close both legs (queued bytes such as a forwarded disconnect go out before FIN),
    // then give the peers a moment to close so unread input does not turn into a reset.
    match (a, b) {
        (Ok((sa, ra, wa)), Ok((sb, rb, wb))) => {
            note(&sa);
            note(&sb);
            tokio::join!(close_pair(ra, wa), close_pair(rb, wb));
        }
        (Ok((sa, ra, wa)), Err(e)) => {
            note(&sa);
            end.get_or_insert(RelayEnd {
                side: Side::Server,
                reason: format!("relay task failed: {e}"),
            });
            close_pair(ra, wa).await;
        }
        (Err(e), Ok((sb, rb, wb))) => {
            note(&sb);
            end.get_or_insert(RelayEnd {
                side: Side::Client,
                reason: format!("relay task failed: {e}"),
            });
            close_pair(rb, wb).await;
        }
        (Err(e), Err(_)) => {
            end.get_or_insert(RelayEnd {
                side: Side::Client,
                reason: format!("relay task failed: {e}"),
            });
        }
    }
    end.unwrap_or(RelayEnd {
        side: Side::Server,
        reason: "relay stopped".into(),
    })
}

async fn close_pair<R, W>(mut r: R, mut w: W)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), w.shutdown()).await;
    let mut sink = [0u8; 4096];
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while let Ok(n) = r.read(&mut sink).await {
            if n == 0 {
                break;
            }
        }
    })
    .await;
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::packets::Packet;
    use crate::packets::config::{RegistryData, RegistryEntry};
    use crate::packets::play::{self, ChatCommand, MovePlayerPos, SpawnInfo, SystemChat};
    use crate::packets::{Text, ids};
    use crate::session::tests::{DuplexLeg, pair};
    use mccore::{Edition, Event, EventLog, SnapshotStore, Status, Vec3, World};
    use std::time::Duration;

    pub struct Harness {
        /// The game client's end of the client leg.
        pub client: DuplexLeg,
        /// The server's end of the upstream leg.
        pub server: DuplexLeg,
        pub inject: mpsc::Sender<Injection>,
        pub phase: Arc<PhaseCell>,
        pub snapshot: Arc<SnapshotStore>,
        pub events: Arc<EventLog>,
        pub observer: Arc<Observer>,
        pub relay: tokio::task::JoinHandle<RelayEnd>,
    }

    /// Relay between an in-memory client and server, both legs in configuration. The
    /// upstream leg is encrypted and compressed (threshold 64), the client leg is plain.
    pub fn harness() -> Harness {
        harness_for(crate::version::oldest())
    }

    /// [`harness`] with every leg speaking `v`.
    pub fn harness_for(v: &'static Version) -> Harness {
        let (mut client, mut c_leg) = pair("proxy", "client");
        let (mut u_leg, mut server) = pair("server", "proxy");
        for leg in [&mut client, &mut c_leg, &mut u_leg, &mut server] {
            leg.version = v;
        }
        let secret = [9u8; 16];
        for leg in [&mut u_leg, &mut server] {
            leg.inbound.enable_encryption(&secret);
            leg.outbound.enable_encryption(&secret);
            leg.inbound.set_compression(Some(64));
            leg.outbound.set_compression(Some(64));
            leg.phase = Phase::Configuration;
        }
        c_leg.phase = Phase::Configuration;
        let snapshot = Arc::new(SnapshotStore::new(Edition::Java));
        let world = Arc::new(World::new());
        let events = Arc::new(EventLog::new(10_000));
        let observer = Arc::new(Observer::new(
            snapshot.clone(),
            world.clone(),
            events.clone(),
        ));
        let (tx, rx) = mpsc::channel(64);
        let phase = Arc::new(PhaseCell::default());
        let relay = tokio::spawn(run(c_leg, u_leg, rx, observer.clone(), phase.clone()));
        Harness {
            client,
            server,
            inject: tx,
            phase,
            snapshot,
            events,
            observer,
            relay,
        }
    }

    pub fn login_packet() -> Vec<u8> {
        play::Login {
            entity_id: 42,
            hardcore: false,
            dimension_names: vec!["minecraft:overworld".into()],
            max_players: 20,
            view_distance: 10,
            simulation_distance: 10,
            reduced_debug_info: false,
            enable_respawn_screen: true,
            limited_crafting: false,
            spawn: SpawnInfo {
                dimension_type: 0,
                dimension_name: "minecraft:overworld".into(),
                hashed_seed: 1,
                game_mode: 1,
                previous_game_mode: None,
                is_debug: false,
                is_flat: true,
                death_location: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            online_mode: false,
            enforces_secure_chat: false,
        }
        .encode()
    }

    pub fn dimension_registry() -> Vec<u8> {
        RegistryData {
            registry: RegistryData::DIMENSION_TYPE.into(),
            entries: vec![RegistryEntry {
                id: "minecraft:overworld".into(),
                data: None,
            }],
        }
        .encode()
    }

    fn chat(s: &str) -> Vec<u8> {
        SystemChat {
            content: Text::literal(s),
            overlay: false,
        }
        .encode()
    }

    async fn recv_all(leg: &mut DuplexLeg, n: usize) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.push(leg.recv("relayed").await.unwrap());
        }
        out
    }

    #[tokio::test]
    async fn forwards_raw_both_ways_and_tracks_phases() {
        let mut h = harness();
        let long = "x".repeat(500);
        let s2c: Vec<Vec<u8>> = vec![
            dimension_registry(),
            [
                &[ids::configuration::clientbound::KEEP_ALIVE as u8][..],
                &[0, 0, 0, 0, 0, 0, 0, 5],
            ]
            .concat(),
            vec![ids::configuration::clientbound::FINISH_CONFIGURATION as u8],
            login_packet(),
            chat(&long),
            vec![ids::play::clientbound::START_CONFIGURATION as u8],
            // In configuration 0x20 is no packet the relay cares about; in play it would be
            // `disconnect`. The session must go on.
            vec![0x20, 1, 2, 3],
            vec![ids::configuration::clientbound::FINISH_CONFIGURATION as u8],
            chat("after"),
        ];
        let c2s: Vec<Vec<u8>> = vec![
            vec![
                ids::configuration::serverbound::CLIENT_INFORMATION as u8,
                1,
                2,
            ],
            vec![ids::configuration::serverbound::FINISH_CONFIGURATION as u8],
            MovePlayerPos {
                position: Vec3::new(1.5, 70.0, -2.5),
                flags: 1,
            }
            .encode(),
            vec![ids::play::serverbound::CONFIGURATION_ACKNOWLEDGED as u8],
            vec![ids::configuration::serverbound::FINISH_CONFIGURATION as u8],
            vec![0x3f; 300],
        ];
        for p in &s2c {
            h.server.send(p).await.unwrap();
        }
        for p in &c2s {
            h.client.send(p).await.unwrap();
        }
        assert_eq!(recv_all(&mut h.client, s2c.len()).await, s2c);
        assert_eq!(recv_all(&mut h.server, c2s.len()).await, c2s);
        // Let the observer catch up with the last batch.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(h.phase.is_play());
        let snap = h.snapshot.get();
        assert_eq!(snap.status, Status::Connected);
        assert_eq!(snap.position, Some(Vec3::new(1.5, 70.0, -2.5)));
        let msgs: Vec<String> = h
            .events
            .since(0, 1000)
            .into_iter()
            .filter_map(|s| match s.event {
                Event::Message { message, .. } => Some(message),
                _ => None,
            })
            .collect();
        assert_eq!(msgs, vec![long, "after".to_string()]);
        assert_eq!(h.observer.decode_errors(), 0);

        // Server disconnect: forwarded, then both legs close.
        let bye = play::Disconnect(crate::packets::Reason(Text::literal("bye"))).encode();
        h.server.send(&bye).await.unwrap();
        assert_eq!(h.client.recv("disconnect").await.unwrap(), bye);
        let end = tokio::time::timeout(Duration::from_secs(5), h.relay)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(end.side, Side::Server);
        assert_eq!(end.reason, "server sent disconnect");
        assert!(h.client.recv("eof").await.is_err());
        assert!(h.server.recv("eof").await.is_err());
        assert!(!h.phase.is_play());
        assert!(h.events.since(0, 1000).iter().any(|s| matches!(
            &s.event,
            Event::Disconnected { reason } if reason == "bye"
        )));
    }

    /// A 26.4.1 session: clientbound play ids differ from the internal ones. The relay forwards
    /// the wire bytes unchanged, tracks phases by internal id, the observer decodes with 779's
    /// ids, and injected (internal-id) packets are renumbered.
    #[tokio::test]
    async fn session_in_a_renumbered_version() {
        let v = crate::version::by_protocol(779).unwrap();
        let mut h = harness_for(v);
        let wire = |p: Vec<u8>| to_wire(v, Space::new(Phase::Play, Dir::Clientbound), &p).unwrap();
        let start_config = wire(vec![ids::play::clientbound::START_CONFIGURATION as u8]);
        assert_ne!(
            start_config[0] as i32,
            ids::play::clientbound::START_CONFIGURATION
        );
        let s2c: Vec<Vec<u8>> = vec![
            dimension_registry(),
            vec![ids::configuration::clientbound::FINISH_CONFIGURATION as u8],
            wire(login_packet()),
            wire(chat("hello 779")),
            // The internal id of `start_configuration` is some other packet in 779: no effect.
            vec![ids::play::clientbound::START_CONFIGURATION as u8, 0],
            wire(chat("still play")),
        ];
        h.client
            .send(&[ids::configuration::serverbound::FINISH_CONFIGURATION as u8])
            .await
            .unwrap();
        assert_eq!(recv_all(&mut h.server, 1).await.len(), 1);
        for p in &s2c {
            h.server.send(p).await.unwrap();
        }
        assert_eq!(recv_all(&mut h.client, s2c.len()).await, s2c);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(h.snapshot.get().status, Status::Connected);
        let msgs: Vec<String> = h
            .events
            .since(0, 1000)
            .into_iter()
            .filter_map(|s| match s.event {
                Event::Message { message, .. } => Some(message),
                _ => None,
            })
            .collect();
        assert_eq!(msgs, vec!["hello 779".to_string(), "still play".into()]);
        assert_eq!(h.observer.decode_errors(), 0);

        // Injection: internal ids in, the version's wire ids out.
        let cmd = ChatCommand {
            command: "time set day".into(),
        };
        inject(&h.inject, cmd.encode()).await.unwrap();
        let got = h.server.recv("injected").await.unwrap();
        assert_eq!(got, cmd.encode_for(v).unwrap());
        assert_eq!(ChatCommand::decode_for(v, &got).unwrap(), cmd);

        // `start_configuration` by its 779 wire id switches the clientbound direction.
        h.server.send(&start_config).await.unwrap();
        h.server.send(&chat("in configuration")).await.unwrap();
        assert_eq!(recv_all(&mut h.client, 2).await.len(), 2);
    }

    /// Quiet commands: while a window is open, feedback the filter attributes to the injected
    /// command is observed but not forwarded; everything else is forwarded, and a command typed
    /// by the human turns withholding off.
    #[tokio::test]
    async fn quiet_feedback_is_observed_but_not_forwarded() {
        let mut h = harness();
        h.client
            .send(&[ids::configuration::serverbound::FINISH_CONFIGURATION as u8])
            .await
            .unwrap();
        h.server.recv("finish").await.unwrap();
        let fill_ok = || {
            SystemChat {
                content: Text(crate::nbt::Value::Compound(vec![(
                    "translate".into(),
                    crate::nbt::Value::String("commands.fill.success".into()),
                )])),
                overlay: false,
            }
            .encode()
        };
        h.server
            .send(&[ids::configuration::clientbound::FINISH_CONFIGURATION as u8])
            .await
            .unwrap();
        h.client.recv("finish").await.unwrap();

        h.observer.quiet().arm("fill 0 0 0 1 1 1 minecraft:stone");
        h.server.send(&fill_ok()).await.unwrap();
        h.server.send(&chat("a plugin says hi")).await.unwrap();
        // Only the plugin's line reaches the client.
        assert_eq!(
            h.client.recv("chat").await.unwrap(),
            chat("a plugin says hi")
        );
        // The human types a command: from now on nothing is withheld in this window.
        let typed = ChatCommand {
            command: "fill 5 5 5 6 6 6 dirt".into(),
        }
        .encode();
        h.client.send(&typed).await.unwrap();
        assert_eq!(h.server.recv("typed").await.unwrap(), typed);
        h.server.send(&fill_ok()).await.unwrap();
        assert_eq!(h.client.recv("theirs").await.unwrap(), fill_ok());
        assert_eq!(h.observer.quiet().disarm(), 1);
        // Closed window: forwarded.
        h.server.send(&fill_ok()).await.unwrap();
        assert_eq!(h.client.recv("after").await.unwrap(), fill_ok());
        tokio::time::sleep(Duration::from_millis(50)).await;
        // The observer saw all four lines.
        let n = h
            .events
            .since(0, 1000)
            .iter()
            .filter(|s| matches!(&s.event, Event::Message { kind, .. } if kind == "system"))
            .count();
        assert_eq!(n, 4);
    }

    #[test]
    fn to_wire_renumbers_and_rejects_missing_packets() {
        let v = crate::version::by_protocol(779).unwrap();
        let cb = Space::new(Phase::Play, Dir::Clientbound);
        let p = chat("x");
        let w = to_wire(v, cb, &p).unwrap();
        assert_eq!(
            w[0] as i32,
            v.wire_id(cb, ids::play::clientbound::SYSTEM_CHAT).unwrap()
        );
        assert_eq!(w[1..], p[1..]);
        assert_eq!(to_wire(crate::version::oldest(), cb, &p).unwrap(), p);
        let mut motion = Writer::new();
        motion.varint(ids::play::clientbound::ADD_ENTITY_MOTION);
        let motion = motion.into_inner();
        let e = to_wire(crate::version::oldest(), cb, &motion).unwrap_err();
        assert!(
            e.to_string()
                .contains("add_entity_motion does not exist in 26.3"),
            "{e}"
        );
    }

    async fn inject(tx: &mpsc::Sender<Injection>, packet: Vec<u8>) -> Result<(), Error> {
        let (done, rx) = oneshot::channel();
        tx.send(Injection {
            packet,
            done: Some(done),
        })
        .await
        .unwrap();
        rx.await.unwrap()
    }

    #[tokio::test]
    async fn injection_serializes_with_client_packets() {
        let mut h = harness();
        // Not in play yet: refused, nothing sent.
        let cmd = ChatCommand {
            command: "time set day".into(),
        }
        .encode();
        assert_eq!(
            inject(&h.inject, cmd.clone()).await,
            Err(Error::NotConnected)
        );
        h.client
            .send(&[ids::configuration::serverbound::FINISH_CONFIGURATION as u8])
            .await
            .unwrap();
        assert_eq!(
            h.server.recv("finish").await.unwrap(),
            vec![ids::configuration::serverbound::FINISH_CONFIGURATION as u8]
        );
        while !h.phase.is_play() {
            tokio::task::yield_now().await;
        }

        let client_packets: Vec<Vec<u8>> = (0..200u32)
            .map(|i| {
                MovePlayerPos {
                    position: Vec3::new(i as f64, 64.0, 0.0),
                    flags: 0,
                }
                .encode()
            })
            .collect();
        let injected: Vec<Vec<u8>> = (0..50)
            .map(|i| {
                ChatCommand {
                    command: format!("say {i}"),
                }
                .encode()
            })
            .collect();
        let mut client = h.client;
        let cp = client_packets.clone();
        let writer = tokio::spawn(async move {
            for p in &cp {
                client.send(p).await.unwrap();
            }
            client
        });
        let tx = h.inject.clone();
        let inj = injected.clone();
        let injector = tokio::spawn(async move {
            for p in inj {
                inject(&tx, p).await.unwrap();
            }
        });
        let got = recv_all(&mut h.server, client_packets.len() + injected.len()).await;
        writer.await.unwrap();
        injector.await.unwrap();
        // Every packet arrives whole; each source keeps its order.
        let from_client: Vec<_> = got
            .iter()
            .filter(|p| p[0] as i32 == ids::play::serverbound::MOVE_PLAYER_POS)
            .cloned()
            .collect();
        let from_proxy: Vec<_> = got
            .iter()
            .filter(|p| p[0] as i32 == ids::play::serverbound::CHAT_COMMAND)
            .cloned()
            .collect();
        assert_eq!(from_client, client_packets);
        assert_eq!(from_proxy, injected);
        // Injected commands are not mistaken for the client's own.
        assert_eq!(h.observer.learned().unsigned_commands, 0);
    }

    #[tokio::test]
    async fn packets_buffered_during_login_are_forwarded_at_once() {
        // The client sends client_information right behind login_acknowledged, so it can
        // already sit in the leg's buffer when the relay starts.
        let (mut client, mut c_leg) = pair("proxy", "client");
        let (u_leg, mut server) = pair("server", "proxy");
        c_leg.phase = Phase::Configuration;
        let info = vec![
            ids::configuration::serverbound::CLIENT_INFORMATION as u8,
            7,
            7,
        ];
        c_leg.inbound.push(&crate::frame::encode_frame(&info, None));
        let mut u_leg = u_leg;
        u_leg.phase = Phase::Configuration;
        let snapshot = Arc::new(SnapshotStore::new(Edition::Java));
        let observer = Arc::new(Observer::new(
            snapshot,
            Arc::new(World::new()),
            Arc::new(EventLog::new(10)),
        ));
        let (_tx, rx) = mpsc::channel(1);
        let relay = tokio::spawn(run(
            c_leg,
            u_leg,
            rx,
            observer,
            Arc::new(PhaseCell::default()),
        ));
        let got = tokio::time::timeout(Duration::from_secs(1), server.recv("info"))
            .await
            .expect("forwarded without further client traffic")
            .unwrap();
        assert_eq!(got, info);
        client.close().await;
        drop(client);
        relay.await.unwrap();
    }

    #[tokio::test]
    async fn client_close_ends_the_session() {
        let h = harness();
        drop(h.client);
        let end = tokio::time::timeout(Duration::from_secs(5), h.relay)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(end.side, Side::Client);
        let mut server = h.server;
        assert!(server.recv("eof").await.is_err());
    }
}
