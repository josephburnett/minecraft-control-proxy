//! `mcbridge.json`: parsing and validation.
//!
//! ```json
//! {
//!   "log": "mcbridge.log",
//!   "auth_dir": ".auth",
//!   "structures_dir": "structures",
//!   "proxies": [
//!     { "name": "main", "listen": "127.0.0.1:25565",
//!       "upstream": { "address": "play.example.net:25565" }, "online_mode": true },
//!     { "name": "kid", "listen": "127.0.0.1:25566",
//!       "upstream": { "realm_id": 1234567 }, "account": "kid" }
//!   ]
//! }
//! ```
//!
//! Relative paths are resolved against the config file's directory. `account` names the cached
//! sign-in a proxy uses (`mcbridge auth --account <name>`); proxies without it share the default
//! sign-in. Tokens live in `<auth_dir>/<account>/`. `structures_dir` holds the `.schem` files of
//! `structure_save` / `structure_paste` (created when the first is saved). A proxy entry may still
//! carry `"edition": "java"` from older configs; it is accepted and ignored.

use java::UpstreamConfig;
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
    /// Left over from configs written when mcbridge also proxied Bedrock: only "java" is accepted.
    #[serde(default)]
    edition: Option<String>,
    #[serde(default)]
    listen: Option<String>,
    upstream: RawUpstream,
    #[serde(default)]
    allow_identities: Vec<String>,
    #[serde(default)]
    online_mode: bool,
    #[serde(default)]
    offline: bool,
    #[serde(default)]
    account: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUpstream {
    #[serde(default)]
    realm_id: Option<i64>,
    #[serde(default)]
    address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyConfig {
    pub name: String,
    pub listen: SocketAddr,
    pub upstream: UpstreamConfig,
    pub allow_identities: Vec<String>,
    /// Verify connecting clients through the session server.
    pub online_mode: bool,
    /// Log in upstream without an account (offline-mode test servers only).
    pub offline: bool,
    /// Named sign-in to use upstream; `None` is the default cache.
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

const DEFAULT_LISTEN: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 25565);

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
            match p.edition.as_deref() {
                None | Some("java") => {}
                Some("bedrock") => {
                    return Err(ctx(
                        "Bedrock support was removed from mcbridge; only Java proxies remain"
                            .into(),
                    ));
                }
                Some(other) => return Err(ctx(format!("unknown edition {other:?}"))),
            }
            let listen = match &p.listen {
                None => DEFAULT_LISTEN,
                Some(s) => s.parse::<SocketAddr>().map_err(|_| {
                    ctx(format!(
                        "listen {s:?} is not an ip:port address such as 127.0.0.1:25565"
                    ))
                })?,
            };
            if !listens.insert(listen) {
                return Err(ctx(format!(
                    "listen address {listen} is used by another proxy"
                )));
            }
            let upstream = match p.upstream {
                RawUpstream {
                    realm_id: Some(id),
                    address: None,
                } => UpstreamConfig::Realm(id),
                RawUpstream {
                    realm_id: None,
                    address: Some(a),
                } => {
                    if a.trim().is_empty() {
                        return Err(ctx("upstream address must not be empty".into()));
                    }
                    UpstreamConfig::Address(a.trim().to_string())
                }
                _ => {
                    return Err(ctx(
                        "upstream needs exactly one of realm_id or address".into()
                    ));
                }
            };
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
                if !p.online_mode {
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
                listen,
                upstream,
                allow_identities,
                online_mode: p.online_mode,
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
    pub fn java(&self) -> java::Config {
        java::Config {
            name: self.name.clone(),
            listen: self.listen,
            upstream: self.upstream.clone(),
            online_mode: self.online_mode,
            allow_identities: self.allow_identities.clone(),
            offline: self.offline,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Config, String> {
        Config::parse(s, Path::new("/srv/mc"), false)
    }

    #[test]
    fn doc_example() {
        let c = parse(
            r#"{
              "log": "mcbridge.log",
              "proxies": [
                { "name": "main", "listen": "127.0.0.1:25565",
                  "upstream": { "address": "play.example.net:25565" }, "online_mode": true },
                { "name": "kid", "listen": "127.0.0.1:25566",
                  "upstream": { "realm_id": 1234567 }, "account": "kid" }
              ]
            }"#,
        )
        .unwrap();
        assert_eq!(c.log, PathBuf::from("/srv/mc/mcbridge.log"));
        assert_eq!(c.auth_dir, PathBuf::from("/srv/mc/.auth"));
        assert_eq!(c.structures_dir, PathBuf::from("/srv/mc/structures"));
        assert_eq!(c.proxies.len(), 2);
        assert!(c.proxies[0].online_mode);
        let j = c.proxies[0].java();
        assert_eq!(
            j.upstream,
            UpstreamConfig::Address("play.example.net:25565".into())
        );
        assert_eq!(c.proxies[1].upstream, UpstreamConfig::Realm(1234567));
        assert_eq!(c.proxies[1].account.as_deref(), Some("kid"));
    }

    #[test]
    fn defaults() {
        let c = parse(
            r#"{"proxies": [
                {"name": "j", "upstream": {"realm_id": 42}, "offline": true}
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            c.proxies[0].listen,
            "127.0.0.1:25565".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(c.proxies[0].java().upstream, UpstreamConfig::Realm(42));
        assert!(c.proxies[0].offline);
        assert!(!c.proxies[0].online_mode);
        assert!(c.proxies[0].account.is_none());
    }

    #[test]
    fn edition_java_is_accepted_and_bedrock_is_refused() {
        let c = parse(
            r#"{"proxies": [{"name": "j", "edition": "java", "upstream": {"address": "x"}}]}"#,
        )
        .unwrap();
        assert_eq!(c.proxies[0].upstream, UpstreamConfig::Address("x".into()));
        let e = parse(
            r#"{"proxies": [{"name": "b", "edition": "bedrock", "upstream": {"address": "x"}}]}"#,
        )
        .unwrap_err();
        assert!(e.contains("Bedrock support was removed"), "{e}");
    }

    #[test]
    fn rejects_bad_configs() {
        let cases = [
            (r#"{"proxies": []}"#, "no proxies"),
            (r#"{"proxies": [], "extra": 1}"#, "unknown field"),
            (
                r#"{"proxies": [{"name": "a", "upstream": {"address": "x"}},
                                {"name": "a", "upstream": {"address": "y"}}]}"#,
                "duplicate proxy name",
            ),
            (
                r#"{"proxies": [{"name": "a", "upstream": {"realm_invite": "x"}}]}"#,
                "unknown field",
            ),
            (
                r#"{"proxies": [{"name": "a", "upstream": {}}]}"#,
                "exactly one",
            ),
            (
                r#"{"proxies": [{"name": "a", "upstream": {"address": "x", "realm_id": 1}}]}"#,
                "exactly one",
            ),
            (
                r#"{"proxies": [{"name": "a", "upstream": {"address": " "}}]}"#,
                "must not be empty",
            ),
            (
                r#"{"proxies": [{"name": "a", "listen": "localhost:1", "upstream": {"address": "x"}}]}"#,
                "not an ip:port",
            ),
            (
                r#"{"proxies": [{"name": "a", "listen": "0.0.0.0:25565", "upstream": {"address": "x"}}]}"#,
                "allow_identities",
            ),
            (
                r#"{"proxies": [{"name": "a", "listen": "0.0.0.0:25565", "allow_identities": ["u"], "upstream": {"address": "x"}}]}"#,
                "online_mode",
            ),
            (
                r#"{"proxies": [{"name": "a", "upstream": {"address": "x"}},
                                {"name": "b", "upstream": {"address": "y"}}]}"#,
                "used by another",
            ),
            (
                r#"{"proxies": [{"name": " ", "upstream": {"address": "x"}}]}"#,
                "must not be empty",
            ),
            (
                r#"{"proxies": [{"name": "a", "account": "../x", "upstream": {"address": "x"}}]}"#,
                "may only contain",
            ),
            (
                r#"{"proxies": [{"name": "a", "edition": "pocket", "upstream": {"address": "x"}}]}"#,
                "unknown edition",
            ),
        ];
        for (text, want) in cases {
            let e = parse(text).unwrap_err();
            assert!(e.contains(want), "{text}: {e}");
        }
    }

    #[test]
    fn non_loopback_listen() {
        let open = r#"{"proxies": [{"name": "a", "listen": "0.0.0.0:25565", "upstream": {"address": "x"}}]}"#;
        assert!(parse(open).is_err());
        assert!(Config::parse(open, Path::new("."), true).is_ok());
        let allowed = r#"{"proxies": [
            {"name": "b", "listen": "[::]:25565", "online_mode": true, "allow_identities": ["u"], "upstream": {"address": "x"}}
        ]}"#;
        assert!(parse(allowed).is_ok());
        let v6_loopback = r#"{"proxies": [{"name": "a", "listen": "[::1]:25565", "upstream": {"address": "x"}}]}"#;
        assert!(parse(v6_loopback).is_ok());
    }

    #[test]
    fn load_resolves_relative_to_file() {
        let dir = std::env::temp_dir().join(format!("mcbridge-load-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mcbridge.json");
        std::fs::write(
            &path,
            r#"{"log": "logs/x.log", "structures_dir": "builds", "proxies": [{"name": "j", "upstream": {"address": "x"}}]}"#,
        )
        .unwrap();
        let c = Config::load(&path, false).unwrap();
        assert_eq!(c.log, dir.join("logs/x.log"));
        assert_eq!(c.structures_dir, dir.join("builds"));
        assert!(Config::load(&dir.join("nope.json"), false).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
