//! Quiet commands: withholding from the game client the feedback of commands the proxy injected.
//!
//! A `build` of 140 commands otherwise fills the player's chat with 140 "Successfully filled"
//! lines. The feedback is still collected for the tool result (the observer sees every packet);
//! only the copy to the game client is dropped, which is the explicit purpose of the action
//! (DESIGN.md, "Unaltered streams").
//!
//! **Attribution.** Java sends command feedback as `system_chat` with nothing that ties it to
//! the command packet, so a line is withheld only when all of these hold:
//!
//! 1. A quiet command is in flight: [`Quiet::arm`] was called right before the proxy wrote the
//!    command and [`Quiet::disarm`] has not been called yet (`run_command` disarms when its
//!    collection ends: 100 ms after the last line, or at the timeout). Commands are serialized,
//!    so at most one window is open.
//! 2. The human has not typed a command (`chat_command` or `chat_command_signed` from the game
//!    client) during the window or in the [`CLIENT_GRACE`] before it. Once they have, the whole
//!    window lets everything through, since their feedback looks the same as ours.
//! 3. The line is not an action-bar overlay.
//! 4. Its translation key (at the top level, or on the first child as the server wraps failure
//!    messages) belongs to the injected command: `commands.<name>.*` for the command's name
//!    (`fill`, `setblock`, `teleport` for `tp`, ...), or a generic command error
//!    (`command.unknown.*`, `command.expected.*`, `command.exception`, `command.failed`,
//!    `argument.*`, `arguments.*`, `parsing.*`, `permissions.requires.*`), or it is the
//!    second line of a syntax error (an untranslated line whose children include
//!    `command.context.here`).
//!
//! Everything else goes through: chat from players (`player_chat`, `disguised_chat` are never
//! touched), messages from plugins or `tellraw` without those keys, other operators' command
//! broadcasts (`chat.type.admin`), feedback that arrives after the window closed, and feedback of
//! commands whose name has no `commands.<name>` keys or is a wrapper (`execute`).
//!
//! Failure modes: a line that matches 2-4 but was not caused by our command (for example a
//! plugin that sends vanilla `commands.fill.success` text, or a command run by a command block
//! whose output is sent to this player) is withheld while our window is open. The window is
//! short and serialized, so this needs a coincidence within about a tenth of a second. Feedback
//! that does not use translation keys (some server software) is never withheld.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::nbt::Value;

/// A command the human typed this long before a quiet window makes the window let everything
/// through (its feedback may still be on the way).
pub const CLIENT_GRACE: Duration = Duration::from_secs(5);

/// Most lines withheld for one command (a failure is two lines; anything beyond a few is not
/// plausibly the feedback of one command).
pub const MAX_WITHHELD: usize = 8;

#[derive(Debug)]
struct Window {
    /// Key prefix of the command's own messages (`commands.fill.`), if it has one.
    prefix: Option<String>,
    uncertain: bool,
    withheld: usize,
}

#[derive(Debug, Default)]
struct State {
    window: Option<Window>,
    last_client_command: Option<Instant>,
}

/// Per-proxy quiet filter, shared by the actions (arm, disarm) and the relay (decide).
#[derive(Debug, Default)]
pub struct Quiet {
    armed: AtomicBool,
    state: Mutex<State>,
}

/// The `commands.<name>.` key prefix of a command line (`fill ...` -> `commands.fill.`).
pub fn key_prefix(command: &str) -> Option<String> {
    let name = command.trim().trim_start_matches('/').split(' ').next()?;
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    let name = match name {
        "" | "execute" | "return" | "function" => return None,
        "tp" => "teleport",
        "xp" => "experience",
        "msg" | "tell" | "w" => "message",
        other => other,
    };
    if !name.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
        return None;
    }
    Some(format!("commands.{name}."))
}

fn generic_error(key: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "command.unknown.",
        "command.expected.",
        "argument.",
        "arguments.",
        "parsing.",
        "permissions.requires.",
    ];
    PREFIXES.iter().any(|p| key.starts_with(p))
        || matches!(
            key,
            "command.exception" | "command.failed" | "command.unknown"
        )
}

/// Whether any component in the tree translates `key` (bounded depth).
fn contains_key(v: &Value, key: &str, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    if v.get("translate").and_then(Value::as_str) == Some(key) {
        return true;
    }
    match v.get("extra") {
        Some(Value::List(_, items)) => items.iter().any(|c| contains_key(c, key, depth + 1)),
        _ => false,
    }
}

impl Quiet {
    /// Cheap check for the relay's hot path.
    pub fn armed(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Open a window for `command`, which is about to be written.
    pub fn arm(&self, command: &str) {
        let now = Instant::now();
        let mut st = self.lock();
        let recent = st
            .last_client_command
            .is_some_and(|t| now.duration_since(t) < CLIENT_GRACE);
        st.window = Some(Window {
            prefix: key_prefix(command),

            uncertain: recent,
            withheld: 0,
        });
        self.armed.store(true, Ordering::Release);
    }

    /// Close the window; returns how many lines it withheld.
    pub fn disarm(&self) -> usize {
        let mut st = self.lock();
        self.armed.store(false, Ordering::Release);
        st.window.take().map(|w| w.withheld).unwrap_or(0)
    }

    /// The game client sent a command of its own.
    pub fn client_command(&self) {
        let mut st = self.lock();
        st.last_client_command = Some(Instant::now());
        if let Some(w) = st.window.as_mut() {
            w.uncertain = true;
        }
    }

    /// Forget the session (new client).
    pub fn reset(&self) {
        let mut st = self.lock();
        *st = State::default();
        self.armed.store(false, Ordering::Release);
    }

    /// Decide about one `system_chat` line from the server: `true` to withhold it from the
    /// game client.
    pub fn withhold(&self, content: &Value, overlay: bool) -> bool {
        if overlay || !self.armed() {
            return false;
        }
        let mut st = self.lock();
        let Some(w) = st.window.as_mut() else {
            return false;
        };
        if w.uncertain || w.withheld >= MAX_WITHHELD {
            return false;
        }
        let ours = match crate::observe::text_key(content) {
            Some(k) => generic_error(&k) || w.prefix.as_deref().is_some_and(|p| k.starts_with(p)),
            None => {
                content.get("translate").is_none()
                    && contains_key(content, "command.context.here", 0)
            }
        };
        if ours {
            w.withheld += 1;
        }
        ours
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(key: &str) -> Value {
        Value::Compound(vec![
            ("translate".into(), Value::String(key.into())),
            (
                "with".into(),
                Value::list(vec![Value::Compound(vec![(
                    "text".into(),
                    Value::String("12".into()),
                )])]),
            ),
        ])
    }

    fn wrapped_red(child: Value) -> Value {
        Value::Compound(vec![
            ("text".into(), Value::String(String::new())),
            ("color".into(), Value::String("red".into())),
            ("extra".into(), Value::list(vec![child])),
        ])
    }

    /// The second line of a syntax error as vanilla builds it.
    fn context_line() -> Value {
        wrapped_red(Value::Compound(vec![
            ("text".into(), Value::String(String::new())),
            ("color".into(), Value::String("gray".into())),
            (
                "extra".into(),
                Value::list(vec![
                    Value::Compound(vec![("text".into(), Value::String("fill 1 2".into()))]),
                    Value::Compound(vec![(
                        "translate".into(),
                        Value::String("command.context.here".into()),
                    )]),
                ]),
            ),
        ]))
    }

    fn literal(s: &str) -> Value {
        Value::Compound(vec![("text".into(), Value::String(s.into()))])
    }

    #[test]
    fn prefixes() {
        assert_eq!(
            key_prefix("fill 0 0 0 1 1 1 stone").as_deref(),
            Some("commands.fill.")
        );
        assert_eq!(
            key_prefix("/minecraft:setblock 1 2 3 x").as_deref(),
            Some("commands.setblock.")
        );
        assert_eq!(
            key_prefix("tp @s 0 0 0").as_deref(),
            Some("commands.teleport.")
        );
        assert_eq!(key_prefix("execute run fill"), None);
        assert_eq!(key_prefix(""), None);
    }

    #[test]
    fn withholds_only_the_injected_commands_feedback() {
        let q = Quiet::default();
        // Not armed: nothing is withheld.
        assert!(!q.withhold(&tr("commands.fill.success"), false));
        q.arm("fill 0 0 0 1 1 1 minecraft:stone");
        assert!(q.armed());
        assert!(q.withhold(&tr("commands.fill.success"), false));
        assert!(q.withhold(&wrapped_red(tr("commands.fill.toobig")), false));
        assert!(q.withhold(&wrapped_red(tr("argument.block.id.invalid")), false));
        assert!(q.withhold(&context_line(), false));
        // Not ours: other commands' keys, overlays, chat broadcasts, plain text.
        assert!(!q.withhold(&tr("commands.setblock.success"), false));
        assert!(!q.withhold(&tr("commands.fill.success"), true));
        let admin = Value::Compound(vec![
            ("translate".into(), Value::String("chat.type.admin".into())),
            (
                "with".into(),
                Value::list(vec![literal("Alex"), tr("commands.fill.success")]),
            ),
        ]);
        assert!(!q.withhold(&admin, false));
        assert!(!q.withhold(&literal("Server restarting in 5 minutes"), false));
        assert!(!q.withhold(&tr("multiplayer.player.joined"), false));
        assert_eq!(q.disarm(), 4);
        assert!(!q.armed());
        assert!(!q.withhold(&tr("commands.fill.success"), false));
    }

    #[test]
    fn a_command_from_the_human_turns_the_window_off() {
        let q = Quiet::default();
        q.arm("fill 0 0 0 1 1 1 stone");
        q.client_command();
        assert!(!q.withhold(&tr("commands.fill.success"), false));
        assert_eq!(q.disarm(), 0);
        // Still within the grace period: the next window starts uncertain.
        q.arm("fill 0 0 0 1 1 1 stone");
        assert!(!q.withhold(&tr("commands.fill.success"), false));
        q.disarm();
        q.reset();
        q.arm("fill 0 0 0 1 1 1 stone");
        assert!(q.withhold(&tr("commands.fill.success"), false));
    }

    #[test]
    fn a_window_withholds_a_bounded_number_of_lines() {
        let q = Quiet::default();
        q.arm("setblock 0 0 0 stone");
        let n = (0..20)
            .filter(|_| q.withhold(&tr("commands.setblock.success"), false))
            .count();
        assert_eq!(n, MAX_WITHHELD);
    }
}
