//! Integration tests against a live offline-mode server (`MCBRIDGE_JAVA=host:port`), e.g.
//! `test/compose.yml`'s Java service on 127.0.0.1:25570 (`OPS: mcbridge`). Run with
//! `cargo test -p mcbridge-java -- --ignored --nocapture`. The test bot declares protocol
//! `MCBRIDGE_JAVA_PROTOCOL` (default: the oldest bundled version, 777), which must match the
//! server's version.
//!
//! `live_online_upstream` is separate: it needs an online-mode server
//! (`MCBRIDGE_JAVA_ONLINE=host:port`) and the cached Java sign-in, and is read-only.

use crate::actions::Actions;
use crate::observe::{Dir, Observer};
use crate::relay::{self, PhaseCell};
use crate::session::{self, ClientAuth, Identity, Leg, UpstreamTarget};
use crate::testbot::Bot;
use crate::{Config, Proxy, UpstreamConfig};
use mccore::{Backend, BlockPos, Event, EventLog, Snapshot, SnapshotStore, World};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Both live tests log in as the same player, and a second login kicks the first, so they must not
/// overlap even when cargo runs tests in parallel.
static LIVE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn server() -> Option<String> {
    let s = std::env::var("MCBRIDGE_JAVA").ok();
    if s.is_none() {
        eprintln!("MCBRIDGE_JAVA not set; skipping live test");
    }
    s
}

/// Protocol the test bot declares.
fn protocol() -> i32 {
    std::env::var("MCBRIDGE_JAVA_PROTOCOL")
        .ok()
        .map(|p| p.parse().expect("MCBRIDGE_JAVA_PROTOCOL is a number"))
        .unwrap_or_else(|| crate::version::oldest().protocol())
}

async fn wait_for<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if Instant::now() > deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Ground block under the player once the chunk is in the world model.
async fn wait_ground(
    snapshot: &impl Fn() -> Snapshot,
    world: &World,
    timeout: Duration,
) -> Option<(BlockPos, mccore::BlockState)> {
    wait_for(timeout, || {
        let s = snapshot();
        let below = s.position?.block_pos().offset(0, -1, 0);
        world.block_at(&s.dimension, below).map(|b| (below, b))
    })
    .await
}

fn block_changed_at(events: &EventLog, after: u64, pos: BlockPos) -> Option<String> {
    events
        .since(after, 10_000)
        .into_iter()
        .find_map(|s| match s.event {
            Event::BlockChanged { pos: p, block } if p == pos => Some(block.to_string()),
            _ => None,
        })
}

async fn commands_and_blocks(
    run: impl AsyncFn(&str) -> mccore::CommandResult,
    snapshot: impl Fn() -> Snapshot,
    world: &World,
    events: &EventLog,
) {
    let t = Instant::now();
    let (below, ground) = wait_ground(&snapshot, world, Duration::from_secs(20))
        .await
        .expect("chunk under the player loaded");
    eprintln!(
        "ground under {:?}: {below:?} = {ground} (waited {} ms)",
        snapshot().position,
        t.elapsed().as_millis()
    );

    // 26.3 replaced `daytime` with timelines: the old form is a parse failure now.
    let r = run("time query daytime").await;
    eprintln!("time query daytime: {r:?}");
    assert_eq!(r.success, Some(false), "{r:?}");
    let r = run("time query time").await;
    eprintln!("time query time: {r:?}");
    assert_eq!(r.success, Some(true), "{r:?}");
    let n: String = r.output[0].chars().filter(char::is_ascii_digit).collect();
    let ticks: i64 = n.parse().expect("numeric reply");
    let clock = snapshot().world_time.expect("world clock observed");
    eprintln!("clock reply {ticks}, observed {clock}");
    assert!(
        (ticks - clock).abs() < 100,
        "observed clock tracks the server"
    );

    let r = run("nosuchcommand foo").await;
    eprintln!("unknown command: {r:?}");
    assert_eq!(r.success, Some(false), "{r:?}");

    let after = events.next_seq().saturating_sub(1);
    let target = if ground.name == "minecraft:stone" {
        "dirt"
    } else {
        "stone"
    };
    let r = run(&format!("setblock ~ ~-1 ~ {target}")).await;
    eprintln!("setblock: {r:?}");
    assert_eq!(r.success, Some(true), "{r:?}");
    let changed = wait_for(Duration::from_secs(5), || {
        block_changed_at(events, after, below)
    })
    .await
    .expect("BlockChanged under the player");
    assert_eq!(changed, format!("minecraft:{target}"));
    assert_eq!(
        world.block_at(&snapshot().dimension, below).unwrap().name,
        format!("minecraft:{target}")
    );
}

#[tokio::test]
#[ignore]
async fn live_dial_direct() {
    let _serial = LIVE.lock().await;
    let Some(addr) = server() else { return };
    let (host, port) = crate::resolve::resolve_address(&addr).await.unwrap();
    let started = Instant::now();

    // Bot <-> (in-memory client leg) <-> proxy session code <-> TCP <-> server.
    let (bot_io, proxy_io) = tokio::io::duplex(1 << 20);
    let (br, bw) = tokio::io::split(bot_io);
    let (pr, pw) = tokio::io::split(proxy_io);
    let mut bot = Bot::new(Leg::new(br, bw, "proxy"));
    let bot_task = tokio::spawn(async move {
        let f = bot
            .login("mcbridge", "localhost", 25565, protocol())
            .await
            .unwrap();
        (bot, f)
    });

    let mut cleg = Leg::new(pr, pw, "client");
    let intention = session::read_intention(&mut cleg).await.unwrap();
    let v = session::select_version(&mut cleg, &intention)
        .await
        .unwrap();
    eprintln!("client speaks {v:?}");
    let mut client = session::accept_client(cleg, intention, &ClientAuth::offline())
        .await
        .unwrap();
    let stream = tokio::net::TcpStream::connect((host.as_str(), port))
        .await
        .unwrap();
    let up = Leg::tcp(stream, "server");
    let target = UpstreamTarget {
        host: host.clone(),
        port,
    };
    let ready = session::dial_upstream(&mut client, up, &target, &Identity::Offline)
        .await
        .unwrap();
    let (bot, finished) = bot_task.await.unwrap();
    eprintln!(
        "login finished as {} {} in {} ms",
        finished.profile.name,
        finished.profile.uuid,
        started.elapsed().as_millis()
    );
    assert_eq!(finished.profile.name, "mcbridge");
    assert_eq!(ready.profile, finished.profile);

    let snapshot = Arc::new(SnapshotStore::new(mccore::Edition::Java));
    let world = Arc::new(World::new());
    let events = Arc::new(EventLog::new(100_000));
    let observer = Arc::new(Observer::new(
        snapshot.clone(),
        world.clone(),
        events.clone(),
    ));
    observer.set_profile(ready.profile.uuid, &ready.profile.name);
    let actions = Actions::new(observer.clone(), events.clone());
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    let phase = Arc::new(PhaseCell::default());
    actions.attach(tx, phase.clone());
    let relay = tokio::spawn(relay::run(
        client.leg,
        ready.leg,
        rx,
        observer.clone(),
        phase,
    ));
    let bot_run = tokio::spawn(bot.run());

    let connected = wait_for(Duration::from_secs(10), || {
        (snapshot.get().status == mccore::Status::Connected).then_some(())
    })
    .await;
    assert!(connected.is_some(), "reached play");
    eprintln!("play after {} ms", started.elapsed().as_millis());

    let run = async |c: &str| {
        let t = Instant::now();
        let r = actions
            .run_command(c, Duration::from_secs(3))
            .await
            .unwrap();
        eprintln!("  `{c}` took {} ms", t.elapsed().as_millis());
        r
    };
    commands_and_blocks(run, || snapshot.get(), &world, &events).await;

    let s = snapshot.get();
    eprintln!(
        "snapshot: pos {:?} dim {:?} mode {:?} time {:?} health {:?} players {:?} entities {} \
         inventory {} chunks {} decode errors {} learned {:?}",
        s.position,
        s.dimension,
        s.game_mode,
        s.world_time,
        s.health,
        s.players,
        s.entities.len(),
        s.inventory.len(),
        world.loaded_chunks(&s.dimension).len(),
        observer.decode_errors(),
        observer.learned(),
    );
    assert_eq!(observer.decode_errors(), 0);
    assert!(s.players.iter().any(|p| p.name == "mcbridge"));
    assert!(s.world_time.is_some());
    bot_run.abort();
    let end = tokio::time::timeout(Duration::from_secs(5), relay)
        .await
        .expect("relay ends when the client goes away")
        .unwrap();
    eprintln!("relay end: {end:?}");
}

#[tokio::test]
#[ignore]
async fn live_chain_through_proxy() {
    let _serial = LIVE.lock().await;
    let Some(addr) = server() else { return };
    let config = Config {
        name: "java-test".into(),
        listen: "127.0.0.1:0".parse().unwrap(),
        upstream: UpstreamConfig::Address(addr.clone()),
        online_mode: false,
        allow_identities: vec![],
        offline: true,
    };
    let proxy = Proxy::start(config, None).await.unwrap();
    let listen = proxy.local_addr();

    // Server list ping through the proxy mirrors upstream.
    let t = Instant::now();
    let (via_proxy, _) = Proxy::status_query(&listen.to_string()).await.unwrap();
    let (direct, rtt) = Proxy::status_query(&addr).await.unwrap();
    eprintln!(
        "status via proxy {:?} ({} ms), direct rtt {rtt:?}",
        via_proxy.description_plain(),
        t.elapsed().as_millis()
    );
    assert_eq!(via_proxy.version, direct.version);
    assert_eq!(via_proxy.description_plain(), direct.description_plain());

    let started = Instant::now();
    let stream = tokio::net::TcpStream::connect(listen).await.unwrap();
    let mut bot = Bot::new(Leg::tcp(stream, "proxy"));
    let f = bot
        .login("mcbridge", "localhost", listen.port(), protocol())
        .await
        .unwrap();
    eprintln!("chain login in {} ms", started.elapsed().as_millis());
    assert_eq!(f.profile.name, "mcbridge");

    // A second game client is refused while the session is active.
    let s2 = tokio::net::TcpStream::connect(listen).await.unwrap();
    let mut bot2 = Bot::new(Leg::tcp(s2, "proxy"));
    let busy = bot2
        .login("other", "localhost", listen.port(), protocol())
        .await;
    eprintln!("second client: {busy:?}");
    assert!(format!("{busy:?}").contains("busy"));

    let bot_run = tokio::spawn(bot.run());
    let events = proxy.events();
    let connected = wait_for(Duration::from_secs(10), || {
        (proxy.snapshot().status == mccore::Status::Connected).then_some(())
    })
    .await;
    assert!(connected.is_some());
    eprintln!("chain play after {} ms", started.elapsed().as_millis());

    let world = proxy.world();
    let p2 = proxy.clone();
    let run = async |c: &str| {
        let t = Instant::now();
        let r = p2.run_command(c, Duration::from_secs(3)).await.unwrap();
        eprintln!("  `{c}` took {} ms", t.elapsed().as_millis());
        r
    };
    commands_and_blocks(run, || proxy.snapshot(), &world, &events).await;

    // Chat via tellraw: the bot sees it as system chat.
    let after = events.next_seq().saturating_sub(1);
    proxy.send_chat("hello from mcbridge").await.unwrap();
    let seen = events.since(after, 1000).into_iter().any(|s| {
        matches!(&s.event, Event::Message { kind, message }
            if kind == "system" && message == "<mcbridge> hello from mcbridge")
    });
    assert!(seen, "tellraw chat echoed");

    let err = proxy
        .place_block(BlockPos::new(0, 0, 0), &mccore::BlockState::new("stone"))
        .await;
    assert!(matches!(err, Err(mccore::Error::Unsupported(_))));

    // Disconnect: the listener stays up and the snapshot resets.
    bot_run.abort();
    let reset = wait_for(Duration::from_secs(5), || {
        (proxy.snapshot().status == mccore::Status::Disconnected).then_some(())
    })
    .await;
    assert!(reset.is_some());
    assert!(proxy.snapshot().player_name.is_none());

    // And a new session works.
    let stream = tokio::net::TcpStream::connect(listen).await.unwrap();
    let mut bot = Bot::new(Leg::tcp(stream, "proxy"));
    bot.login("mcbridge", "localhost", listen.port(), protocol())
        .await
        .unwrap();
    let bot_run = tokio::spawn(bot.run());
    let again = wait_for(Duration::from_secs(10), || {
        (proxy.snapshot().status == mccore::Status::Connected).then_some(())
    })
    .await;
    assert!(again.is_some(), "second session reaches play");
    bot_run.abort();
    eprintln!("decode errors: {}", proxy.observer().decode_errors());
}

/// Prints the proxy's log to stderr for one test (`MCBRIDGE_TEST_LOG=debug`).
struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        eprintln!("[{}] {}", record.level(), record.args());
    }
    fn flush(&self) {}
}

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
async fn live_online_upstream() {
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

/// Why a watched packet did not decode (the observer only counts failures).
fn explain(v: &'static crate::version::Version, id: i32, p: &[u8]) -> String {
    use crate::packets::ids::play::clientbound as cb;
    use crate::packets::{Packet, play};
    let head = &p[..p.len().min(96)];
    let err = match id {
        cb::LOGIN => play::Login::decode_for(v, p).err().map(|e| e.to_string()),
        cb::LEVEL_CHUNK_WITH_LIGHT => match play::LevelChunkWithLight::decode_for(v, p) {
            Err(e) => Some(e.to_string()),
            Ok(c) => {
                let dt =
                    crate::packets::config::DimensionType::vanilla("minecraft:overworld").unwrap();
                crate::chunk::decode_sections(v, &c.data, &dt)
                    .err()
                    .map(|e| format!("chunk ({}, {}) sections: {e}", c.chunk_x, c.chunk_z))
            }
        },
        _ => None,
    };
    format!(
        "{} ({} bytes, starts {head:02x?})",
        err.unwrap_or_else(|| "decoded here; failure is in the observer".into()),
        p.len()
    )
}

/// Bot straight to the server (no proxy session code): every watched packet the server sends is
/// observed with the bot's version, and decode failures are counted by packet. The bot runs a
/// few commands so that chat, block, entity, inventory and time packets occur. Useful to check a
/// new version's packet layouts before its login is wired into the session.
#[tokio::test]
#[ignore]
async fn live_observe_direct() {
    let _serial = LIVE.lock().await;
    let Some(addr) = server() else { return };
    let (host, port) = crate::resolve::resolve_address(&addr).await.unwrap();
    let stream = tokio::net::TcpStream::connect((host.as_str(), port))
        .await
        .unwrap();
    let mut bot = Bot::new(Leg::tcp(stream, "server"));
    let f = bot
        .login("mcbridge", "localhost", port, protocol())
        .await
        .unwrap();
    let v = bot.leg.version;
    eprintln!("logged in as {} with {v:?}", f.profile.name);

    let snapshot = Arc::new(SnapshotStore::new(mccore::Edition::Java));
    let world = Arc::new(World::new());
    let events = Arc::new(EventLog::new(100_000));
    let observer = Observer::new(snapshot.clone(), world.clone(), events.clone());
    observer.set_profile(f.profile.uuid, &f.profile.name);

    let commands = [
        "gamemode creative",
        "time set 1000",
        "say hello",
        "setblock ~ ~-1 ~ gold_block",
        "setblock ~ ~-1 ~ stone",
        "fill ~1 ~-1 ~1 ~3 ~-1 ~3 gold_block",
        "fill ~1 ~-1 ~1 ~3 ~-1 ~3 dirt",
        "summon minecraft:pig ~2 ~ ~2",
        "give @s minecraft:diamond_sword[minecraft:damage=5] 1",
        "give @s minecraft:oak_planks 32",
        "item replace entity @s hotbar.1 with minecraft:stone 5",
        "title @s title {\"text\":\"hi\"}",
        "kill @e[type=minecraft:pig]",
        "nosuchcommand",
    ];
    let mut ok: std::collections::BTreeMap<String, u64> = Default::default();
    let mut failed: std::collections::BTreeMap<String, u64> = Default::default();
    let mut next_cmd = 0;
    let mut play_since: Option<Instant> = None;
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        let (phase, p) = match bot.next().await {
            Ok(x) => x,
            Err(e) => panic!("bot: {e}"),
        };
        let id = bot.leg.version.internal_id(
            crate::packets::Space::new(phase, Dir::Clientbound),
            crate::packets::packet_id(&p).unwrap_or(-1),
        );
        if Observer::watches(Dir::Clientbound, phase, id) {
            let name = crate::packets::packet_name(phase, Dir::Clientbound, id)
                .unwrap_or("?")
                .to_string();
            let before = observer.decode_errors();
            observer.observe(v, Dir::Clientbound, phase, &p);
            if observer.decode_errors() > before {
                if !failed.contains_key(&name) {
                    eprintln!("{name}: {}", explain(v, id, &p));
                }
                if let Ok(dir) = std::env::var("MCBRIDGE_JAVA_DUMP") {
                    let n = failed.get(&name).copied().unwrap_or(0);
                    let file = format!("{dir}/{}-{n}.bin", name.replace(':', "_"));
                    std::fs::write(file, &p).unwrap();
                }
                *failed.entry(name).or_default() += 1;
            } else {
                *ok.entry(name).or_default() += 1;
            }
        }
        if bot.leg.phase == crate::session::Phase::Play && bot.position.is_some() {
            let since = *play_since.get_or_insert_with(Instant::now);
            // One command every 500 ms after 2 s in play; stop 3 s after the last one.
            let due = Duration::from_millis(2000 + 500 * next_cmd as u64);
            if next_cmd < commands.len() && since.elapsed() >= due {
                let cmd = crate::packets::play::ChatCommand {
                    command: commands[next_cmd].into(),
                };
                bot.leg.send_packet(&cmd).await.unwrap();
                next_cmd += 1;
            }
            if next_cmd == commands.len() && since.elapsed() >= due + Duration::from_secs(3) {
                break;
            }
        }
    }
    let s = snapshot.get();
    eprintln!(
        "{v:?}: status {:?} pos {:?} mode {:?} time {:?} health {:?} players {} entities {} \
         inventory {:?} chunks {}",
        s.status,
        s.position,
        s.game_mode,
        s.world_time,
        s.health,
        s.players.len(),
        s.entities.len(),
        s.inventory,
        world.loaded_chunks(&s.dimension).len(),
    );
    let messages: Vec<String> = events
        .since(0, 100_000)
        .into_iter()
        .filter_map(|e| match e.event {
            mccore::Event::Message { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    eprintln!("messages: {messages:?}");
    let blocks: std::collections::BTreeSet<String> = events
        .since(0, 100_000)
        .into_iter()
        .filter_map(|e| match e.event {
            mccore::Event::BlockChanged { block, .. } => Some(block.to_string()),
            _ => None,
        })
        .collect();
    let kinds: std::collections::BTreeSet<String> =
        s.entities.iter().map(|e| e.kind.clone()).collect();
    eprintln!("block changes: {blocks:?}");
    eprintln!("entity kinds: {kinds:?}");
    assert!(blocks.contains("minecraft:gold_block"), "block ids resolve");
    eprintln!("decoded: {ok:?}");
    eprintln!("FAILED: {failed:?}");
    assert_eq!(next_cmd, commands.len(), "every command sent");
    assert!(failed.is_empty(), "decode failures in {v:?}: {failed:?}");
}
