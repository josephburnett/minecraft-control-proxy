//! Test support: a scripted [`Backend`] that records every action.
//!
//! Used by this crate's tool tests and by the binary's adapter tests. Not used in production.

use crate::{
    Backend, BlockPos, BlockState, BoxFuture, CommandResult, Edition, Error, EventLog, Snapshot,
    Status, World,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One recorded backend action.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Chat(String),
    Command(String, Duration),
    Place(BlockPos, BlockState),
}

type Hook = Box<dyn Fn(&MockBackend, &str) + Send + Sync>;

/// A [`Backend`] with scripted results. Commands succeed (`success: Some(true)`) unless a result
/// was queued with [`push_command_result`](Self::push_command_result).
pub struct MockBackend {
    name: String,
    edition: Edition,
    snapshot: Mutex<Snapshot>,
    world: Arc<World>,
    events: Arc<EventLog>,
    calls: Mutex<Vec<Call>>,
    command_results: Mutex<VecDeque<Result<CommandResult, Error>>>,
    place_results: Mutex<VecDeque<Result<(), Error>>>,
    on_command: Mutex<Option<Hook>>,
    quiet: Mutex<Vec<String>>,
    data_version: Mutex<Option<i32>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl MockBackend {
    pub fn new(name: &str, edition: Edition) -> MockBackend {
        MockBackend {
            name: name.to_string(),
            edition,
            snapshot: Mutex::new(Snapshot::empty(edition)),
            world: Arc::new(World::new()),
            events: Arc::new(EventLog::default()),
            calls: Mutex::new(Vec::new()),
            command_results: Mutex::new(VecDeque::new()),
            place_results: Mutex::new(VecDeque::new()),
            on_command: Mutex::new(None),
            quiet: Mutex::new(Vec::new()),
            data_version: Mutex::new(None),
        }
    }

    pub fn with_status(self, status: Status) -> MockBackend {
        self.update_snapshot(|s| s.status = status);
        self
    }

    pub fn update_snapshot(&self, f: impl FnOnce(&mut Snapshot)) {
        f(&mut lock(&self.snapshot));
    }

    pub fn push_command_result(&self, r: Result<CommandResult, Error>) {
        lock(&self.command_results).push_back(r);
    }

    pub fn push_place_result(&self, r: Result<(), Error>) {
        lock(&self.place_results).push_back(r);
    }

    /// Run `f` whenever a command is executed (before its result is returned).
    pub fn on_command(&self, f: impl Fn(&MockBackend, &str) + Send + Sync + 'static) {
        *lock(&self.on_command) = Some(Box::new(f));
    }

    pub fn calls(&self) -> Vec<Call> {
        lock(&self.calls).clone()
    }

    /// Commands run so far, in order.
    pub fn commands(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::Command(s, _) => Some(s),
                _ => None,
            })
            .collect()
    }

    /// Commands run with [`Backend::run_command_quiet`] (also recorded in [`calls`](Self::calls)).
    pub fn quiet_commands(&self) -> Vec<String> {
        lock(&self.quiet).clone()
    }

    pub fn set_data_version(&self, v: Option<i32>) {
        *lock(&self.data_version) = v;
    }

    pub fn world_ref(&self) -> &Arc<World> {
        &self.world
    }

    pub fn events_ref(&self) -> &Arc<EventLog> {
        &self.events
    }
}

impl Backend for MockBackend {
    fn name(&self) -> &str {
        &self.name
    }

    fn edition(&self) -> Edition {
        self.edition
    }

    fn snapshot(&self) -> Snapshot {
        lock(&self.snapshot).clone()
    }

    fn world(&self) -> Arc<World> {
        self.world.clone()
    }

    fn events(&self) -> Arc<EventLog> {
        self.events.clone()
    }

    fn send_chat<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), Error>> {
        lock(&self.calls).push(Call::Chat(text.to_string()));
        Box::pin(async { Ok(()) })
    }

    fn run_command<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<CommandResult, Error>> {
        lock(&self.calls).push(Call::Command(command.to_string(), timeout));
        if let Some(hook) = lock(&self.on_command).as_ref() {
            hook(self, command);
        }
        let r = lock(&self.command_results).pop_front().unwrap_or_else(|| {
            Ok(CommandResult {
                command: command.to_string(),
                success: Some(true),
                output: Vec::new(),
                elapsed_ms: 1,
                withheld: 0,
            })
        });
        Box::pin(async move { r })
    }

    /// Runs the command as [`run_command`](Backend::run_command) does and reports one withheld
    /// line per successful command.
    fn run_command_quiet<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<CommandResult, Error>> {
        lock(&self.quiet).push(command.to_string());
        let fut = self.run_command(command, timeout);
        Box::pin(async move {
            let mut r = fut.await?;
            if r.success == Some(true) {
                r.withheld = 1;
            }
            Ok(r)
        })
    }

    fn quiet_supported(&self) -> bool {
        self.edition == Edition::Java
    }

    fn data_version(&self) -> Option<i32> {
        *lock(&self.data_version)
    }

    fn place_block<'a>(
        &'a self,
        pos: BlockPos,
        block: &'a BlockState,
    ) -> BoxFuture<'a, Result<(), Error>> {
        lock(&self.calls).push(Call::Place(pos, block.clone()));
        let r = lock(&self.place_results).pop_front().unwrap_or(Ok(()));
        Box::pin(async move { r })
    }
}
