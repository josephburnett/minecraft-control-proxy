//! `serve`: sign in, start proxies, serve MCP on stdio until EOF or a signal.

use crate::config::{Config, ProxyConfig};
use crate::handler::{INSTRUCTIONS, ToolsHandler};
use mccore::tools::Tools;
use mccore::{
    Backend, BlockPos, BlockState, BoxFuture, CommandResult, Edition, Error, EventLog, Snapshot,
    Status, World,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// File under the auth directory holding the Bedrock listener's persistent NetherNet identity key.
pub const BEDROCK_IDENTITY_KEY_FILE: &str = "bedrock-nethernet-identity.key";

/// Stand-in backend for a proxy that could not start. `status` shows it as disconnected with
/// the reason in a note; every action fails with that reason.
pub struct Unavailable {
    name: String,
    edition: Edition,
    reason: String,
    world: Arc<World>,
    events: Arc<EventLog>,
}

impl Unavailable {
    pub fn new(name: &str, edition: Edition, reason: impl Into<String>) -> Unavailable {
        Unavailable {
            name: name.to_string(),
            edition,
            reason: reason.into(),
            world: Arc::new(World::new()),
            events: Arc::new(EventLog::new(16)),
        }
    }

    fn err(&self) -> Error {
        Error::Unsupported(format!(
            "proxy {} is unavailable: {}",
            self.name, self.reason
        ))
    }
}

impl Backend for Unavailable {
    fn name(&self) -> &str {
        &self.name
    }
    fn edition(&self) -> Edition {
        self.edition
    }
    fn snapshot(&self) -> Snapshot {
        let mut s = Snapshot::empty(self.edition);
        s.status = Status::Disconnected;
        s
    }
    fn world(&self) -> Arc<World> {
        self.world.clone()
    }
    fn events(&self) -> Arc<EventLog> {
        self.events.clone()
    }
    fn send_chat<'a>(&'a self, _text: &'a str) -> BoxFuture<'a, Result<(), Error>> {
        let e = self.err();
        Box::pin(async move { Err(e) })
    }
    fn run_command<'a>(
        &'a self,
        _command: &'a str,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<CommandResult, Error>> {
        let e = self.err();
        Box::pin(async move { Err(e) })
    }
    fn place_block<'a>(
        &'a self,
        _pos: BlockPos,
        _block: &'a BlockState,
    ) -> BoxFuture<'a, Result<(), Error>> {
        let e = self.err();
        Box::pin(async move { Err(e) })
    }
}

/// Account sign-in state for one (edition, account name) pair.
enum Account<A> {
    Ready(Arc<A>),
    /// Interactive sign-in needed; carries the user-facing hint.
    Required(String),
    Failed(String),
}

impl<A> Account<A> {
    fn get(&self) -> Option<Arc<A>> {
        match self {
            Account::Ready(a) => Some(a.clone()),
            _ => None,
        }
    }
}

fn classify<A>(edition: Edition, account: Option<&str>, r: Result<A, auth::Error>) -> Account<A> {
    let label = match account {
        Some(a) => format!("{edition} account {a:?}"),
        None => format!("{edition} account"),
    };
    match r {
        Ok(a) => {
            log::info!("{label} signed in from cache");
            Account::Ready(Arc::new(a))
        }
        Err(auth::Error::InteractionRequired { .. }) => {
            let cmd = match account {
                Some(a) => format!("mcbridge auth {edition} --account {a}"),
                None => format!("mcbridge auth {edition}"),
            };
            let hint = format!(
                "no cached sign-in for the {label}; run `{cmd}` in a terminal, then restart the MCP server"
            );
            log::error!("{hint}");
            Account::Required(hint)
        }
        Err(e) => {
            log::error!("{label} sign-in failed: {e}");
            Account::Failed(e.to_string())
        }
    }
}

/// Cached sign-ins, keyed by account name, for the editions the config needs.
struct Accounts {
    bedrock: HashMap<Option<String>, Account<auth::bedrock::Account>>,
    java: HashMap<Option<String>, Account<auth::java::Account>>,
}

impl Accounts {
    /// Sign in (cache only, never prompting) for every distinct account the proxies reference.
    async fn sign_in(config: &Config) -> Accounts {
        let mut accounts = Accounts {
            bedrock: HashMap::new(),
            java: HashMap::new(),
        };
        for p in config.proxies.iter().filter(|p| !p.offline) {
            let cache = auth::CacheDir(config.cache_dir(p.account.as_deref()));
            match p.edition {
                Edition::Bedrock => {
                    if !accounts.bedrock.contains_key(&p.account) {
                        let r = auth::bedrock::Account::login(&cache, None).await;
                        accounts.bedrock.insert(
                            p.account.clone(),
                            classify(p.edition, p.account.as_deref(), r),
                        );
                    }
                }
                Edition::Java => {
                    if !accounts.java.contains_key(&p.account) {
                        let r = auth::java::Account::login(&cache, None).await;
                        accounts.java.insert(
                            p.account.clone(),
                            classify(p.edition, p.account.as_deref(), r),
                        );
                    }
                }
            }
        }
        accounts
    }

    /// Notes `status` reports for a proxy, from its sign-in state.
    fn notes(&self, tools: &Tools, p: &ProxyConfig) {
        if p.offline {
            return;
        }
        let (required, failed) = match p.edition {
            Edition::Bedrock => match self.bedrock.get(&p.account) {
                Some(Account::Required(h)) => (Some(h.clone()), None),
                Some(Account::Failed(e)) => (None, Some(e.clone())),
                _ => (None, None),
            },
            Edition::Java => match self.java.get(&p.account) {
                Some(Account::Required(h)) => (Some(h.clone()), None),
                Some(Account::Failed(e)) => (None, Some(e.clone())),
                _ => (None, None),
            },
        };
        if let Some(hint) = required {
            tools.set_note(&p.name, "auth_required", json!(true));
            tools.set_note(&p.name, "auth_hint", json!(hint));
        }
        if let Some(e) = failed {
            tools.set_note(&p.name, "auth_error", json!(e));
        }
    }
}

async fn start_proxy(
    config: &Config,
    p: &ProxyConfig,
    accounts: &Accounts,
) -> Result<Arc<dyn Backend>, String> {
    match p.edition {
        Edition::Bedrock => {
            let cfg = p.bedrock()?;
            let account = if p.offline {
                None
            } else {
                accounts.bedrock.get(&p.account).and_then(Account::get)
            };
            let options = bedrock::proxy::ProxyOptions {
                identity_key_file: Some(config.auth_dir.join(BEDROCK_IDENTITY_KEY_FILE)),
            };
            let proxy = bedrock::Proxy::start_with(cfg, account, options)
                .await
                .map_err(|e| e.to_string())?;
            Ok(proxy)
        }
        Edition::Java => {
            let cfg = p.java()?;
            let account = if p.offline {
                None
            } else {
                accounts.java.get(&p.account).and_then(Account::get)
            };
            let proxy = java::Proxy::start(cfg, account)
                .await
                .map_err(|e| e.to_string())?;
            Ok(proxy)
        }
    }
}

/// Build the tool layer: sign in (cache only), start every proxy, attach status notes.
pub async fn start(config: &Config) -> Tools {
    let accounts = Accounts::sign_in(config).await;
    let mut backends: Vec<Arc<dyn Backend>> = Vec::new();
    let mut start_errors = Vec::new();
    for p in &config.proxies {
        match start_proxy(config, p, &accounts).await {
            Ok(b) => {
                log::info!("proxy {} ({}) listening on {}", p.name, p.edition, p.listen);
                backends.push(b);
            }
            Err(e) => {
                log::error!("proxy {} ({}) failed to start: {e}", p.name, p.edition);
                backends.push(Arc::new(Unavailable::new(&p.name, p.edition, e.clone())));
                start_errors.push((p.name.clone(), e));
            }
        }
    }
    let tools = Tools::new(backends);
    for p in &config.proxies {
        accounts.notes(&tools, p);
        tools.set_note(&p.name, "listen", json!(p.listen.to_string()));
        if let Some(a) = &p.account {
            tools.set_note(&p.name, "account", json!(a));
        }
    }
    for (name, e) in start_errors {
        tools.set_note(&name, "start_error", json!(e));
    }
    tools
}

async fn shutdown_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => tokio::select! {
                _ = tokio::signal::ctrl_c() => "SIGINT",
                _ = term.recv() => "SIGTERM",
            },
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                "SIGINT"
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        "SIGINT"
    }
}

/// Run until stdin closes or a signal arrives.
pub async fn run(config: Config) -> Result<(), String> {
    log::info!(
        "mcbridge {} starting with {} prox{}",
        env!("CARGO_PKG_VERSION"),
        config.proxies.len(),
        if config.proxies.len() == 1 {
            "y"
        } else {
            "ies"
        }
    );
    let tools = Arc::new(start(&config).await);
    let handler = Arc::new(ToolsHandler::new(tools));
    let info = mcp::ServerInfo {
        name: "mcbridge".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        instructions: Some(INSTRUCTIONS.into()),
    };
    tokio::select! {
        r = mcp::serve_stdio(info, handler, None) => match r {
            Ok(()) => {
                log::info!("stdin closed; shutting down");
                Ok(())
            }
            Err(e) => {
                log::error!("MCP server failed: {e}");
                Err(format!("MCP server failed: {e}"))
            }
        },
        sig = shutdown_signal() => {
            log::info!("{sig} received; shutting down");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_reports_reason() {
        crate::test_block_on(async {
            let u = Unavailable::new("r", Edition::Bedrock, "boom");
            let e = u
                .run_command("say", Duration::from_millis(1))
                .await
                .unwrap_err();
            assert!(e.to_string().contains("boom"));
            assert!(u.send_chat("x").await.is_err());
        })
    }

    #[test]
    fn start_offline_java_proxy() {
        crate::test_block_on(async {
            // An offline proxy needs no account and must come up as a real backend waiting for a
            // client, even though its upstream does not exist yet.
            let config = Config::parse(
                r#"{"proxies": [{"name": "t", "edition": "java", "offline": true, "listen": "127.0.0.1:0", "upstream": {"address": "127.0.0.1:1"}}]}"#,
                std::path::Path::new("."),
                false,
            )
            .unwrap();
            let tools = start(&config).await;
            let v = tools.call("status", json!({})).await.unwrap();
            assert_eq!(v[0]["name"], "t");
            assert_eq!(v[0]["status"], "waiting_for_client");
            assert!(v[0].get("auth_required").is_none());
            assert!(v[0].get("start_error").is_none());
        })
    }

    #[test]
    fn missing_sign_in_is_reported_not_fatal() {
        crate::test_block_on(async {
            let dir = std::env::temp_dir().join(format!("mcbridge-test-{}", std::process::id()));
            let config = Config::parse(
                &format!(
                    r#"{{"auth_dir": {:?}, "proxies": [{{"name": "j", "edition": "java", "account": "kid", "listen": "127.0.0.1:0", "upstream": {{"address": "127.0.0.1:1"}}}}]}}"#,
                    dir.to_string_lossy()
                ),
                std::path::Path::new("."),
                false,
            )
            .unwrap();
            assert_eq!(config.cache_dir(Some("kid")), dir.join("kid"));
            let tools = start(&config).await;
            let v = tools.call("status", json!({})).await.unwrap();
            assert_eq!(v[0]["auth_required"], true);
            assert!(
                v[0]["auth_hint"]
                    .as_str()
                    .unwrap()
                    .contains("mcbridge auth java --account kid")
            );
            assert_eq!(v[0]["account"], "kid");
            let _ = std::fs::remove_dir_all(dir);
        })
    }
}
