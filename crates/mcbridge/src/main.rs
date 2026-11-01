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
    // The stdin reader may be parked in a blocking read; do not wait for it.
    rt.shutdown_timeout(Duration::from_millis(500));
    log::logger().flush();
    match result {
        Ok(()) => 0,
        Err(e) => {
            // stderr never carries MCP, so a fatal error can be reported there too.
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
            Command::Auth(edition) => auth_cmd(&config, *edition).await,
            Command::Realms(edition) => realms_cmd(*edition),
            Command::Ping(edition, address) => ping_cmd(*edition, address),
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

async fn auth_cmd(config: &Config, edition: Edition) -> Result<(), String> {
    let cache = auth::CacheDir(config.auth_dir.clone());
    eprintln!("Token cache: {}", config.auth_dir.display());
    match edition {
        Edition::Bedrock => {
            let account = auth::bedrock::Account::login(&cache, Some(prompt()))
                .await
                .map_err(|e| format!("bedrock sign-in failed: {e}"))?;
            let id = account.identity();
            println!(
                "Signed in to Bedrock as {} (xuid {})",
                id.display_name, id.xuid
            );
        }
        Edition::Java => {
            let account = auth::java::Account::login(&cache, Some(prompt()))
                .await
                .map_err(|e| format!("java sign-in failed: {e}"))?;
            let p = account.profile();
            println!("Signed in to Java as {} (uuid {})", p.name, p.id);
        }
    }
    log::info!("{edition} sign-in completed");
    Ok(())
}

fn realms_cmd(edition: Edition) -> Result<(), String> {
    // TODO(auth): list Realms once `auth::bedrock::Account` / `auth::java::Account` expose a
    // listing call (e.g. `realms() -> Vec<Realm { id, name, owner, state }>`); today they only
    // resolve a known invite code or realm id to an address.
    Err(format!(
        "listing {edition} Realms is not available yet (the auth crate has no Realms listing call)"
    ))
}

fn ping_cmd(edition: Edition, address: &str) -> Result<(), String> {
    // TODO(bedrock, java): call the status query (RakNet unconnected ping / Java server list
    // ping) once the protocol crates expose one as a public function.
    Err(format!(
        "ping {edition} {address}: not available yet (the {edition} crate exposes no status query)"
    ))
}

/// Runs a future on a fresh runtime. `#[tokio::test]` cannot be used in this crate: the
/// workspace dependency named `core` shadows `::core`, which the macro's expansion refers to.
#[cfg(test)]
fn test_block_on<F: std::future::Future>(f: F) -> F::Output {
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
    fn placeholders_explain() {
        assert!(
            realms_cmd(Edition::Java)
                .unwrap_err()
                .contains("not available yet")
        );
        assert!(
            ping_cmd(Edition::Bedrock, "x:1")
                .unwrap_err()
                .contains("not available yet")
        );
    }
}
