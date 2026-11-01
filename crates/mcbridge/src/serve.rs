//! `serve`: sign in, start proxies, serve MCP on stdio until EOF or a signal.

use crate::config::{Config, ProxyConfig};
use crate::handler::{INSTRUCTIONS, ToolsHandler};
use mccore::tools::Tools;
use mccore::{
    Backend, BlockPos, BlockState, BoxFuture, CommandResult, Edition, Error, EventLog, Snapshot,
    Status, World,
};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// Stand-in backend for a proxy that could not start. `status` shows it as disconnected with
/// the reason in a note; every action fails with that reason.
pub struct Unavailable {
    name: String,
    edition: Edition,
    reason: String,
    world: Arc<World>,
    events: Arc<EventLog>,
    /// Keeps a started proxy alive when it could not be used as a backend.
    _keep: Option<Box<dyn std::any::Any + Send + Sync>>,
}

impl Unavailable {
    pub fn new(name: &str, edition: Edition, reason: impl Into<String>) -> Unavailable {
        Unavailable {
            name: name.to_string(),
            edition,
            reason: reason.into(),
            world: Arc::new(World::new()),
            events: Arc::new(EventLog::new(16)),
            _keep: None,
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

// The protocol crates' `Proxy` types are meant to implement `mccore::Backend`, but the stubs this
// binary was written against do not yet. Autoref-based dispatch picks the `Backend` impl when it
// exists and otherwise falls back to an `Unavailable` stand-in, so this compiles both before and
// after those crates land. Once both proxies implement `Backend`, replace with a plain coercion.
pub struct Started<P>(pub Arc<P>, pub String, pub Edition);

// Exactly one of the two traits is used, depending on whether the proxies implement Backend.
#[allow(dead_code)]
pub trait IntoBackend {
    fn to_backend(&self) -> Arc<dyn Backend>;
}

impl<P: Backend + 'static> IntoBackend for Started<P> {
    fn to_backend(&self) -> Arc<dyn Backend> {
        self.0.clone()
    }
}

#[allow(dead_code)]
pub trait IntoBackendFallback {
    fn to_backend(&self) -> Arc<dyn Backend>;
}

impl<P: Send + Sync + 'static> IntoBackendFallback for &Started<P> {
    fn to_backend(&self) -> Arc<dyn Backend> {
        let mut u = Unavailable::new(
            &self.1,
            self.2,
            "this build's proxy does not implement the Backend trait yet",
        );
        u._keep = Some(Box::new(self.0.clone()));
        Arc::new(u)
    }
}

/// Account sign-in state for one edition.
enum Account<A> {
    NotNeeded,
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

fn classify<A>(edition: Edition, r: Result<A, auth::Error>) -> Account<A> {
    match r {
        Ok(a) => {
            log::info!("{edition} account signed in from cache");
            Account::Ready(Arc::new(a))
        }
        Err(auth::Error::InteractionRequired { .. }) => {
            let hint = format!(
                "no cached {edition} sign-in; run `mcbridge auth {edition}` in a terminal, then restart the MCP server"
            );
            log::error!("{hint}");
            Account::Required(hint)
        }
        Err(e) => {
            log::error!("{edition} sign-in failed: {e}");
            Account::Failed(e.to_string())
        }
    }
}

fn needs_account(config: &Config, edition: Edition) -> bool {
    config
        .proxies
        .iter()
        .any(|p| p.edition == edition && !p.offline)
}

/// Notes `status` reports for a proxy, from the sign-in state.
fn auth_notes<A>(tools: &Tools, p: &ProxyConfig, account: &Account<A>) {
    if p.offline {
        return;
    }
    match account {
        Account::Required(hint) => {
            tools.set_note(&p.name, "auth_required", json!(true));
            tools.set_note(&p.name, "auth_hint", json!(hint));
        }
        Account::Failed(e) => tools.set_note(&p.name, "auth_error", json!(e)),
        Account::NotNeeded | Account::Ready(_) => {}
    }
}

// The explicit borrow selects between the two dispatch traits above.
#[allow(clippy::needless_borrow)]
async fn start_proxy(
    p: &ProxyConfig,
    bedrock_account: &Account<auth::bedrock::Account>,
    java_account: &Account<auth::java::Account>,
) -> Result<Arc<dyn Backend>, String> {
    match p.edition {
        Edition::Bedrock => {
            let cfg = p.bedrock()?;
            let account = if p.offline {
                None
            } else {
                bedrock_account.get()
            };
            let proxy = bedrock::Proxy::start(cfg, account)
                .await
                .map_err(|e| e.to_string())?;
            Ok((&Started(proxy, p.name.clone(), p.edition)).to_backend())
        }
        Edition::Java => {
            let cfg = p.java()?;
            let account = if p.offline { None } else { java_account.get() };
            let proxy = java::Proxy::start(cfg, account)
                .await
                .map_err(|e| e.to_string())?;
            Ok((&Started(proxy, p.name.clone(), p.edition)).to_backend())
        }
    }
}

/// Build the tool layer: sign in (cache only), start every proxy, attach status notes.
pub async fn start(config: &Config) -> Tools {
    let cache = auth::CacheDir(config.auth_dir.clone());
    let bedrock_account = if needs_account(config, Edition::Bedrock) {
        classify(
            Edition::Bedrock,
            auth::bedrock::Account::login(&cache, None).await,
        )
    } else {
        Account::NotNeeded
    };
    let java_account = if needs_account(config, Edition::Java) {
        classify(
            Edition::Java,
            auth::java::Account::login(&cache, None).await,
        )
    } else {
        Account::NotNeeded
    };

    let mut backends: Vec<Arc<dyn Backend>> = Vec::new();
    let mut start_errors = Vec::new();
    for p in &config.proxies {
        match start_proxy(p, &bedrock_account, &java_account).await {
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
        match p.edition {
            Edition::Bedrock => auth_notes(&tools, p, &bedrock_account),
            Edition::Java => auth_notes(&tools, p, &java_account),
        }
        tools.set_note(&p.name, "listen", json!(p.listen.to_string()));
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

    struct NotABackend;

    #[test]
    #[allow(clippy::needless_borrow)]
    fn started_dispatch() {
        let mock = Arc::new(mccore::testing::MockBackend::new("m", Edition::Java));
        let b = (&Started(mock, "m".into(), Edition::Java)).to_backend();
        assert_eq!(b.snapshot().status, Status::WaitingForClient);
        let b = (&Started(Arc::new(NotABackend), "x".into(), Edition::Bedrock)).to_backend();
        assert_eq!(b.name(), "x");
        assert_eq!(b.snapshot().status, Status::Disconnected);
    }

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
    fn start_with_failing_proxies_keeps_status() {
        crate::test_block_on(async {
            // Offline proxies need no account; the stub proxies fail to start, which must surface
            // as an Unavailable backend with a start_error note instead of aborting.
            let config = Config::parse(
                r#"{"proxies": [{"name": "t", "edition": "java", "offline": true, "listen": "127.0.0.1:0", "upstream": {"address": "127.0.0.1:1"}}]}"#,
                std::path::Path::new("."),
                false,
            )
            .unwrap();
            let tools = start(&config).await;
            let v = tools.call("status", json!({})).await.unwrap();
            assert_eq!(v[0]["name"], "t");
            assert_eq!(v[0]["listen"], "127.0.0.1:0");
            assert!(v[0].get("auth_required").is_none());
        })
    }
}
