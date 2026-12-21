//! Live player/server state assembled from decoded packets.

use crate::types::*;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub status: Status,
    pub edition: Edition,
    pub server: Option<String>,
    pub player_name: Option<String>,
    pub player_id: Option<String>,
    pub position: Option<Vec3>,
    pub yaw: f32,
    pub pitch: f32,
    pub dimension: Dimension,
    pub health: Option<f32>,
    pub game_mode: Option<GameMode>,
    pub world_time: Option<i64>,
    pub players: Vec<PlayerInfo>,
    pub entities: Vec<Entity>,
    pub inventory: Vec<ItemStack>,
    pub held_slot: Option<u32>,
    /// Set while the game client speaks a protocol the backend has no data for: the session
    /// is relayed but not observed, and tools that act refuse with this text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported_version: Option<String>,
    /// Watched packets of this session that the proxy could not decode, by packet name with a
    /// count: the game still works, but what those packets carry is missing from the tools.
    /// The log has each one's bytes.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub undecoded: std::collections::BTreeMap<String, u64>,
}

impl Snapshot {
    pub fn empty(edition: Edition) -> Snapshot {
        Snapshot {
            status: Status::WaitingForClient,
            edition,
            server: None,
            player_name: None,
            player_id: None,
            position: None,
            yaw: 0.0,
            pitch: 0.0,
            dimension: Dimension::Overworld,
            health: None,
            game_mode: None,
            world_time: None,
            players: Vec::new(),
            entities: Vec::new(),
            inventory: Vec::new(),
            held_slot: None,
            unsupported_version: None,
            undecoded: std::collections::BTreeMap::new(),
        }
    }
}

/// Mutex-guarded snapshot that backends update from their relay tasks.
pub struct SnapshotStore {
    inner: Mutex<Snapshot>,
}

impl SnapshotStore {
    pub fn new(edition: Edition) -> SnapshotStore {
        SnapshotStore {
            inner: Mutex::new(Snapshot::empty(edition)),
        }
    }

    pub fn get(&self) -> Snapshot {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn update<R>(&self, f: impl FnOnce(&mut Snapshot) -> R) -> R {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g)
    }

    /// Reset per-session state while keeping edition and server.
    pub fn reset_session(&self, status: Status) {
        self.update(|s| {
            let edition = s.edition;
            let server = s.server.clone();
            *s = Snapshot::empty(edition);
            s.server = server;
            s.status = status;
        });
    }
}
