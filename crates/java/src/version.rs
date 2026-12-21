//! Supported game versions and the data that differs between them.
//!
//! Each bundled release ([`crate::supported`], generated from `data/<version>/`) is a static
//! [`Version`]: its packet id table, block states, items, entity types, data component types and
//! English translations. Everything is parsed on first use and lives for the program, so a
//! session holds a `&'static Version` and passes it around for free.
//!
//! **Selection.** A connection's version is the protocol the game client declares in its
//! handshake ([`support`]); the proxy forwards that protocol upstream unchanged, so both legs
//! of a session speak the same version. A protocol newer than every bundled one is attempted
//! with the newest version's login and then relayed opaquely, with observation and tools off
//! ([`Support::Newer`]); an older or in-between protocol is refused with
//! [`unsupported_message`]. Server list pings work for any protocol.
//!
//! **Packet ids.** The crate's code names packets by *internal* ids ([`crate::packet_ids`]): the
//! union of every bundled version's packets, equal to the oldest version's wire ids, with later
//! additions appended. A [`PacketTable`] maps a version's wire ids to internal ids and back with
//! one array index each, so the per-packet cost on the relay's hot path is unchanged.

use crate::packets::{Direction, Space, State};
use crate::registry::{BlockRegistry, NameRegistry};
use crate::text::Lang;
use std::sync::OnceLock;

pub use crate::supported::ALL;

/// The bundled data files of one version (see `data/README.md`).
pub struct Sources {
    pub name: &'static str,
    pub protocol: i32,
    /// World version of the release (`DataVersion` in structure files).
    pub data_version: i32,
    /// `packets.txt`: `protocol <n>`, `data_version <n>`, then `<state> <direction> <id> <name>`
    /// lines.
    pub packets: &'static str,
    pub blocks: &'static str,
    pub items: &'static str,
    pub entity_types: &'static str,
    pub data_components: &'static str,
    pub lang: &'static str,
}

/// One supported release.
pub struct Version {
    src: Sources,
    packets: OnceLock<PacketTable>,
    blocks: OnceLock<BlockRegistry>,
    items: OnceLock<NameRegistry>,
    entity_types: OnceLock<NameRegistry>,
    data_components: OnceLock<NameRegistry>,
    lang: OnceLock<Lang>,
}

impl std::fmt::Debug for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (protocol {})", self.src.name, self.src.protocol)
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Version) -> bool {
        self.src.protocol == other.src.protocol
    }
}

impl Eq for Version {}

impl Version {
    pub const fn new(src: Sources) -> Version {
        Version {
            src,
            packets: OnceLock::new(),
            blocks: OnceLock::new(),
            items: OnceLock::new(),
            entity_types: OnceLock::new(),
            data_components: OnceLock::new(),
            lang: OnceLock::new(),
        }
    }

    /// Release name (`26.3`).
    pub fn name(&self) -> &'static str {
        self.src.name
    }

    /// Protocol version number (`777`).
    pub fn protocol(&self) -> i32 {
        self.src.protocol
    }

    /// World version (`DataVersion` of structure files saved in this release).
    pub fn data_version(&self) -> i32 {
        self.src.data_version
    }

    pub fn packets(&self) -> &PacketTable {
        self.packets
            .get_or_init(|| PacketTable::parse(self.src.name, self.src.packets))
    }

    /// Block-state registry (global palette).
    pub fn blocks(&self) -> &BlockRegistry {
        self.blocks
            .get_or_init(|| BlockRegistry::parse(self.src.blocks))
    }

    /// `minecraft:item` registry.
    pub fn items(&self) -> &NameRegistry {
        self.items
            .get_or_init(|| NameRegistry::parse(self.src.items))
    }

    /// `minecraft:entity_type` registry.
    pub fn entity_types(&self) -> &NameRegistry {
        self.entity_types
            .get_or_init(|| NameRegistry::parse(self.src.entity_types))
    }

    /// `minecraft:data_component_type` registry.
    pub fn data_components(&self) -> &NameRegistry {
        self.data_components
            .get_or_init(|| NameRegistry::parse(self.src.data_components))
    }

    /// English translations.
    pub fn lang(&self) -> &Lang {
        self.lang.get_or_init(|| Lang::parse(self.src.lang))
    }

    /// Whether this is protocol `protocol` or later: packet layouts that changed in a release
    /// branch on this (`v.since(779)`).
    #[inline]
    pub fn since(&self, protocol: i32) -> bool {
        self.src.protocol >= protocol
    }

    /// Internal id of a wire id, `-1` when the version has no such packet.
    #[inline]
    pub fn internal_id(&self, space: Space, wire: i32) -> i32 {
        self.packets().internal(space, wire)
    }

    /// Wire id of an internal id, if this version has the packet.
    #[inline]
    pub fn wire_id(&self, space: Space, internal: i32) -> Option<i32> {
        self.packets().wire(space, internal)
    }
}

/// How the proxy handles a client's protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    /// A bundled version: full observation and tools.
    Bundled(&'static Version),
    /// Newer than every bundled version: log in with this version's (the newest) login flow,
    /// which rarely changes, then relay configuration and play without knowing their packet
    /// ids. Playing works; observation and tools are off.
    Newer(&'static Version),
    /// Older than the oldest bundled version, or between two bundled ones: refused.
    Refused,
}

/// [`Support`] for a handshake's protocol number.
pub fn support(protocol: i32) -> Support {
    match by_protocol(protocol) {
        Some(v) => Support::Bundled(v),
        None if protocol > latest().protocol() => Support::Newer(latest()),
        None => Support::Refused,
    }
}

/// What `status` and the tools say about a session on a protocol newer than every bundled one.
pub fn unsupported_note(protocol: i32) -> String {
    format!(
        "protocol {protocol}; playing works, tools are off until mcbridge is updated: run make \
         add-version (mcbridge supports Minecraft {})",
        supported_names()
    )
}

/// The version for a handshake's protocol number, if bundled.
pub fn by_protocol(protocol: i32) -> Option<&'static Version> {
    ALL.iter().copied().find(|v| v.protocol() == protocol)
}

/// The oldest bundled version: internal packet ids equal its wire ids, and it is the context of
/// [`crate::packets::Packet::decode`] and [`crate::codec::Reader::new`].
pub fn oldest() -> &'static Version {
    ALL[0]
}

/// The newest bundled version (what the proxy speaks when it starts a connection itself, and
/// whose translations render text outside a session).
pub fn latest() -> &'static Version {
    ALL[ALL.len() - 1]
}

/// `26.3 and 26.4.1` (or `a, b and c`).
pub fn supported_names() -> String {
    let names: Vec<&str> = ALL.iter().map(|v| v.name()).collect();
    join_names(&names)
}

fn join_names(names: &[&str]) -> String {
    match names.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// Login refusal for a client on a protocol the proxy does not bundle.
pub fn unsupported_message(protocol: i32) -> String {
    format!(
        "mcbridge supports Minecraft {}; this client uses protocol {protocol}",
        supported_names()
    )
}

const STATES: [State; 5] = [
    State::Handshake,
    State::Status,
    State::Login,
    State::Configuration,
    State::Play,
];
const DIRECTIONS: [Direction; 2] = [Direction::Serverbound, Direction::Clientbound];

fn state_name(s: State) -> &'static str {
    match s {
        State::Handshake => "handshake",
        State::Status => "status",
        State::Login => "login",
        State::Configuration => "configuration",
        State::Play => "play",
    }
}

fn direction_name(d: Direction) -> &'static str {
    match d {
        Direction::Serverbound => "serverbound",
        Direction::Clientbound => "clientbound",
    }
}

/// Wire id <-> internal id, per state and direction.
#[derive(Debug)]
pub struct PacketTable {
    /// `[space][wire id]` -> internal id.
    to_internal: [Vec<i32>; Space::COUNT],
    /// `[space][internal id]` -> wire id, `-1` when absent.
    to_wire: [Vec<i32>; Space::COUNT],
}

impl PacketTable {
    /// Parse `packets.txt` against the internal name tables. Bundled data is generated with
    /// those tables, so a packet missing from them is a build inconsistency and panics (the
    /// unit tests parse every bundled version).
    fn parse(version: &str, src: &str) -> PacketTable {
        let mut to_internal: [Vec<i32>; Space::COUNT] = Default::default();
        let mut to_wire: [Vec<i32>; Space::COUNT] = Default::default();
        for state in STATES {
            for dir in DIRECTIONS {
                let space = Space::new(state, dir);
                to_wire[space.index()] = vec![-1; crate::packets::internal_names(space).len()];
            }
        }
        for line in src
            .lines()
            .skip(1)
            .filter(|l| !l.is_empty() && !l.starts_with("data_version "))
        {
            let f: Vec<&str> = line.split(' ').collect();
            let [state, dir, wire, name] = f.as_slice() else {
                panic!("{version}/packets.txt: bad line {line:?}");
            };
            let state = STATES.into_iter().find(|s| state_name(*s) == *state);
            let dir = DIRECTIONS.into_iter().find(|d| direction_name(*d) == *dir);
            let (Some(state), Some(dir), Ok(wire)) = (state, dir, wire.parse::<usize>()) else {
                panic!("{version}/packets.txt: bad line {line:?}");
            };
            let space = Space::new(state, dir);
            let Some(internal) = crate::packets::internal_names(space)
                .iter()
                .position(|n| n == name)
            else {
                panic!("{version}/packets.txt: {name} has no internal id (rerun gendata)");
            };
            let ti = &mut to_internal[space.index()];
            if ti.len() <= wire {
                ti.resize(wire + 1, -1);
            }
            ti[wire] = internal as i32;
            to_wire[space.index()][internal] = wire as i32;
        }
        PacketTable {
            to_internal,
            to_wire,
        }
    }

    /// Internal id of a wire id, `-1` when unknown.
    #[inline]
    pub fn internal(&self, space: Space, wire: i32) -> i32 {
        usize::try_from(wire)
            .ok()
            .and_then(|w| self.to_internal[space.index()].get(w).copied())
            .unwrap_or(-1)
    }

    /// Wire id of an internal id, if the version has the packet.
    #[inline]
    pub fn wire(&self, space: Space, internal: i32) -> Option<i32> {
        usize::try_from(internal)
            .ok()
            .and_then(|i| self.to_wire[space.index()].get(i).copied())
            .filter(|w| *w >= 0)
    }

    /// Number of wire ids in a state and direction.
    pub fn len(&self, space: Space) -> usize {
        self.to_internal[space.index()].len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::ids;

    const PLAY_CB: Space = Space::new(State::Play, Direction::Clientbound);
    const LOGIN_CB: Space = Space::new(State::Login, Direction::Clientbound);

    #[test]
    fn every_bundled_version_parses() {
        let mut protocols: Vec<i32> = ALL.iter().map(|v| v.protocol()).collect();
        protocols.dedup();
        assert_eq!(
            protocols.len(),
            ALL.len(),
            "protocols are distinct and sorted"
        );
        for v in ALL {
            assert!(v.blocks().state_count() > 0, "{v:?}");
            assert!(!v.items().is_empty(), "{v:?}");
            assert!(!v.entity_types().is_empty(), "{v:?}");
            assert!(!v.data_components().is_empty(), "{v:?}");
            assert!(v.lang().translation("chat.type.text").is_some(), "{v:?}");
            // Every wire id maps to an internal id and back.
            for state in STATES {
                for dir in DIRECTIONS {
                    let space = Space::new(state, dir);
                    let t = v.packets();
                    for wire in 0..t.len(space) as i32 {
                        let internal = t.internal(space, wire);
                        assert!(internal >= 0, "{v:?} {space:?} {wire}");
                        assert_eq!(t.wire(space, internal), Some(wire));
                    }
                }
            }
        }
    }

    #[test]
    fn oldest_version_wire_ids_are_internal_ids() {
        let v = oldest();
        assert_eq!(v.name(), "26.3");
        assert_eq!(v.protocol(), 777);
        for state in STATES {
            for dir in DIRECTIONS {
                let space = Space::new(state, dir);
                for wire in 0..v.packets().len(space) as i32 {
                    assert_eq!(v.internal_id(space, wire), wire);
                }
            }
        }
        assert_eq!(
            v.wire_id(PLAY_CB, ids::play::clientbound::ADD_ENTITY_MOTION),
            None
        );
    }

    #[test]
    fn protocol_779_renumbers() {
        let v = by_protocol(779).unwrap();
        assert_eq!(v.name(), "26.4.1");
        assert_eq!(v.blocks().state_count(), 37840);
        // Clientbound play ids moved; the table maps both ways.
        let sys = ids::play::clientbound::SYSTEM_CHAT;
        let wire = v.wire_id(PLAY_CB, sys).unwrap();
        assert_ne!(wire, sys);
        assert_eq!(v.internal_id(PLAY_CB, wire), sys);
        assert!(
            v.wire_id(PLAY_CB, ids::play::clientbound::ADD_ENTITY_MOTION)
                .is_some()
        );
        // Login: `hello` became `key`; `login_compression` became `setup_compression`.
        assert_eq!(v.wire_id(LOGIN_CB, ids::login::clientbound::HELLO), None);
        assert_eq!(v.wire_id(LOGIN_CB, ids::login::clientbound::KEY), Some(1));
        assert_eq!(
            v.internal_id(LOGIN_CB, 3),
            ids::login::clientbound::SETUP_COMPRESSION
        );
        assert_eq!(v.internal_id(LOGIN_CB, 99), -1);
    }

    #[test]
    fn newer_protocols_fall_back_and_others_are_refused() {
        let newest = latest();
        assert_eq!(support(777), Support::Bundled(oldest()));
        assert_eq!(support(newest.protocol()), Support::Bundled(newest));
        assert_eq!(support(newest.protocol() + 1), Support::Newer(newest));
        assert_eq!(support(9999), Support::Newer(newest));
        assert_eq!(support(770), Support::Refused, "older than the oldest");
        assert_eq!(
            support(778),
            Support::Refused,
            "between two bundled versions"
        );
        assert_eq!(support(-1), Support::Refused);
        let note = unsupported_note(9999);
        assert!(
            note.starts_with("protocol 9999; playing works, tools are off"),
            "{note}"
        );
        assert!(note.contains("run make add-version"), "{note}");
    }

    #[test]
    fn selection_and_refusal_message() {
        assert_eq!(by_protocol(777).map(Version::name), Some("26.3"));
        assert!(by_protocol(778).is_none());
        assert_eq!(join_names(&["26.3"]), "26.3");
        assert_eq!(join_names(&["26.3", "26.4.1"]), "26.3 and 26.4.1");
        assert_eq!(join_names(&["a", "b", "c"]), "a, b and c");
        // Holds for any set of bundled versions, so adding one does not break it.
        assert!(supported_names().starts_with("26.3"));
        assert!(supported_names().contains("26.4.1"));
        assert_eq!(
            unsupported_message(770),
            format!(
                "mcbridge supports Minecraft {}; this client uses protocol 770",
                supported_names()
            )
        );
        assert_eq!(latest().protocol(), ALL[ALL.len() - 1].protocol());
        assert!(latest().protocol() >= 779);
    }
}
