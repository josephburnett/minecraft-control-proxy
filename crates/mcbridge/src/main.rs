//! mcbridge binary.
//!
//! Subcommands: `serve` (default; MCP on a local socket), `connect` (stdio relay to it), `auth`,
//! `realms`, `ping <address>`. Logging goes to the file named in the config, never to stdout.

mod cli;
mod config;
mod handler;
mod logger;
mod serve;

use cli::{Args, Command};
use config::Config;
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
        Command::Auth | Command::Realms | Command::Ping(_) => tool_main(&args),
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
            Command::Auth => auth_cmd(&config, args.account.as_deref()).await,
            Command::Realms => realms_cmd(&config, args.account.as_deref()).await,
            Command::Ping(address) => ping_cmd(address).await,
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

/// Sign in from the cache, or interactively when the cache has nothing usable.
async fn sign_in(config: &Config, account: Option<&str>) -> Result<auth::java::Account, String> {
    let cache = auth::CacheDir(config.cache_dir(account));
    eprintln!("Token cache: {}", cache.0.display());
    auth::java::Account::login(&cache, Some(prompt()))
        .await
        .map_err(|e| format!("sign-in failed: {e}"))
}

async fn auth_cmd(config: &Config, account: Option<&str>) -> Result<(), String> {
    let a = sign_in(config, account).await?;
    let p = a.profile();
    println!("Signed in as {} (uuid {})", p.name, p.id);
    log::info!("sign-in completed (account {account:?})");
    Ok(())
}

async fn realms_cmd(config: &Config, account: Option<&str>) -> Result<(), String> {
    let realms = sign_in(config, account)
        .await?
        .realms_list()
        .await
        .map_err(|e| format!("listing Realms failed: {e}"))?;
    if realms.is_empty() {
        println!("No Realms are visible to this account.");
        return Ok(());
    }
    println!("{:<12} {:<14} {:<32} OWNER", "ID", "STATE", "NAME");
    for r in realms {
        println!("{:<12} {:<14} {:<32} {}", r.id, r.state, r.name, r.owner);
    }
    println!("\nUse the ID in a proxy entry: \"upstream\": {{\"realm_id\": <ID>}}");
    Ok(())
}

async fn ping_cmd(address: &str) -> Result<(), String> {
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
    Ok(())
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
        assert_eq!(run(argv("--config /nonexistent/mcbridge.json realms")), 1);
    }

    #[test]
    fn ping_unreachable_is_an_error() {
        assert_eq!(run(argv("ping 127.0.0.1:1")), 1);
    }
}
