//! Hand-rolled command line parsing.

use mccore::Edition;
use std::path::PathBuf;

pub const USAGE: &str = "\
mcbridge: a Minecraft proxy that is also an MCP server

USAGE:
    mcbridge [OPTIONS] [serve]                 Run the proxies and offer MCP on a local socket (default)
    mcbridge [OPTIONS] connect                 Bridge stdin/stdout to a running `serve` (what .mcp.json starts)
    mcbridge [OPTIONS] auth <bedrock|java>     Sign in with a Microsoft account (device code) and cache tokens
    mcbridge [OPTIONS] realms <bedrock|java>   List the Realms the account can join (signs in if needed)
    mcbridge [OPTIONS] ping <bedrock|java> <address>
                                               Query a server's status

OPTIONS:
    -c, --config <PATH>      Config file (default: mcbridge.json)
        --log-level <LEVEL>  off, error, warn, info, debug or trace (default: info)
        --insecure-listen    Allow non-loopback listeners without allow_identities
        --account <NAME>     Named sign-in for auth/realms (the \"account\" of a proxy entry)
    -h, --help               Show this help
    -V, --version            Show the version

Logs go to the file named by \"log\" in the config (default mcbridge.log), never to stdout.
The MCP socket is the file named by \"socket\" (default mcbridge.sock next to the config).
Run `mcbridge auth <edition>` once in a terminal before `serve` so the proxies can sign in
from the token cache without prompting.
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve,
    Connect,
    Auth(Edition),
    Realms(Edition),
    Ping(Edition, String),
    Help,
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub command: Command,
    pub config: PathBuf,
    /// Whether `--config` was given (a missing explicit config is an error for every command).
    pub config_explicit: bool,
    pub log_level: log::LevelFilter,
    pub insecure_listen: bool,
    /// Named sign-in for `auth` and `realms`.
    pub account: Option<String>,
}

fn parse_edition(s: Option<String>, cmd: &str) -> Result<Edition, String> {
    match s.as_deref() {
        Some("bedrock") => Ok(Edition::Bedrock),
        Some("java") => Ok(Edition::Java),
        Some(other) => Err(format!(
            "{cmd}: unknown edition {other:?} (expected bedrock or java)"
        )),
        None => Err(format!("{cmd}: missing edition (bedrock or java)")),
    }
}

fn parse_level(s: &str) -> Result<log::LevelFilter, String> {
    s.parse::<log::LevelFilter>()
        .map_err(|_| format!("invalid log level {s:?}"))
}

pub fn parse(argv: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut config = None;
    let mut log_level = log::LevelFilter::Info;
    let mut insecure_listen = false;
    let mut account = None;
    let mut help = false;
    let mut version = false;
    let mut positional: Vec<String> = Vec::new();
    let mut it = argv.into_iter();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => it.next().ok_or_else(|| format!("{name} needs a value")),
            }
        };
        match flag.as_str() {
            "-c" | "--config" => config = Some(PathBuf::from(value("--config")?)),
            "--log-level" => log_level = parse_level(&value("--log-level")?)?,
            "--insecure-listen" => insecure_listen = true,
            "--account" => account = Some(value("--account")?),
            "-h" | "--help" => help = true,
            "-V" | "--version" => version = true,
            "--" => positional.extend(it.by_ref()),
            f if f.starts_with('-') && f.len() > 1 => return Err(format!("unknown option {f}")),
            _ => positional.push(arg),
        }
    }
    let command = if help {
        Command::Help
    } else if version {
        Command::Version
    } else {
        let mut pos = positional.into_iter();
        let cmd = pos.next();
        let command = match cmd.as_deref() {
            None | Some("serve") => Command::Serve,
            Some("connect") => Command::Connect,
            Some("auth") => Command::Auth(parse_edition(pos.next(), "auth")?),
            Some("realms") => Command::Realms(parse_edition(pos.next(), "realms")?),
            Some("ping") => {
                let edition = parse_edition(pos.next(), "ping")?;
                let address = pos.next().ok_or("ping: missing address")?;
                Command::Ping(edition, address)
            }
            Some("help") => Command::Help,
            Some(other) => return Err(format!("unknown command {other:?}")),
        };
        if let Some(extra) = pos.next() {
            return Err(format!("unexpected argument {extra:?}"));
        }
        command
    };
    Ok(Args {
        command,
        config_explicit: config.is_some(),
        config: config.unwrap_or_else(|| PathBuf::from("mcbridge.json")),
        log_level,
        insecure_listen,
        account,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Args, String> {
        parse(s.split_whitespace().map(String::from))
    }

    #[test]
    fn defaults_to_serve() {
        let a = p("").unwrap();
        assert_eq!(a.command, Command::Serve);
        assert_eq!(a.config, PathBuf::from("mcbridge.json"));
        assert!(!a.config_explicit);
        assert_eq!(a.log_level, log::LevelFilter::Info);
        assert!(!a.insecure_listen);
        assert_eq!(p("serve").unwrap().command, Command::Serve);
    }

    #[test]
    fn options_anywhere() {
        let a = p("--log-level debug serve --config /tmp/x.json --insecure-listen").unwrap();
        assert_eq!(a.command, Command::Serve);
        assert_eq!(a.config, PathBuf::from("/tmp/x.json"));
        assert!(a.config_explicit);
        assert_eq!(a.log_level, log::LevelFilter::Debug);
        assert!(a.insecure_listen);
        let a = p("--config=c.json --log-level=trace").unwrap();
        assert_eq!(a.config, PathBuf::from("c.json"));
        assert_eq!(a.log_level, log::LevelFilter::Trace);
        assert_eq!(p("-c a.json").unwrap().config, PathBuf::from("a.json"));
        assert_eq!(
            p("auth bedrock --account kid").unwrap().account.as_deref(),
            Some("kid")
        );
    }

    #[test]
    fn subcommands() {
        assert_eq!(
            p("auth bedrock").unwrap().command,
            Command::Auth(Edition::Bedrock)
        );
        assert_eq!(
            p("realms java").unwrap().command,
            Command::Realms(Edition::Java)
        );
        assert_eq!(
            p("ping java play.example.net:25565").unwrap().command,
            Command::Ping(Edition::Java, "play.example.net:25565".into())
        );
        assert_eq!(p("connect").unwrap().command, Command::Connect);
        assert_eq!(p("--help").unwrap().command, Command::Help);
        assert_eq!(p("auth --help").unwrap().command, Command::Help);
        assert_eq!(p("help").unwrap().command, Command::Help);
        assert_eq!(p("-V").unwrap().command, Command::Version);
    }

    #[test]
    fn errors() {
        assert!(p("auth").unwrap_err().contains("missing edition"));
        assert!(p("auth pocket").unwrap_err().contains("unknown edition"));
        assert!(p("ping bedrock").unwrap_err().contains("missing address"));
        assert!(p("frobnicate").unwrap_err().contains("unknown command"));
        assert!(
            p("serve extra")
                .unwrap_err()
                .contains("unexpected argument")
        );
        assert!(p("--bogus").unwrap_err().contains("unknown option"));
        assert!(p("--config").unwrap_err().contains("needs a value"));
        assert!(
            p("--log-level loud")
                .unwrap_err()
                .contains("invalid log level")
        );
    }
}
