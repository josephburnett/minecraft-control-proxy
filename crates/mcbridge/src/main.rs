//! mcbridge binary.
//!
//! Subcommands: `serve` (default; MCP on stdio), `auth <edition>`, `realms <edition>`,
//! `ping <edition> <address>`. Logging goes to the file named in the config, never to stdout.

mod cli;
mod config;
mod handler;
mod logger;
mod serve;

use cli::{Args, Command};
use config::Config;
use mccore::Edition;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

fn main() {
    let code = run(std::env::args().skip(1));
    std::process::exit(code);
}

fn run(argv: impl IntoIterator<Item = String>) -> i32 {
    let args = match cli::parse(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("mcbridge: {e}\nRun `mcbridge --help` for usage.");
            return 2;
        }
    };
    match &args.command {
        Command::Help => {
            print!("{}", cli::USAGE);
            0
        }
        Command::Version => {
            println!("mcbridge {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Command::Serve => serve_main(&args),
        Command::Connect => connect_main(&args),
        Command::Auth(_) | Command::Realms(_) | Command::Ping(..) => tool_main(&args),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the async runtime: {e}"))
}

fn serve_main(args: &Args) -> i32 {
    // Before MCP starts, stderr is the only place for fatal errors.
    let config = match Config::load(&args.config, args.insecure_listen) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("mcbridge: {e}");
            return 1;
        }
    };
    if let Err(e) = logger::FileLogger::open(&config.log, args.log_level)
        .map_err(|e| format!("cannot open log {}: {e}", config.log.display()))
        .and_then(logger::FileLogger::install)
    {
        eprintln!("mcbridge: {e}");
        return 1;
    }
    let rt = match runtime() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("mcbridge: {e}");
            return 1;
        }
    };
    let result = rt.block_on(serve::run(config));
    rt.shutdown_timeout(Duration::from_millis(500));
    log::logger().flush();
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("mcbridge: {e}");
            1
        }
    }
}

/// `connect`: the stdio MCP server Claude Code starts; it only relays to a running `serve`.
fn connect_main(args: &Args) -> i32 {
    let result = tool_config(args).and_then(|config| {
        let rt = runtime()?;
        let r = rt.block_on(serve::connect(&config.socket));
        // The stdin reader may be parked in a blocking read; do not wait for it.
        rt.shutdown_timeout(Duration::from_millis(100));
        r
    });
    match result {
        Ok(()) => 0,
        Err(e) => {
            // stderr never carries MCP, so the reason can be reported there.
            eprintln!("mcbridge: {e}");
            1
        }
    }
}

/// Config for the interactive commands: optional unless `--config` was given.
fn tool_config(args: &Args) -> Result<Config, String> {
    if args.config_explicit || args.config.exists() {
        Config::load(&args.config, args.insecure_listen)
    } else {
        Ok(Config::without_file(Path::new(".")))
    }
}

fn tool_main(args: &Args) -> i32 {
    let config = match tool_config(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("mcbridge: {e}");
            return 1;
        }
    };
    if let Ok(l) = logger::FileLogger::open(&config.log, args.log_level) {
        let _ = l.install();
    }
    let rt = match runtime() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("mcbridge: {e}");
            return 1;
        }
    };
    let result = rt.block_on(async {
        match &args.command {
            Command::Auth(edition) => auth_cmd(&config, *edition, args.account.as_deref()).await,
            Command::Realms(edition) => {
                realms_cmd(&config, *edition, args.account.as_deref()).await
            }
            Command::Ping(edition, address) => ping_cmd(*edition, address).await,
            _ => Ok(()),
        }
    });
    rt.shutdown_timeout(Duration::from_millis(500));
    match result {
        Ok(()) => 0,
        Err(e) => {
            log::error!("{e}");
            eprintln!("mcbridge: {e}");
            1
        }
    }
}

fn prompt() -> auth::Prompt {
    Box::new(|uri: &str, code: &str| {
        eprintln!("To sign in, open {uri} in a browser and enter the code {code}");
        eprintln!("Waiting for sign-in to complete...");
    })
}

enum AnyAccount {
    Bedrock(Box<auth::bedrock::Account>),
    Java(Box<auth::java::Account>),
}

/// Sign in from the cache, or interactively when the cache has nothing usable.
async fn sign_in(
    config: &Config,
    edition: Edition,
    account: Option<&str>,
) -> Result<AnyAccount, String> {
    let cache = auth::CacheDir(config.cache_dir(account));
    eprintln!("Token cache: {}", cache.0.display());
    let r = match edition {
        Edition::Bedrock => auth::bedrock::Account::login(&cache, Some(prompt()))
            .await
            .map(|a| AnyAccount::Bedrock(Box::new(a))),
        Edition::Java => auth::java::Account::login(&cache, Some(prompt()))
            .await
            .map(|a| AnyAccount::Java(Box::new(a))),
    };
    r.map_err(|e| format!("{edition} sign-in failed: {e}"))
}

async fn auth_cmd(config: &Config, edition: Edition, account: Option<&str>) -> Result<(), String> {
    match sign_in(config, edition, account).await? {
        AnyAccount::Bedrock(a) => {
            let id = a.identity();
            println!(
                "Signed in to Bedrock as {} (xuid {})",
                id.display_name, id.xuid
            );
        }
        AnyAccount::Java(a) => {
            let p = a.profile();
            println!("Signed in to Java as {} (uuid {})", p.name, p.id);
        }
    }
    log::info!("{edition} sign-in completed (account {account:?})");
    Ok(())
}

async fn realms_cmd(
    config: &Config,
    edition: Edition,
    account: Option<&str>,
) -> Result<(), String> {
    let realms = match sign_in(config, edition, account).await? {
        AnyAccount::Bedrock(a) => a.realms_list().await,
        AnyAccount::Java(a) => a.realms_list().await,
    }
    .map_err(|e| format!("listing {edition} Realms failed: {e}"))?;
    if realms.is_empty() {
        println!("No {edition} Realms are visible to this account.");
        return Ok(());
    }
    println!("{:<12} {:<14} {:<32} OWNER", "ID", "STATE", "NAME");
    for r in realms {
        println!("{:<12} {:<14} {:<32} {}", r.id, r.state, r.name, r.owner);
    }
    match edition {
        Edition::Bedrock => println!(
            "\nBedrock proxies join by invite code (\"upstream\": {{\"realm_invite\": \"...\"}}); \
             the Realm owner shares it from the Realm settings."
        ),
        Edition::Java => {
            println!("\nUse the ID in a Java proxy entry: \"upstream\": {{\"realm_id\": <ID>}}")
        }
    }
    Ok(())
}

async fn ping_cmd(edition: Edition, address: &str) -> Result<(), String> {
    let timeout = Duration::from_secs(5);
    match edition {
        Edition::Bedrock => {
            let addr = resolve_socket_addr(address, 19132).await?;
            let started = std::time::Instant::now();
            let adv = bedrock::Proxy::status_query(addr, timeout)
                .await
                .map_err(|e| format!("ping {address}: {e}"))?;
            println!(
                "{} (Bedrock {}, protocol {}) players {}/{} level {:?} mode {} in {} ms",
                adv.motd,
                adv.game_version,
                adv.protocol_version,
                adv.players,
                adv.max_players,
                adv.level_name,
                adv.game_mode,
                started.elapsed().as_millis()
            );
        }
        Edition::Java => {
            let (status, rtt) = java::Proxy::status_query(address)
                .await
                .map_err(|e| format!("ping {address}: {e}"))?;
            let players = status
                .players
                .as_ref()
                .map(|p| format!("{}/{}", p.online, p.max))
                .unwrap_or_else(|| "?".into());
            println!(
                "{} ({} protocol {}) players {} in {} ms",
                java::text::plain_from_json(&status.description),
                status.version.name,
                status.version.protocol,
                players,
                rtt.as_millis()
            );
        }
    }
    Ok(())
}

async fn resolve_socket_addr(address: &str, default_port: u16) -> Result<SocketAddr, String> {
    if let Ok(a) = address.parse::<SocketAddr>() {
        return Ok(a);
    }
    let with_port = if address.contains(':') && !address.starts_with('[') {
        address.to_string()
    } else {
        format!("{address}:{default_port}")
    };
    tokio::net::lookup_host(&with_port)
        .await
        .map_err(|e| format!("resolve {address}: {e}"))?
        .next()
        .ok_or_else(|| format!("resolve {address}: no address"))
}

/// Run a future on a fresh current-thread runtime (tests cannot use `#[tokio::test]` because this
/// crate has no `tokio::test` feature set up for the binary target).
#[cfg(test)]
pub(crate) fn test_block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn exit_codes() {
        assert_eq!(run(argv("--help")), 0);
        assert_eq!(run(argv("--version")), 0);
        assert_eq!(run(argv("bogus")), 2);
        assert_eq!(run(argv("--config /nonexistent/mcbridge.json serve")), 1);
        assert_eq!(
            run(argv("--config /nonexistent/mcbridge.json realms java")),
            1
        );
    }

    #[test]
    fn ping_unreachable_is_an_error() {
        assert_eq!(run(argv("ping java 127.0.0.1:1")), 1);
    }

    #[test]
    fn resolve_addresses() {
        test_block_on(async {
            assert_eq!(
                resolve_socket_addr("127.0.0.1:19140", 19132).await.unwrap(),
                "127.0.0.1:19140".parse::<SocketAddr>().unwrap()
            );
            assert_eq!(
                resolve_socket_addr("localhost", 19132)
                    .await
                    .unwrap()
                    .port(),
                19132
            );
        })
    }
}
