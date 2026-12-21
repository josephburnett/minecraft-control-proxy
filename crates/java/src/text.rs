//! Text components to plain text.
//!
//! Play packets carry components as network NBT (a String tag for plain text, a Compound
//! otherwise); login disconnects and the status response use JSON. Both are flattened through
//! the same JSON-shaped walk: `text`, `translate` (+ `with`, `fallback`), `score`, `selector`,
//! `keybind`, then `extra`. Legacy `§` formatting codes are stripped.
//!
//! Translations come from a [`Lang`]: each version's `data/<version>/lang_en_us.txt`, a filtered
//! copy of its `en_us.json` (chat, commands, deaths, block/item/entity names). Sessions render
//! with their version's [`Lang`]; the free functions here use [`crate::version::latest`]'s
//! (status pings and login messages, which precede or lack a session version). Unknown keys
//! render as the key followed by its arguments in brackets.

use crate::nbt;
use serde_json::Value as J;
use std::collections::HashMap;

const MAX_DEPTH: usize = 64;

/// English translations of one version.
#[derive(Debug)]
pub struct Lang {
    table: HashMap<&'static str, String>,
}

impl Lang {
    /// Parse `key<TAB>value` lines.
    pub fn parse(src: &'static str) -> Lang {
        Lang {
            table: src
                .lines()
                .filter_map(|line| line.split_once('\t'))
                .map(|(k, v)| (k, unescape(v)))
                .collect(),
        }
    }

    /// English translation of a key, if known.
    pub fn translation(&self, key: &str) -> Option<&str> {
        self.table.get(key).map(String::as_str)
    }

    /// Render a translation key with already-flattened arguments.
    pub fn translate(&self, key: &str, args: &[String], fallback: Option<&str>) -> String {
        match self.translation(key).or(fallback) {
            Some(fmt) => format_translation(fmt, args),
            None if args.is_empty() => key.to_owned(),
            None => format!("{key} [{}]", args.join(", ")),
        }
    }

    /// Flatten a JSON text component.
    pub fn plain_from_json(&self, v: &J) -> String {
        let mut out = String::new();
        self.flatten(v, &mut out, 0);
        out
    }

    /// Flatten a JSON text component given as a string; non-JSON input is treated as plain
    /// text.
    pub fn plain_from_json_str(&self, s: &str) -> String {
        match serde_json::from_str::<J>(s) {
            Ok(v) => self.plain_from_json(&v),
            Err(_) => strip_legacy(s),
        }
    }

    /// Flatten an NBT text component (as carried in play packets).
    pub fn plain_from_nbt(&self, v: &nbt::Value) -> String {
        match v {
            nbt::Value::String(s) => strip_legacy(s),
            other => self.plain_from_json(&other.to_json()),
        }
    }

    /// Render a chat message from its decoration and flattened parts.
    pub fn format_chat(
        &self,
        translation_key: &str,
        params: &[ChatParam],
        sender: &str,
        target: Option<&str>,
        content: &str,
    ) -> String {
        let args: Vec<String> = params
            .iter()
            .map(|p| match p {
                ChatParam::Sender => sender.to_owned(),
                ChatParam::Target => target.unwrap_or_default().to_owned(),
                ChatParam::Content => content.to_owned(),
            })
            .collect();
        self.translate(translation_key, &args, None)
    }

    fn flatten(&self, v: &J, out: &mut String, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        match v {
            J::String(s) => out.push_str(&strip_legacy(s)),
            J::Number(n) => out.push_str(&n.to_string()),
            J::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            J::Null => {}
            J::Array(items) => {
                for item in items {
                    self.flatten(item, out, depth + 1);
                }
            }
            J::Object(map) => {
                if let Some(t) = map.get("text").or_else(|| map.get("")) {
                    self.flatten(t, out, depth + 1);
                } else if let Some(J::String(key)) = map.get("translate") {
                    let args: Vec<String> = match map.get("with") {
                        Some(J::Array(items)) => items
                            .iter()
                            .map(|a| {
                                let mut s = String::new();
                                self.flatten(a, &mut s, depth + 1);
                                s
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    let fallback = map.get("fallback").and_then(J::as_str);
                    out.push_str(&self.translate(key, &args, fallback));
                } else if let Some(J::Object(score)) = map.get("score") {
                    if let Some(v) = score.get("value") {
                        self.flatten(v, out, depth + 1);
                    }
                } else if let Some(J::String(sel)) = map.get("selector") {
                    out.push_str(sel);
                } else if let Some(J::String(k)) = map.get("keybind") {
                    out.push_str(k);
                }
                if let Some(extra) = map.get("extra") {
                    self.flatten(extra, out, depth + 1);
                }
            }
        }
    }
}

fn lang() -> &'static Lang {
    crate::version::latest().lang()
}

fn unescape(v: &str) -> String {
    if !v.contains('\\') {
        return v.to_owned();
    }
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// English translation of a key, if known ([`crate::version::latest`]).
pub fn translation(key: &str) -> Option<&'static str> {
    lang().translation(key)
}

/// Remove legacy `§x` formatting codes.
pub fn strip_legacy(s: &str) -> String {
    if !s.contains('§') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

/// Apply a Java format string (`%s`, `%1$s`, `%%`) to arguments, as `TranslatableContents` does.
pub fn format_translation(fmt: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(fmt.len() + args.iter().map(String::len).sum::<usize>());
    let mut next = 0usize;
    let b = fmt.as_bytes();
    let mut i = 0;
    let mut lit_start = 0;
    while i < b.len() {
        if b[i] != b'%' {
            i += 1;
            continue;
        }
        out.push_str(&fmt[lit_start..i]);
        // %% -> %
        if b.get(i + 1) == Some(&b'%') {
            out.push('%');
            i += 2;
            lit_start = i;
            continue;
        }
        // %s or %<n>$s
        let mut j = i + 1;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        let (index, end) = if j > i + 1 && b.get(j) == Some(&b'$') && b.get(j + 1) == Some(&b's') {
            let n: usize = fmt[i + 1..j].parse().unwrap_or(0);
            (n.checked_sub(1), j + 2)
        } else if b.get(i + 1) == Some(&b's') {
            let n = next;
            next += 1;
            (Some(n), i + 2)
        } else {
            // Not a recognised specifier: keep the '%' literally.
            out.push('%');
            i += 1;
            lit_start = i;
            continue;
        };
        if let Some(arg) = index.and_then(|n| args.get(n)) {
            out.push_str(arg);
        }
        i = end;
        lit_start = i;
    }
    out.push_str(&fmt[lit_start..]);
    out
}

/// Render a translation key with already-flattened arguments ([`crate::version::latest`]).
pub fn translate(key: &str, args: &[String], fallback: Option<&str>) -> String {
    lang().translate(key, args, fallback)
}

/// Flatten a JSON text component ([`crate::version::latest`]'s translations).
pub fn plain_from_json(v: &J) -> String {
    lang().plain_from_json(v)
}

/// Flatten a JSON text component given as a string; non-JSON input is treated as plain text.
pub fn plain_from_json_str(s: &str) -> String {
    lang().plain_from_json_str(s)
}

/// Flatten an NBT text component ([`crate::version::latest`]'s translations).
pub fn plain_from_nbt(v: &nbt::Value) -> String {
    lang().plain_from_nbt(v)
}

/// Which argument a chat decoration parameter refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatParam {
    Sender = 0,
    Target = 1,
    Content = 2,
}

impl ChatParam {
    pub fn from_id(id: i32) -> Option<ChatParam> {
        match id {
            0 => Some(ChatParam::Sender),
            1 => Some(ChatParam::Target),
            2 => Some(ChatParam::Content),
            _ => None,
        }
    }
}

/// Decoration (translation key and parameter order) of the vanilla chat types, by registry
/// name. Used when the server's chat type registry entries come from the known `minecraft:core`
/// pack (and so carry no NBT on the wire).
pub fn vanilla_chat_decoration(name: &str) -> Option<(&'static str, &'static [ChatParam])> {
    use ChatParam::*;
    Some(match name {
        "minecraft:chat" => ("chat.type.text", &[Sender, Content]),
        "minecraft:say_command" => ("chat.type.announcement", &[Sender, Content]),
        "minecraft:msg_command_incoming" => {
            ("commands.message.display.incoming", &[Sender, Content])
        }
        "minecraft:msg_command_outgoing" => {
            ("commands.message.display.outgoing", &[Target, Content])
        }
        "minecraft:team_msg_command_incoming" => {
            ("chat.type.team.text", &[Target, Sender, Content])
        }
        "minecraft:team_msg_command_outgoing" => {
            ("chat.type.team.sent", &[Target, Sender, Content])
        }
        "minecraft:emote_command" => ("chat.type.emote", &[Sender, Content]),
        _ => return None,
    })
}

/// Render a chat message from its decoration and flattened parts ([`crate::version::latest`]).
pub fn format_chat(
    translation_key: &str,
    params: &[ChatParam],
    sender: &str,
    target: Option<&str>,
    content: &str,
) -> String {
    lang().format_chat(translation_key, params, sender, target, content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_text_and_extra() {
        assert_eq!(plain_from_json(&json!("§aHello")), "Hello");
        assert_eq!(
            plain_from_json(&json!({"text": "a", "extra": ["b", {"text": "c", "bold": true}]})),
            "abc"
        );
        assert_eq!(plain_from_json(&json!(["x", {"text": "y"}])), "xy");
        assert_eq!(plain_from_json_str("not json §cred"), "not json red");
        assert_eq!(plain_from_json_str(r#"{"text":"hi"}"#), "hi");
    }

    #[test]
    fn translations() {
        let chat = json!({"translate": "chat.type.text", "with": [{"text": "Joe"}, "hello"]});
        assert_eq!(plain_from_json(&chat), "<Joe> hello");
        let fill = json!({"translate": "commands.fill.success", "with": [27]});
        assert_eq!(plain_from_json(&fill), "Successfully filled 27 block(s)");
        let joined = json!({"translate": "multiplayer.player.joined", "with": ["Joe"]});
        assert_eq!(plain_from_json(&joined), "Joe joined the game");
        let unknown = json!({"translate": "mod.custom.key", "with": ["a", 1]});
        assert_eq!(plain_from_json(&unknown), "mod.custom.key [a, 1]");
        let fallback = json!({"translate": "mod.custom.key", "fallback": "F %s", "with": ["x"]});
        assert_eq!(plain_from_json(&fallback), "F x");
        // Item names nest as translatable components.
        let give = json!({"translate": "commands.give.success.single", "with": [
            1, {"translate": "item.minecraft.diamond_sword"}, {"text": "Joe"}]});
        assert_eq!(plain_from_json(&give), "Gave 1 Diamond Sword to Joe");
    }

    #[test]
    fn positional_format() {
        let args: Vec<String> = ["A", "B", "C", "D"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            format_translation(translation("translation.test.complex").unwrap(), &args),
            "Prefix, AB again B and A lastly C and also A again!"
        );
        assert_eq!(format_translation("100%% %s", &args[..1]), "100% A");
        assert_eq!(format_translation("%s and %s", &args[..1]), "A and ");
        assert_eq!(format_translation("50% off", &[]), "50% off");
    }

    #[test]
    fn nbt_components() {
        use crate::nbt::Value as N;
        assert_eq!(plain_from_nbt(&N::String("plain".into())), "plain");
        let v = N::Compound(vec![
            (
                "translate".into(),
                N::String("chat.type.announcement".into()),
            ),
            (
                "with".into(),
                N::list(vec![N::String("Server".into()), N::String("hi".into())]),
            ),
        ]);
        assert_eq!(plain_from_nbt(&v), "[Server] hi");
        // Heterogeneous lists wrap entries in compounds with an empty key.
        let v = N::Compound(vec![
            ("text".into(), N::String("".into())),
            (
                "extra".into(),
                N::list(vec![
                    N::Compound(vec![("".into(), N::String("a".into()))]),
                    N::Compound(vec![("text".into(), N::String("b".into()))]),
                ]),
            ),
        ]);
        assert_eq!(plain_from_nbt(&v), "ab");
    }

    #[test]
    fn chat_types() {
        let (key, params) = vanilla_chat_decoration("minecraft:msg_command_incoming").unwrap();
        assert_eq!(
            format_chat(key, params, "Alex", None, "psst"),
            "Alex whispers to you: psst"
        );
        let (key, params) = vanilla_chat_decoration("minecraft:chat").unwrap();
        assert_eq!(format_chat(key, params, "Joe", None, "hi"), "<Joe> hi");
    }
}
