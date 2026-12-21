//! `serve`: sign in, start proxies and offer MCP on a Unix socket until a signal arrives.
//! `connect`: relay stdin/stdout to that socket, so any number of MCP clients (each one a
//! `connect` process started from `.mcp.json`) share the one running proxy.

use crate::config::{Config, ProxyConfig};
use crate::handler::{INSTRUCTIONS, ToolsHandler};
use mccore::tools::Tools;
use mccore::{
    Backend, BlockPos, BlockState, BoxFuture, CommandResult, Edition, Error, EventLog, Snapshot,
    Status, World,
};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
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
    let tools = Tools::new(backends).with_structures_dir(&config.structures_dir);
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

/// Bind the MCP socket (mode 0600). A socket file left by a dead process is replaced; a live one
/// means another `serve` already runs with this config.
#[cfg(unix)]
fn bind_socket(path: &Path) -> Result<tokio::net::UnixListener, String> {
    use std::os::unix::fs::PermissionsExt;
    if std::os::unix::net::UnixStream::connect(path).is_ok() {
        return Err(format!(
            "mcbridge is already running (MCP socket {} is in use)",
            path.display()
        ));
    }
    let _ = std::fs::remove_file(path);
    let ctx = |e: std::io::Error| format!("cannot create the MCP socket {}: {e}", path.display());
    let listener = tokio::net::UnixListener::bind(path).map_err(ctx)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(ctx)?;
    Ok(listener)
}

/// Serve MCP to every client that connects to the socket, each with its own session.
#[cfg(unix)]
async fn accept_loop(listener: tokio::net::UnixListener, handler: Arc<ToolsHandler>) {
    let mut next_id = 0u64;
    loop {
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
            Err(e) => {
                log::error!("MCP socket accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        next_id += 1;
        let id = next_id;
        log::info!("MCP client {id} connected");
        let (reader, writer) = stream.into_split();
        let info = mcp::ServerInfo {
            name: "mcbridge".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            instructions: Some(INSTRUCTIONS.into()),
        };
        let handler = handler.clone();
        tokio::spawn(async move {
            match mcp::serve(reader, writer, info, handler, None).await {
                Ok(()) => log::info!("MCP client {id} disconnected"),
                Err(e) => log::warn!("MCP client {id} failed: {e}"),
            }
        });
    }
}

/// Run the proxies and the MCP socket until a signal arrives.
#[cfg(unix)]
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
    // Before the proxies, so a second instance stops here instead of fighting over their ports.
    let listener = bind_socket(&config.socket)?;
    let tools = Arc::new(start(&config).await);
    let handler = Arc::new(ToolsHandler::new(tools));
    log::info!("MCP socket {}", config.socket.display());
    for p in &config.proxies {
        eprintln!("mcbridge: proxy {} ({}) on {}", p.name, p.edition, p.listen);
    }
    eprintln!(
        "mcbridge: running; log {}; Ctrl-C to stop",
        config.log.display()
    );
    let sig = tokio::select! {
        () = accept_loop(listener, handler) => unreachable!("the accept loop never returns"),
        sig = shutdown_signal() => sig,
    };
    log::info!("{sig} received; shutting down");
    let _ = std::fs::remove_file(&config.socket);
    Ok(())
}

/// Relay stdin/stdout to a running `serve` until either side closes.
#[cfg(unix)]
pub async fn connect(socket: &Path) -> Result<(), String> {
    let stream = tokio::net::UnixStream::connect(socket).await.map_err(|e| {
        format!(
            "the proxy is not running (MCP socket {}: {e}); start it with `make run`",
            socket.display()
        )
    })?;
    let (mut from_proxy, mut to_proxy) = stream.into_split();
    let (mut stdin, mut stdout) = (tokio::io::stdin(), tokio::io::stdout());
    tokio::select! {
        _ = tokio::io::copy(&mut stdin, &mut to_proxy) => Ok(()),
        r = tokio::io::copy(&mut from_proxy, &mut stdout) => match r {
            Ok(_) => Err("the proxy stopped".into()),
            Err(e) => Err(format!("the proxy connection failed: {e}")),
        },
    }
}

#[cfg(not(unix))]
pub async fn run(_config: Config) -> Result<(), String> {
    Err("serve needs Unix sockets, which this platform does not have".into())
}

#[cfg(not(unix))]
pub async fn connect(_socket: &Path) -> Result<(), String> {
    Err("connect needs Unix sockets, which this platform does not have".into())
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

    #[cfg(unix)]
    #[test]
    fn mcp_over_the_socket_serves_several_clients() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        crate::test_block_on(async {
            let path =
                std::env::temp_dir().join(format!("mcbridge-test-{}.sock", std::process::id()));
            // A stale file from a dead process is replaced.
            std::fs::write(&path, b"").unwrap();
            let listener = bind_socket(&path).unwrap();
            let handler = Arc::new(ToolsHandler::new(Arc::new(Tools::new(Vec::new()))));
            tokio::spawn(accept_loop(listener, handler));
            // A second instance is refused while the first one listens.
            assert!(bind_socket(&path).unwrap_err().contains("already running"));
            for _ in 0..2 {
                let stream = tokio::net::UnixStream::connect(&path).await.unwrap();
                let (r, mut w) = stream.into_split();
                w.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n")
                    .await
                    .unwrap();
                let mut line = String::new();
                BufReader::new(r).read_line(&mut line).await.unwrap();
                assert!(line.contains("run_commands"), "{line}");
            }
            let _ = std::fs::remove_file(&path);
        })
    }
}
