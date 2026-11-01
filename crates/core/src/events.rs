//! Event log: a bounded ring buffer of stamped events with a notifier for long polling.

use crate::types::*;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Status {
        status: Status,
        detail: Option<String>,
    },
    Chat {
        source: Option<String>,
        message: String,
        outgoing: bool,
    },
    /// Server message that is not player chat (system, tip, popup, action bar, title).
    Message {
        kind: String,
        message: String,
    },
    CommandOutput {
        command: Option<String>,
        success: Option<bool>,
        output: Vec<String>,
    },
    Moved {
        position: Vec3,
        yaw: f32,
        pitch: f32,
    },
    DimensionChanged {
        dimension: Dimension,
    },
    PlayerJoined {
        player: PlayerInfo,
    },
    PlayerLeft {
        player: PlayerInfo,
    },
    BlockChanged {
        pos: BlockPos,
        block: BlockState,
    },
    ChunkLoaded {
        dimension: Dimension,
        cx: i32,
        cz: i32,
    },
    ChunkUnloaded {
        dimension: Dimension,
        cx: i32,
        cz: i32,
    },
    EntityAdded {
        entity: Entity,
    },
    EntityRemoved {
        id: u64,
    },
    Health {
        health: f32,
    },
    Died {
        message: Option<String>,
    },
    TimeChanged {
        time: i64,
    },
    InventoryChanged,
    HeldSlotChanged {
        slot: u32,
    },
    Disconnected {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stamped {
    pub seq: u64,
    /// Milliseconds since the Unix epoch.
    pub time_ms: u64,
    #[serde(flatten)]
    pub event: Event,
}

struct Inner {
    buf: VecDeque<Stamped>,
    next_seq: u64,
}

/// Thread-safe bounded event log.
pub struct EventLog {
    inner: Mutex<Inner>,
    notify: Notify,
    capacity: usize,
}

impl Default for EventLog {
    fn default() -> Self {
        EventLog::new(20_000)
    }
}

impl EventLog {
    pub fn new(capacity: usize) -> EventLog {
        EventLog {
            inner: Mutex::new(Inner {
                buf: VecDeque::with_capacity(capacity.min(4096)),
                next_seq: 1,
            }),
            notify: Notify::new(),
            capacity,
        }
    }

    pub fn push(&self, event: Event) -> u64 {
        let seq;
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            seq = g.next_seq;
            g.next_seq += 1;
            if g.buf.len() >= self.capacity {
                g.buf.pop_front();
            }
            g.buf.push_back(Stamped {
                seq,
                time_ms: now_ms(),
                event,
            });
        }
        self.notify.notify_waiters();
        seq
    }

    /// Sequence number the next event will get.
    pub fn next_seq(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .next_seq
    }

    /// Events with `seq > after`, oldest first, at most `max`.
    pub fn since(&self, after: u64, max: usize) -> Vec<Stamped> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.buf
            .iter()
            .filter(|s| s.seq > after)
            .take(max)
            .cloned()
            .collect()
    }

    /// Like [`since`](Self::since) but waits up to `timeout` for at least one event.
    pub async fn wait_since(&self, after: u64, max: usize, timeout: Duration) -> Vec<Stamped> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.notify.notified();
            let got = self.since(after, max);
            if !got.is_empty() {
                return got;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.since(after, max);
            }
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ring_buffer_and_wait() {
        let log = EventLog::new(3);
        for i in 0..5 {
            log.push(Event::TimeChanged { time: i });
        }
        let all = log.since(0, 100);
        assert_eq!(all.iter().map(|s| s.seq).collect::<Vec<_>>(), vec![3, 4, 5]);
        assert!(log.since(5, 10).is_empty());

        let log = std::sync::Arc::new(EventLog::new(10));
        let l2 = log.clone();
        let waiter =
            tokio::spawn(async move { l2.wait_since(0, 10, Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        log.push(Event::Health { health: 20.0 });
        let got = waiter.await.unwrap();
        assert_eq!(got.len(), 1);

        let empty = log.wait_since(1, 10, Duration::from_millis(10)).await;
        assert!(empty.is_empty());
    }
}
