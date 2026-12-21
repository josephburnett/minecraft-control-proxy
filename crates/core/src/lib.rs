//! Edition-agnostic core of mcbridge.
//!
//! Everything here is shared by the Bedrock and Java backends and by the MCP tool layer:
//! the data model ([`types`]), the [`EventLog`], the block [`World`], the [`Snapshot`] of
//! live player/server state, the [`Backend`] trait that each edition implements, and the
//! MCP [`tools`] executed against backends.

pub mod build;
pub mod events;
pub mod nbt;
pub mod schematic;
pub mod snapshot;
pub mod structures;
pub mod testing;
pub mod tools;
pub mod transform;
pub mod types;
pub mod world;

pub use events::{Event, EventLog, Stamped};
pub use snapshot::{Snapshot, SnapshotStore};
pub use types::*;
pub use world::World;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// Boxed future used by the object-safe [`Backend`] trait.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Errors returned by backend actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No game client / upstream session is active.
    NotConnected,
    /// The operation is not available on this edition or in this state.
    Unsupported(String),
    /// The action's preconditions are not met (e.g. wrong held item for a placement).
    Precondition(String),
    /// A reply was not observed in time.
    Timeout,
    /// Protocol-level failure.
    Protocol(String),
    /// Transport failure.
    Io(String),
    /// Invalid arguments.
    Invalid(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotConnected => write!(f, "not connected"),
            Error::Unsupported(s) => write!(f, "unsupported: {s}"),
            Error::Precondition(s) => write!(f, "precondition failed: {s}"),
            Error::Timeout => write!(f, "timed out"),
            Error::Protocol(s) => write!(f, "protocol error: {s}"),
            Error::Io(s) => write!(f, "io error: {s}"),
            Error::Invalid(s) => write!(f, "invalid: {s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.to_string())
    }
}

/// Result of running one command as the player.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CommandResult {
    pub command: String,
    /// `None` when the edition cannot tell (Java gives no structured result).
    pub success: Option<bool>,
    /// Output lines attributed to this command, already resolved to plain text.
    pub output: Vec<String>,
    pub elapsed_ms: u64,
    /// Output lines withheld from the game client (quiet commands); still listed in `output`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub withheld: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// An edition backend: one proxy (listener + upstream) that exposes observation and actions.
///
/// Implementations must be cheap to clone behind an `Arc` and safe to call from the MCP task
/// while the relay tasks run. Observation methods never block on the network.
pub trait Backend: Send + Sync {
    /// Stable name of this proxy from the configuration (`target` in tools).
    fn name(&self) -> &str;
    fn edition(&self) -> Edition;
    /// Current connection status and player/server state.
    fn snapshot(&self) -> Snapshot;
    /// Shared block world filled from the stream.
    fn world(&self) -> Arc<World>;
    /// Event log fed from the stream.
    fn events(&self) -> Arc<EventLog>;

    /// Send a chat message as the player.
    fn send_chat<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), Error>>;

    /// Run a command as the player (no leading slash) and collect its output for up to `timeout`.
    fn run_command<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<CommandResult, Error>>;

    /// Like [`run_command`](Self::run_command), but the command's feedback is withheld from the
    /// game client where the backend can attribute it safely (see [`quiet_supported`]). The
    /// output is collected as usual. The default runs the command normally.
    ///
    /// [`quiet_supported`]: Self::quiet_supported
    fn run_command_quiet<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<CommandResult, Error>> {
        self.run_command(command, timeout)
    }

    /// Whether [`run_command_quiet`](Self::run_command_quiet) can withhold feedback.
    fn quiet_supported(&self) -> bool {
        false
    }

    /// Minecraft data version of the current session (Java `DataVersion`), when known.
    fn data_version(&self) -> Option<i32> {
        None
    }

    /// Place a block with the faithful client packet sequence. Backends that cannot return
    /// [`Error::Unsupported`].
    fn place_block<'a>(
        &'a self,
        pos: BlockPos,
        block: &'a BlockState,
    ) -> BoxFuture<'a, Result<(), Error>>;
}
