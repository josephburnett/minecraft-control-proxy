//! The proxy against an online-mode server (`MCBRIDGE_JAVA_ONLINE=host:port`) with the cached
//! Java sign-in, read-only. Kept out of [`crate::live_tests`] so that the `live_` filter used for
//! the offline live tests never logs into an online server, whatever the shell exports:
//!
//! ```text
//! MCBRIDGE_JAVA_ONLINE=127.0.0.1:25580 cargo test -p mcbridge-java online_tests -- --ignored --nocapture
//! ```

use crate::live_tests::{StderrLog, wait_for};
use crate::session::{self, Leg};
use crate::testbot::Bot;
use crate::{Config, Proxy, UpstreamConfig};
use mccore::{Backend, Event};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Test bot -> proxy -> an online-mode server, with the proxy logging in upstream as the
/// cached Java account (`MCBRIDGE_AUTH_DIR`, default the repository's `.auth`; the access
/// token is only used for the session server `join` and never printed).
///
/// Read-only: the bot logs in, answers what a client must answer (keep-alives, the spawn
/// teleport, chunk batches), watches for `MCBRIDGE_JAVA_ONLINE_SECONDS` (default 5) seconds
/// in play and leaves. It sends no chat and no commands.
///
/// The bot cannot join the session server, so the proxy's check of the client leg is
/// stubbed: with `MCBRIDGE_JAVA_ONLINE_CLIENT=online` (default) the client leg still runs the
/// whole exchange and is encrypted; `offline` skips it. The bot declares
/// `MCBRIDGE_JAVA_PROTOCOL` (default here: the newest bundled).
#[tokio::test]
#[ignore = "needs an online-mode server (MCBRIDGE_JAVA_ONLINE) and a cached Java sign-in"]
async fn online_upstream() {
    let Ok(addr) = std::env::var("MCBRIDGE_JAVA_ONLINE") else {
        eprintln!("MCBRIDGE_JAVA_ONLINE not set; skipping");
        return;
    };
    if let Ok(level) = std::env::var("MCBRIDGE_TEST_LOG") {
        static LOG: StderrLog = StderrLog;
        let _ = log::set_logger(&LOG);
        log::set_max_level(level.parse().expect("MCBRIDGE_TEST_LOG is a log level"));
    }
    let protocol = std::env::var("MCBRIDGE_JAVA_PROTOCOL")
        .ok()
        .map(|p| p.parse().expect("MCBRIDGE_JAVA_PROTOCOL is a number"))
        .unwrap_or_else(|| crate::version::latest().protocol());
    let online_client = std::env::var("MCBRIDGE_JAVA_ONLINE_CLIENT").as_deref() != Ok("offline");
    let watch = std::env::var("MCBRIDGE_JAVA_ONLINE_SECONDS")
        .ok()
        .map(|s| s.parse().expect("MCBRIDGE_JAVA_ONLINE_SECONDS is a number"))
        .unwrap_or(5);
    let auth_dir = std::env::var("MCBRIDGE_AUTH_DIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../.auth").to_owned());
    let account = auth::java::Account::login(&auth::CacheDir(auth_dir.into()), None)
        .await
        .expect("cached Java sign-in (run `mcbridge auth java` first)");
    let name = account.profile().name.clone();
    let id = account.profile().id.clone();

    let config = Config {
        name: "java-online-test".into(),
        listen: "127.0.0.1:0".parse().unwrap(),
        upstream: UpstreamConfig::Address(addr.clone()),
        online_mode: online_client,
        allow_identities: vec![],
        offline: false,
    };
    // The bot plays the account's own game client; the session server is not asked about it.
    let profile = auth::java::Profile {
        id: id.clone(),
        name: name.clone(),
    };
    let has_joined: session::HasJoinedFn = Arc::new(move |_, _| {
        let profile = profile.clone();
        Box::pin(async move { Ok(profile) })
    });
    let proxy = Proxy::start_with(config, Some(Arc::new(account)), has_joined)
        .await
        .unwrap();
    let listen = proxy.local_addr();

    let (status, rtt) = Proxy::status_query(&listen.to_string()).await.unwrap();
    eprintln!(
        "status through the proxy: version {:?}, {:?}, ping {rtt:?}",
        status.version,
        status.description_plain()
    );

    let started = Instant::now();
    let stream = tokio::net::TcpStream::connect(listen).await.unwrap();
    let mut bot = Bot::new(Leg::tcp(stream, "proxy (the bot's end)"));
    let finished = match bot.login(&name, "localhost", listen.port(), protocol).await {
        Ok(f) => f,
        Err(e) => panic!("login refused, verbatim: {e}"),
    };
    eprintln!(
        "login finished in {} ms: bot speaks {:?}, client leg encrypted {}, compressed {:?}, \
         login_finished options {:?}, {} profile properties",
        started.elapsed().as_millis(),
        bot.leg.version,
        bot.leg.inbound.is_encrypted(),
        bot.leg.inbound.threshold(),
        bot.login_finished_options,
        finished.profile.properties.len(),
    );
    assert_eq!(finished.profile.name, name);
    assert_eq!(
        finished.profile.uuid.simple().to_string(),
        session::dashless(&id)
    );
    assert_eq!(bot.leg.inbound.is_encrypted(), online_client);
    assert_eq!(bot.leg.inbound.threshold(), None);

    let bot_run = tokio::spawn(bot.run());
    let connected = wait_for(Duration::from_secs(30), || {
        (proxy.snapshot().status == mccore::Status::Connected).then_some(())
    })
    .await;
    if connected.is_none() {
        bot_run.abort();
        let events = proxy.events().since(0, 1000);
        panic!(
            "play not reached; bot: {:?}; events: {events:?}",
            bot_run.await
        );
    }
    eprintln!("play after {} ms", started.elapsed().as_millis());
    tokio::time::sleep(Duration::from_secs(watch)).await;

    let s = proxy.snapshot();
    let chunks = proxy.world().loaded_chunks(&s.dimension).len();
    eprintln!(
        "after {watch} s in play: status {:?} pos known {} dim {:?} mode {:?} time {:?} health {:?} \
         players {} entities {} inventory {} chunks {} decode errors {}",
        s.status,
        s.position.is_some(),
        s.dimension,
        s.game_mode,
        s.world_time,
        s.health,
        s.players.len(),
        s.entities.len(),
        s.inventory.len(),
        chunks,
        proxy.observer().decode_errors(),
    );
    let still_connected = s.status == mccore::Status::Connected;
    bot_run.abort();
    let reset = wait_for(Duration::from_secs(5), || {
        (proxy.snapshot().status == mccore::Status::Disconnected).then_some(())
    })
    .await;
    let ends: Vec<String> = proxy
        .events()
        .since(0, 100_000)
        .into_iter()
        .filter_map(|e| match e.event {
            Event::Status { status, detail } => Some(format!("{status:?}: {detail:?}")),
            Event::Disconnected { reason } => Some(format!("disconnected by server: {reason}")),
            _ => None,
        })
        .collect();
    eprintln!("status events: {ends:#?}");
    assert!(still_connected, "session survived {watch} s in play");
    assert!(s.position.is_some(), "spawn position observed");
    assert!(s.players.iter().any(|p| p.name == name));
    assert!(chunks > 0, "chunks observed");
    assert_eq!(proxy.observer().decode_errors(), 0);
    assert!(reset.is_some(), "proxy back to disconnected");
}
