//! Faithful actions: commands and chat as the player.
//!
//! **Commands** go out as `chat_command` (unsigned), the packet the 26.3 client itself sends
//! for a command without signable arguments. Its only field is the command string, which the
//! client prepares from the chat box like this, and so does [`prepare_command`]: trim,
//! collapse every run of whitespace to one space (`StringUtils.normalizeSpace`), drop the
//! leading `/`. Characters the server treats as illegal in chat (`§`, control characters,
//! DEL) make it disconnect the player, so such commands are refused locally.
//!
//! Commands are serialized per proxy: one in flight at a time, the next waits. Feedback is
//! every non-overlay `system_chat` line that arrives after the command was written, until no
//! further line has arrived for [`QUIET`] or the caller's timeout passes. The result's
//! `success` is `Some(false)` when the first line is a failure (a known failure translation
//! key, see [`is_failure_key`], or a red top-level component carrying a `command*`,
//! `argument*`, `parsing*` or `permissions*` key), `Some(true)` when any feedback arrived,
//! and `None` when nothing arrived before the timeout.
//!
//! **Chat** is sent as `/tellraw @a [{"text":"<Name> "},{"text":"message"}]` through the same
//! command path. The real client signs its chat with its chat session (keys bound to the
//! player's account, an ordered message chain and last-seen acknowledgements); injecting a
//! `chat` packet as the player would break that chain or require forging signatures, which
//! gets the player kicked on servers that enforce secure chat. `tellraw` needs operator
//! permission (level 2).

use crate::observe::{FeedbackLine, Observer};
use crate::packets::Packet;
use crate::packets::play::ChatCommand;
use crate::relay::{Injection, PhaseCell};
use mccore::{CommandResult, Error, Event, EventLog};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// How long to keep collecting after the last feedback line.
pub const QUIET: Duration = Duration::from_millis(100);

/// Normalize a command the way the client's chat screen does before sending it. Errors for
/// empty commands and characters the server rejects with a disconnect.
pub fn prepare_command(command: &str) -> Result<String, Error> {
    // Commons Lang `normalizeSpace`: `\s` (space, \t, \n, \x0B, \f, \r) and NBSP.
    let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r' | '\u{a0}');
    let normalized = command
        .split(is_space)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let cmd = normalized
        .strip_prefix('/')
        .unwrap_or(&normalized)
        .to_string();
    if cmd.is_empty() {
        return Err(Error::Invalid("empty command".into()));
    }
    if let Some(c) = cmd
        .chars()
        .find(|c| *c == '\u{a7}' || *c < ' ' || *c == '\u{7f}')
    {
        return Err(Error::Invalid(format!(
            "command contains {c:?}, which the server treats as an illegal chat character \
             and answers with a disconnect"
        )));
    }
    Ok(cmd)
}

/// Translation keys of command failures (the server's red error messages).
pub fn is_failure_key(key: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "command.unknown.",
        "command.expected.",
        "command.exception",
        "command.failed",
        "command.context.",
        "argument.",
        "arguments.",
        "parsing.",
        "permissions.requires.",
        "chat.disabled.",
        "multiplayer.disconnect.",
    ];
    if PREFIXES.iter().any(|p| key.starts_with(p)) || key == "command.unknown" {
        return true;
    }
    // `commands.<name>.failed`, `commands.<name>.failed.<reason>`, `commands.<name>.invalid*`
    // and the generic `commands.*.error`.
    if let Some(rest) = key.strip_prefix("commands.") {
        return rest.split('.').skip(1).any(|part| {
            part == "failed"
                || part.starts_with("failed")
                || part.starts_with("invalid")
                || part == "error"
                || part == "toobig"
                || part == "unknown"
        });
    }
    false
}

/// Is this feedback line a failure?
pub fn is_failure(line: &FeedbackLine) -> bool {
    match &line.key {
        Some(k) if is_failure_key(k) => true,
        Some(k) => {
            line.red
                && ["command", "argument", "parsing", "permissions"]
                    .iter()
                    .any(|p| k.starts_with(p))
        }
        None => false,
    }
}

/// The `/tellraw` command that shows `text` as chat from `name`.
pub fn tellraw_command(name: &str, text: &str) -> String {
    let component = serde_json::json!([
        { "text": format!("<{name}> ") },
        { "text": text },
    ]);
    format!("tellraw @a {component}")
}

/// Command execution against one proxy's current session.
pub struct Actions {
    observer: Arc<Observer>,
    events: Arc<EventLog>,
    inject: Mutex<Option<mpsc::Sender<Injection>>>,
    phase: Mutex<Option<Arc<PhaseCell>>>,
    serial: tokio::sync::Mutex<()>,
}

impl Actions {
    pub fn new(observer: Arc<Observer>, events: Arc<EventLog>) -> Actions {
        Actions {
            observer,
            events,
            inject: Mutex::new(None),
            phase: Mutex::new(None),
            serial: tokio::sync::Mutex::new(()),
        }
    }

    /// Attach a session's injection channel and serverbound phase.
    pub fn attach(&self, tx: mpsc::Sender<Injection>, phase: Arc<PhaseCell>) {
        *self.inject.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = Some(phase);
    }

    pub fn detach(&self) {
        *self.inject.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn sender(&self) -> Result<mpsc::Sender<Injection>, Error> {
        let in_play = self
            .phase
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|p| p.is_play());
        if !in_play {
            return Err(Error::NotConnected);
        }
        self.inject
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(Error::NotConnected)
    }

    /// Send one packet to the server as the client and wait until it was written.
    pub async fn inject(&self, packet: Vec<u8>) -> Result<(), Error> {
        let tx = self.sender()?;
        let (done_tx, done_rx) = oneshot::channel();
        tx.send(Injection {
            packet,
            done: Some(done_tx),
        })
        .await
        .map_err(|_| Error::NotConnected)?;
        done_rx.await.map_err(|_| Error::NotConnected)?
    }

    /// Run a command as the player and collect its feedback.
    pub async fn run_command(
        &self,
        command: &str,
        timeout: Duration,
    ) -> Result<CommandResult, Error> {
        self.run(command, timeout, false).await
    }

    /// [`run_command`](Self::run_command), withholding the command's feedback from the game
    /// client while it is collected ([`crate::quiet`]).
    pub async fn run_command_quiet(
        &self,
        command: &str,
        timeout: Duration,
    ) -> Result<CommandResult, Error> {
        self.run(command, timeout, true).await
    }

    async fn run(
        &self,
        command: &str,
        timeout: Duration,
        quiet: bool,
    ) -> Result<CommandResult, Error> {
        let cmd = prepare_command(command)?;
        self.sender()?;
        let _turn = self.serial.lock().await;
        let started = tokio::time::Instant::now();
        let (tx, mut rx) = mpsc::unbounded_channel();
        self.observer.set_feedback(tx);
        if quiet {
            self.observer.quiet().arm(&cmd);
        }
        let sent = self
            .inject(
                ChatCommand {
                    command: cmd.clone(),
                }
                .encode(),
            )
            .await;
        if let Err(e) = sent {
            self.observer.clear_feedback();
            if quiet {
                self.observer.quiet().disarm();
            }
            return Err(e);
        }
        let deadline = started + timeout;
        let mut lines: Vec<FeedbackLine> = Vec::new();
        loop {
            let until = if lines.is_empty() {
                deadline
            } else {
                (tokio::time::Instant::now() + QUIET).min(deadline)
            };
            match tokio::time::timeout_at(until, rx.recv()).await {
                Ok(Some(line)) => lines.push(line),
                Ok(None) | Err(_) => break,
            }
        }
        self.observer.clear_feedback();
        let withheld = if quiet {
            self.observer.quiet().disarm()
        } else {
            0
        };
        let success = lines.first().map(|first| !is_failure(first));
        let output: Vec<String> = lines.into_iter().map(|l| l.text).collect();
        self.events.push(Event::CommandOutput {
            command: Some(cmd.clone()),
            success,
            output: output.clone(),
        });
        Ok(CommandResult {
            command: cmd,
            success,
            output,
            elapsed_ms: started.elapsed().as_millis() as u64,
            withheld,
        })
    }

    /// Chat as the player through `/tellraw @a`.
    pub async fn send_chat(&self, name: &str, text: &str) -> Result<(), Error> {
        if text.trim().is_empty() {
            return Err(Error::Invalid("empty chat message".into()));
        }
        let cmd = tellraw_command(name, text);
        let r = self.run_command(&cmd, Duration::from_secs(2)).await?;
        if r.success == Some(false) {
            return Err(Error::Precondition(format!(
                "tellraw failed: {}",
                r.output.join(" / ")
            )));
        }
        self.events.push(Event::Chat {
            source: Some(name.to_string()),
            message: text.to_string(),
            outgoing: true,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbt;
    use crate::observe::Dir;
    use crate::packets::Text;
    use crate::packets::play::SystemChat;
    use crate::session::Phase;
    use mccore::{Edition, SnapshotStore, World};
    use std::collections::HashMap;
    use tokio::time::Instant;

    type Script = HashMap<&'static str, Vec<(u64, Text, bool)>>;

    struct Fake {
        actions: Arc<Actions>,
        /// Commands as injected, with the time they arrived.
        log: Arc<Mutex<Vec<(String, Instant)>>>,
        events: Arc<EventLog>,
    }

    fn red_failure(key: &str) -> Text {
        Text(nbt::Value::Compound(vec![
            ("text".into(), nbt::Value::String(String::new())),
            ("color".into(), nbt::Value::String("red".into())),
            (
                "extra".into(),
                nbt::Value::list(vec![nbt::Value::Compound(vec![(
                    "translate".into(),
                    nbt::Value::String(key.into()),
                )])]),
            ),
        ]))
    }

    /// Actions wired to a fake session: each injected command is answered with the scripted
    /// `system_chat` lines (delay ms, text, overlay), fed through the observer as the relay
    /// would.
    fn fake(script: Script) -> Fake {
        let snap = Arc::new(SnapshotStore::new(Edition::Java));
        let events = Arc::new(EventLog::new(1000));
        let observer = Arc::new(Observer::new(snap, Arc::new(World::new()), events.clone()));
        let actions = Arc::new(Actions::new(observer.clone(), events.clone()));
        let (tx, mut rx) = mpsc::channel::<Injection>(8);
        let phase = Arc::new(PhaseCell::default());
        phase.set(Phase::Play);
        actions.attach(tx, phase);
        let log: Arc<Mutex<Vec<(String, Instant)>>> = Arc::default();
        let l2 = log.clone();
        tokio::spawn(async move {
            while let Some(inj) = rx.recv().await {
                let cmd = ChatCommand::decode_exact(&inj.packet).unwrap().command;
                l2.lock().unwrap().push((cmd.clone(), Instant::now()));
                if let Some(done) = inj.done {
                    let _ = done.send(Ok(()));
                }
                let lines = script.get(cmd.as_str()).cloned().unwrap_or_default();
                let obs = observer.clone();
                tokio::spawn(async move {
                    for (delay, content, overlay) in lines {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                        // What the relay asks before forwarding (the fake forwards nowhere).
                        obs.quiet().withhold(&content.0, overlay);
                        let p = SystemChat { content, overlay }.encode();
                        obs.observe(crate::version::oldest(), Dir::Clientbound, Phase::Play, &p);
                    }
                });
            }
        });
        Fake {
            actions,
            log,
            events,
        }
    }

    #[tokio::test]
    async fn feedback_is_attributed_and_classified() {
        let mut script = Script::new();
        script.insert(
            "time set day",
            vec![
                (5, Text::literal("actionbar noise"), true),
                (0, Text::literal("Set the time to 1000"), false),
            ],
        );
        script.insert(
            "nosuch",
            vec![
                (5, red_failure("command.unknown.command"), false),
                (0, Text::literal("nosuch<--[HERE]"), false),
            ],
        );
        let f = fake(script);
        let r = f
            .actions
            .run_command("/time  set day", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(r.command, "time set day");
        assert_eq!(r.success, Some(true));
        assert_eq!(r.output, vec!["Set the time to 1000"]);
        assert!(r.elapsed_ms < 1000, "returns after the quiet window");

        let r = f
            .actions
            .run_command("nosuch", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(r.success, Some(false));
        assert_eq!(r.output.len(), 2);

        let t = Instant::now();
        let r = f
            .actions
            .run_command(
                "gamerule sendCommandFeedback false",
                Duration::from_millis(200),
            )
            .await
            .unwrap();
        assert_eq!(r.success, None);
        assert!(r.output.is_empty());
        assert!(t.elapsed() >= Duration::from_millis(200));

        let outputs: Vec<_> = f
            .events
            .since(0, 100)
            .into_iter()
            .filter_map(|s| match s.event {
                Event::CommandOutput {
                    command, success, ..
                } => Some((command.unwrap(), success)),
                _ => None,
            })
            .collect();
        assert_eq!(
            outputs,
            vec![
                ("time set day".to_string(), Some(true)),
                ("nosuch".to_string(), Some(false)),
                ("gamerule sendCommandFeedback false".to_string(), None),
            ]
        );
    }

    #[tokio::test]
    async fn quiet_commands_report_withheld_lines_and_keep_the_output() {
        let fill = || {
            Text(nbt::Value::Compound(vec![(
                "translate".into(),
                nbt::Value::String("commands.fill.success".into()),
            )]))
        };
        let mut script = Script::new();
        script.insert("fill 0 0 0 1 1 1 stone", vec![(5, fill(), false)]);
        script.insert("fill 0 0 0 2 2 2 stone", vec![(5, fill(), false)]);
        let f = fake(script);
        let r = f
            .actions
            .run_command_quiet("fill 0 0 0 1 1 1 stone", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(r.withheld, 1);
        assert_eq!(r.success, Some(true));
        assert_eq!(r.output.len(), 1);
        assert!(!f.actions.observer.quiet().armed());
        let r = f
            .actions
            .run_command("fill 0 0 0 2 2 2 stone", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(r.withheld, 0);
    }

    #[tokio::test]
    async fn commands_are_serialized_one_at_a_time() {
        let mut script = Script::new();
        script.insert(
            "a",
            vec![
                (40, Text::literal("A1"), false),
                (30, Text::literal("A2"), false),
            ],
        );
        script.insert("b", vec![(10, Text::literal("B1"), false)]);
        let f = fake(script);
        let (a, b) = tokio::join!(f.actions.run_command("a", Duration::from_secs(2)), async {
            // Start second, while `a` is in flight.
            tokio::time::sleep(Duration::from_millis(5)).await;
            f.actions.run_command("b", Duration::from_secs(2)).await
        });
        assert_eq!(a.unwrap().output, vec!["A1", "A2"]);
        assert_eq!(b.unwrap().output, vec!["B1"]);
        let log = f.log.lock().unwrap().clone();
        assert_eq!(log[0].0, "a");
        assert_eq!(log[1].0, "b");
        // `b` was only sent after `a`'s feedback (70 ms) and quiet window.
        assert!(log[1].1 - log[0].1 >= Duration::from_millis(70 + QUIET.as_millis() as u64));
    }

    #[tokio::test]
    async fn chat_goes_through_tellraw() {
        let mut script = Script::new();
        let cmd = r#"tellraw @a [{"text":"<Steve> "},{"text":"hi \"there\""}]"#;
        script.insert(cmd, vec![(5, Text::literal("<Steve> hi \"there\""), false)]);
        let f = fake(script);
        assert_eq!(tellraw_command("Steve", "hi \"there\""), cmd);
        f.actions.send_chat("Steve", "hi \"there\"").await.unwrap();
        assert_eq!(f.log.lock().unwrap()[0].0, cmd);
        assert!(f.events.since(0, 100).iter().any(|s| matches!(
            &s.event,
            Event::Chat { outgoing: true, message, .. } if message == "hi \"there\""
        )));

        // tellraw refused (not an operator): an error, not silence.
        let mut script = Script::new();
        let cmd = tellraw_command("Steve", "x");
        let leaked: &'static str = Box::leak(cmd.into_boxed_str());
        script.insert(
            leaked,
            vec![(5, red_failure("command.unknown.command"), false)],
        );
        let f = fake(script);
        let err = f.actions.send_chat("Steve", "x").await.unwrap_err();
        assert!(matches!(err, Error::Precondition(_)), "{err:?}");
        assert!(f.actions.send_chat("Steve", "  ").await.is_err());
    }

    #[tokio::test]
    async fn not_connected_without_a_session_in_play() {
        let events = Arc::new(EventLog::new(10));
        let observer = Arc::new(Observer::new(
            Arc::new(SnapshotStore::new(Edition::Java)),
            Arc::new(World::new()),
            events.clone(),
        ));
        let actions = Actions::new(observer, events);
        assert_eq!(
            actions
                .run_command("time set day", Duration::from_millis(10))
                .await,
            Err(Error::NotConnected)
        );
        let (tx, _rx) = mpsc::channel(1);
        let phase = Arc::new(PhaseCell::default());
        phase.set(Phase::Configuration);
        actions.attach(tx, phase);
        assert_eq!(
            actions
                .run_command("time set day", Duration::from_millis(10))
                .await,
            Err(Error::NotConnected)
        );
    }

    #[test]
    fn command_preparation_matches_the_client() {
        assert_eq!(
            prepare_command("  /fill  ~ ~ ~\t~1 ~1 ~1\nstone ").unwrap(),
            "fill ~ ~ ~ ~1 ~1 ~1 stone"
        );
        assert_eq!(prepare_command("say\u{a0}hi").unwrap(), "say hi");
        assert!(prepare_command("   ").is_err());
        assert!(prepare_command("/").is_err());
        assert!(prepare_command("say \u{a7}cred").is_err());
        assert!(prepare_command("say a\u{0}b").is_err());
        assert!(prepare_command("say a\u{7f}").is_err());
    }

    #[test]
    fn failure_keys() {
        for k in [
            "command.unknown.command",
            "command.unknown.argument",
            "command.expected.separator",
            "command.failed",
            "commands.fill.toobig",
            "commands.setblock.failed",
            "commands.clone.failed",
            "commands.teleport.invalidPosition",
            "argument.entity.notfound.player",
            "argument.id.invalid",
            "arguments.nbtpath.nothing_found",
            "parsing.int.expected",
            "permissions.requires.player",
            "chat.disabled.invalid_command_signature",
        ] {
            assert!(is_failure_key(k), "{k}");
        }
        for k in [
            "commands.setblock.success",
            "commands.time.set",
            "commands.fill.success",
            "commands.give.success.single",
            "chat.type.text",
        ] {
            assert!(!is_failure_key(k), "{k}");
        }
        let line = |key: &str, red| FeedbackLine {
            text: String::new(),
            key: Some(key.into()),
            red,
        };
        assert!(!is_failure(&line("commands.weather.set.clear", false)));
        assert!(is_failure(&line("commands.something.new", true)));
        assert!(!is_failure(&line("chat.type.text", true)));
        assert!(!is_failure(&FeedbackLine {
            text: "plain".into(),
            key: None,
            red: true
        }));
    }
}
