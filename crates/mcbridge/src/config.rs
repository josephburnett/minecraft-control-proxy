//! `mcbridge.json`: parsing and validation.
//!
//! ```json
//! {
//!   "log": "mcbridge.log",
//!   "auth_dir": ".auth",
//!   "structures_dir": "structures",
//!   "proxies": [
//!     { "name": "realm", "edition": "bedrock", "listen": "127.0.0.1:19132",
//!       "upstream": { "realm_invite_file": ".realm-invite" }, "allow_identities": ["<xuid>"] },
//!     { "name": "java", "edition": "java", "listen": "127.0.0.1:25565",
//!       "upstream": { "address": "play.example.net:25565" }, "online_mode": true,
//!       "account": "kid" }
//!   ]
//! }
//! ```
//!
//! Relative paths are resolved against the config file's directory. `account` names the cached
//! sign-in a proxy uses (`mcbridge auth <edition> --account <name>`); proxies without it share the
//! edition's default sign-in. Tokens live in `<auth_dir>/<account>/`. `structures_dir` holds the
//! `.schem` files of `structure_save` / `structure_paste` (created when the first is saved).

use mccore::Edition;
use serde::Deserialize;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    log: Option<String>,
    #[serde(default)]
    auth_dir: Option<String>,
    #[serde(default)]
    socket: Option<String>,
    #[serde(default)]
    structures_dir: Option<String>,
    proxies: Vec<RawProxy>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProxy {
    name: String,
    edition: Edition,
    #[serde(default)]
    listen: Option<String>,
    upstream: RawUpstream,
    #[serde(default)]
    allow_identities: Vec<String>,
    #[serde(default)]
    online_mode: Option<bool>,
    #[serde(default)]
    offline: bool,
    #[serde(default)]
    account: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUpstream {
    #[serde(default)]
    realm_invite: Option<String>,
    #[serde(default)]
    realm_invite_file: Option<String>,
    #[serde(default)]
    realm_id: Option<i64>,
    #[serde(default)]
    address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upstream {
    /// Bedrock Realm invite code.
    RealmInvite(String),
    /// File holding a Bedrock Realm invite code (kept out of the config, e.g. gitignored).
    RealmInviteFile(PathBuf),
    /// Java Realm id.
    RealmId(i64),
    /// `host:port` (or `host` with the edition's default port).
    Address(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyConfig {
    pub name: String,
    pub edition: Edition,
    pub listen: SocketAddr,
    pub upstream: Upstream,
    pub allow_identities: Vec<String>,
    /// Java only: verify connecting clients through the session server.
    pub online_mode: bool,
    /// Log in upstream without an account (offline-mode test servers only).
    pub offline: bool,
    /// Named sign-in to use upstream; `None` is the edition's default cache.
    pub account: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub log: PathBuf,
    pub auth_dir: PathBuf,
    /// Unix socket `serve` offers MCP on and `connect` dials.
    pub socket: PathBuf,
    /// Directory of structure files (`.schem`).
    pub structures_dir: PathBuf,
    pub proxies: Vec<ProxyConfig>,
}

fn default_listen(edition: Edition) -> SocketAddr {
    match edition {
        Edition::Bedrock => SocketAddr::from(([127, 0, 0, 1], 19132)),
        Edition::Java => SocketAddr::from(([127, 0, 0, 1], 25565)),
    }
}

fn resolve(base: &Path, p: &str) -> PathBuf {
    let p = Path::new(p);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

impl Config {
    /// Token cache directory for a named sign-in (`<auth_dir>/<account>`), or the default.
    pub fn cache_dir(&self, account: Option<&str>) -> PathBuf {
        match account {
            Some(a) => self.auth_dir.join(a),
            None => self.auth_dir.clone(),
        }
    }

    /// Defaults used by commands that run without a config file.
    pub fn without_file(base: &Path) -> Config {
        Config {
            log: base.join("mcbridge.log"),
            auth_dir: base.join(".auth"),
            socket: base.join("mcbridge.sock"),
            structures_dir: base.join("structures"),
            proxies: Vec::new(),
        }
    }

    pub fn load(path: &Path, insecure_listen: bool) -> Result<Config, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read config {}: {e}", path.display()))?;
        let base = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        Config::parse(&text, base, insecure_listen)
            .map_err(|e| format!("config {}: {e}", path.display()))
    }

    pub fn parse(text: &str, base: &Path, insecure_listen: bool) -> Result<Config, String> {
        let raw: RawConfig = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if raw.proxies.is_empty() {
            return Err("no proxies configured".into());
        }
        let mut names = HashSet::new();
        let mut listens = HashSet::new();
        let mut proxies = Vec::new();
        for p in raw.proxies {
            let name = p.name.trim().to_string();
            let ctx = |msg: String| format!("proxy {name:?}: {msg}");
            if name.is_empty() {
                return Err("proxy name must not be empty".into());
            }
            if !names.insert(name.clone()) {
                return Err(format!("duplicate proxy name {name:?}"));
            }
            let listen = match &p.listen {
                None => default_listen(p.edition),
                Some(s) => s.parse::<SocketAddr>().map_err(|_| {
                    ctx(format!(
                        "listen {s:?} is not an ip:port address such as 127.0.0.1:19132"
                    ))
                })?,
            };
            // Bedrock listens on UDP and Java on TCP, so they may share a port number.
            if !listens.insert((p.edition, listen)) {
                return Err(ctx(format!(
                    "listen address {listen} is used by another {} proxy",
                    p.edition
                )));
            }
            let u = p.upstream;
            let kinds = [
                u.realm_invite.as_ref().map(|_| "realm_invite"),
                u.realm_invite_file.as_ref().map(|_| "realm_invite_file"),
                u.realm_id.as_ref().map(|_| "realm_id"),
                u.address.as_ref().map(|_| "address"),
            ];
            let given: Vec<&str> = kinds.iter().flatten().copied().collect();
            if given.len() != 1 {
                return Err(ctx(format!(
                    "upstream needs exactly one of {}; got {}",
                    match p.edition {
                        Edition::Bedrock => "realm_invite, realm_invite_file or address",
                        Edition::Java => "realm_id or address",
                    },
                    if given.is_empty() {
                        "none".to_string()
                    } else {
                        given.join(", ")
                    }
                )));
            }
            let upstream = match (p.edition, u) {
                (
                    _,
                    RawUpstream {
                        address: Some(a), ..
                    },
                ) => {
                    if a.trim().is_empty() {
                        return Err(ctx("upstream address must not be empty".into()));
                    }
                    Upstream::Address(a.trim().to_string())
                }
                (
                    Edition::Bedrock,
                    RawUpstream {
                        realm_invite: Some(code),
                        ..
                    },
                ) => {
                    if code.trim().is_empty() {
                        return Err(ctx("realm_invite must not be empty".into()));
                    }
                    Upstream::RealmInvite(code.trim().to_string())
                }
                (
                    Edition::Bedrock,
                    RawUpstream {
                        realm_invite_file: Some(f),
                        ..
                    },
                ) => Upstream::RealmInviteFile(resolve(base, &f)),
                (
                    Edition::Java,
                    RawUpstream {
                        realm_id: Some(id), ..
                    },
                ) => Upstream::RealmId(id),
                (edition, _) => {
                    return Err(ctx(format!(
                        "upstream {} is not available for {edition}",
                        given[0]
                    )));
                }
            };
            if p.edition == Edition::Bedrock && p.online_mode.is_some() {
                return Err(ctx("online_mode applies only to java proxies".into()));
            }
            let online_mode = p.online_mode.unwrap_or(false);
            let allow_identities: Vec<String> = p
                .allow_identities
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !listen.ip().is_loopback() && !insecure_listen {
                if allow_identities.is_empty() {
                    return Err(ctx(format!(
                        "listen {listen} is not loopback; set allow_identities so only your \
                         accounts can use the proxy's upstream identity (or pass --insecure-listen)"
                    )));
                }
                if p.edition == Edition::Java && !online_mode {
                    return Err(ctx(format!(
                        "listen {listen} is not loopback; allow_identities can only be enforced \
                         with online_mode: true (or pass --insecure-listen)"
                    )));
                }
            }
            let account = match p.account.as_deref().map(str::trim) {
                None | Some("") => None,
                Some(a) => {
                    if !a
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    {
                        return Err(ctx(format!(
                            "account {a:?} may only contain letters, digits, '-' and '_'"
                        )));
                    }
                    Some(a.to_string())
                }
            };
            proxies.push(ProxyConfig {
                name,
                edition: p.edition,
                listen,
                upstream,
                allow_identities,
                online_mode,
                offline: p.offline,
                account,
            });
        }
        Ok(Config {
            log: resolve(base, raw.log.as_deref().unwrap_or("mcbridge.log")),
            auth_dir: resolve(base, raw.auth_dir.as_deref().unwrap_or(".auth")),
            socket: resolve(base, raw.socket.as_deref().unwrap_or("mcbridge.sock")),
            structures_dir: resolve(base, raw.structures_dir.as_deref().unwrap_or("structures")),
            proxies,
        })
    }
}

impl ProxyConfig {
    fn invite_from_file(path: &Path) -> Result<String, String> {
        let code = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read realm_invite_file {}: {e}", path.display()))?;
        let code = code.trim();
        if code.is_empty() {
            return Err(format!("realm_invite_file {} is empty", path.display()));
        }
        Ok(code.to_string())
    }

    /// Bedrock proxy configuration; reads `realm_invite_file` now.
    pub fn bedrock(&self) -> Result<bedrock::Config, String> {
        let upstream = match &self.upstream {
            Upstream::RealmInvite(c) => bedrock::UpstreamConfig::RealmInvite(c.clone()),
            Upstream::RealmInviteFile(f) => {
                bedrock::UpstreamConfig::RealmInvite(Self::invite_from_file(f)?)
            }
            Upstream::Address(a) => bedrock::UpstreamConfig::Address(a.clone()),
            Upstream::RealmId(_) => return Err("realm_id is not available for bedrock".into()),
        };
        Ok(bedrock::Config {
            name: self.name.clone(),
            listen: self.listen,
            upstream,
            allow_identities: self.allow_identities.clone(),
            offline: self.offline,
        })
    }

    pub fn java(&self) -> Result<java::Config, String> {
        let upstream = match &self.upstream {
            Upstream::RealmId(id) => java::UpstreamConfig::Realm(*id),
            Upstream::Address(a) => java::UpstreamConfig::Address(a.clone()),
            _ => return Err("realm invites are not available for java; use realm_id".into()),
        };
        Ok(java::Config {
            name: self.name.clone(),
            listen: self.listen,
            upstream,
            online_mode: self.online_mode,
            allow_identities: self.allow_identities.clone(),
            offline: self.offline,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Config, String> {
        Config::parse(s, Path::new("/srv/mc"), false)
    }

    #[test]
    fn design_example() {
        let c = parse(
            r#"{
              "log": "mcbridge.log",
              "proxies": [
                { "name": "realm", "edition": "bedrock", "listen": "127.0.0.1:19132",
                  "upstream": { "realm_invite_file": ".realm-invite" }, "allow_identities": ["2535"] },
                { "name": "java", "edition": "java", "listen": "127.0.0.1:25565",
                  "upstream": { "address": "play.example.net:25565" }, "online_mode": true }
              ]
            }"#,
        )
        .unwrap();
        assert_eq!(c.log, PathBuf::from("/srv/mc/mcbridge.log"));
        assert_eq!(c.auth_dir, PathBuf::from("/srv/mc/.auth"));
        assert_eq!(c.structures_dir, PathBuf::from("/srv/mc/structures"));
        assert_eq!(c.proxies.len(), 2);
        assert_eq!(
            c.proxies[0].upstream,
            Upstream::RealmInviteFile(PathBuf::from("/srv/mc/.realm-invite"))
        );
        assert_eq!(c.proxies[0].allow_identities, vec!["2535"]);
        assert!(c.proxies[1].online_mode);
        let j = c.proxies[1].java().unwrap();
        assert_eq!(
            j.upstream,
            java::UpstreamConfig::Address("play.example.net:25565".into())
        );
    }

    #[test]
    fn defaults() {
        let c = parse(
            r#"{"proxies": [
                {"name": "b", "edition": "bedrock", "upstream": {"realm_invite": " ABC "}},
                {"name": "j", "edition": "java", "upstream": {"realm_id": 42}, "offline": true}
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            c.proxies[0].listen,
            "127.0.0.1:19132".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            c.proxies[1].listen,
            "127.0.0.1:25565".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(c.proxies[0].upstream, Upstream::RealmInvite("ABC".into()));
        assert_eq!(
            c.proxies[0].bedrock().unwrap().upstream,
            bedrock::UpstreamConfig::RealmInvite("ABC".into())
        );
        assert_eq!(
            c.proxies[1].java().unwrap().upstream,
            java::UpstreamConfig::Realm(42)
        );
        assert!(c.proxies[1].offline);
        assert!(!c.proxies[1].online_mode);
    }

    #[test]
    fn rejects_bad_configs() {
        let cases = [
            (r#"{"proxies": []}"#, "no proxies"),
            (r#"{"proxies": [], "extra": 1}"#, "unknown field"),
            (
                r#"{"proxies": [{"name": "a", "edition": "bedrock", "upstream": {"address": "x"}},
                                {"name": "a", "edition": "java", "upstream": {"address": "y"}}]}"#,
                "duplicate proxy name",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "java", "upstream": {"realm_invite": "x"}}]}"#,
                "not available for java",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "bedrock", "upstream": {"realm_id": 1}}]}"#,
                "not available for bedrock",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "bedrock", "upstream": {}}]}"#,
                "exactly one",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "bedrock", "upstream": {"address": "x", "realm_invite": "y"}}]}"#,
                "exactly one",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "bedrock", "listen": "localhost:1", "upstream": {"address": "x"}}]}"#,
                "not an ip:port",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "bedrock", "listen": "0.0.0.0:19132", "upstream": {"address": "x"}}]}"#,
                "allow_identities",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "java", "listen": "0.0.0.0:25565", "allow_identities": ["u"], "upstream": {"address": "x"}}]}"#,
                "online_mode",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "bedrock", "online_mode": true, "upstream": {"address": "x"}}]}"#,
                "only to java",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "bedrock", "upstream": {"address": "x"}},
                                {"name": "b", "edition": "bedrock", "upstream": {"address": "y"}}]}"#,
                "used by another",
            ),
            (
                r#"{"proxies": [{"name": " ", "edition": "bedrock", "upstream": {"address": "x"}}]}"#,
                "must not be empty",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "pocket", "upstream": {"address": "x"}}]}"#,
                "unknown variant",
            ),
        ];
        for (text, want) in cases {
            let e = parse(text).unwrap_err();
            assert!(e.contains(want), "{text}: {e}");
        }
    }

    #[test]
    fn same_port_across_editions_is_fine() {
        parse(
            r#"{"proxies": [
                {"name": "a", "edition": "bedrock", "listen": "127.0.0.1:20000", "upstream": {"address": "x"}},
                {"name": "b", "edition": "java", "listen": "127.0.0.1:20000", "upstream": {"address": "y"}}
            ]}"#,
        )
        .unwrap();
    }

    #[test]
    fn non_loopback_listen() {
        let open = r#"{"proxies": [{"name": "a", "edition": "bedrock", "listen": "0.0.0.0:19132", "upstream": {"address": "x"}}]}"#;
        assert!(parse(open).is_err());
        assert!(Config::parse(open, Path::new("."), true).is_ok());
        let allowed = r#"{"proxies": [
            {"name": "a", "edition": "bedrock", "listen": "0.0.0.0:19132", "allow_identities": ["1"], "upstream": {"address": "x"}},
            {"name": "b", "edition": "java", "listen": "[::]:25565", "online_mode": true, "allow_identities": ["u"], "upstream": {"address": "x"}}
        ]}"#;
        assert!(parse(allowed).is_ok());
        let v6_loopback = r#"{"proxies": [{"name": "a", "edition": "java", "listen": "[::1]:25565", "upstream": {"address": "x"}}]}"#;
        assert!(parse(v6_loopback).is_ok());
    }

    #[test]
    fn invite_file_is_read_at_start() {
        let dir = std::env::temp_dir().join(format!("mcbridge-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("invite"), "  CODE123\n").unwrap();
        let c = Config::parse(
            r#"{"proxies": [{"name": "r", "edition": "bedrock", "upstream": {"realm_invite_file": "invite"}},
                            {"name": "m", "edition": "bedrock", "listen": "127.0.0.1:1", "upstream": {"realm_invite_file": "missing"}}]}"#,
            &dir,
            false,
        )
        .unwrap();
        assert_eq!(
            c.proxies[0].bedrock().unwrap().upstream,
            bedrock::UpstreamConfig::RealmInvite("CODE123".into())
        );
        assert!(c.proxies[1].bedrock().unwrap_err().contains("cannot read"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_resolves_relative_to_file() {
        let dir = std::env::temp_dir().join(format!("mcbridge-load-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mcbridge.json");
        std::fs::write(
            &path,
            r#"{"log": "logs/x.log", "structures_dir": "builds", "proxies": [{"name": "j", "edition": "java", "upstream": {"address": "x"}}]}"#,
        )
        .unwrap();
        let c = Config::load(&path, false).unwrap();
        assert_eq!(c.log, dir.join("logs/x.log"));
        assert_eq!(c.structures_dir, dir.join("builds"));
        assert!(Config::load(&dir.join("nope.json"), false).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
