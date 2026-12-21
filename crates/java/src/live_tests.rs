//! Integration tests against a live offline-mode server (`MCBRIDGE_JAVA=host:port`), e.g.
//! `test/compose.yml`'s Java service on 127.0.0.1:25570 (`OPS: mcbridge`). Run with
//! `cargo test -p mcbridge-java -- --ignored --nocapture`. The test bot declares protocol
//! `MCBRIDGE_JAVA_PROTOCOL` (default: the oldest bundled version, 777), which must match the
//! server's version.
//!
//! The test against an online-mode server is in [`crate::online_tests`], outside this module, so
//! the `live_` name filter never selects it.

use crate::actions::Actions;
use crate::observe::{Dir, Observer};
use crate::relay::{self, PhaseCell};
use crate::session::{self, ClientAuth, Identity, Leg, UpstreamTarget};
use crate::testbot::Bot;
use crate::{Config, Proxy};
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

pub(crate) async fn wait_for<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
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

/// Items with enchantments, `tooltip_display` (whose layout changed in 26.4.1) and custom data
/// reach the inventory.
async fn enchanted_inventory(
    run: impl AsyncFn(&str) -> mccore::CommandResult,
    snapshot: impl Fn() -> Snapshot,
) {
    let tooltip = if protocol() >= 779 {
        "tooltip_display={split_lines:true,hidden_components:[\"minecraft:unbreakable\"]}"
    } else {
        "tooltip_display={hidden_components:[\"minecraft:unbreakable\"]}"
    };
    let enchants = "enchantments={\"minecraft:sharpness\":5,\"minecraft:looting\":3,\
                    \"minecraft:unbreaking\":3,\"minecraft:mending\":1}";
    for c in [
        "clear @s".to_string(),
        format!("item replace entity @s hotbar.0 with minecraft:diamond_sword[{enchants},{tooltip},unbreakable={{}},custom_data={{a:1b}}] 1"),
        "item replace entity @s armor.head with minecraft:diamond_helmet[enchantments={\"minecraft:protection\":4}] 1".into(),
        "give @s minecraft:golden_carrot 64".into(),
    ] {
        let r = run(&c).await;
        eprintln!("{c}: {r:?}");
        assert_eq!(r.success, Some(true), "{r:?}");
    }
    let want = [
        (5, "minecraft:diamond_helmet", 1),
        (36, "minecraft:diamond_sword", 1),
        (37, "minecraft:golden_carrot", 64),
    ];
    let got = wait_for(Duration::from_secs(5), || {
        let inv: Vec<(u32, String, u32)> = snapshot()
            .inventory
            .into_iter()
            .map(|i| (i.slot, i.item, i.count))
            .collect();
        let ok = want
            .iter()
            .all(|(s, n, c)| inv.iter().any(|(s2, n2, c2)| s == s2 && n == n2 && c == c2));
        ok.then_some(inv)
    })
    .await;
    eprintln!("inventory: {got:?}");
    assert!(got.is_some(), "inventory {:?}", snapshot().inventory);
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

    let snapshot = Arc::new(SnapshotStore::new());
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
    commands_and_blocks(&run, || snapshot.get(), &world, &events).await;
    enchanted_inventory(&run, || snapshot.get()).await;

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
        upstream: addr.clone(),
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

/// The structure tools end to end through the proxy: `build` a small hut beside the player
/// (quietly: the game client must not see its feedback, while an ordinary `run_commands` line
/// still reaches it), `structure_save` it, `structure_paste` it rotated 90 degrees elsewhere,
/// and check the pasted blocks and their rotated states in the world model. Also one
/// `heightmap` over the site.
#[tokio::test]
#[ignore]
async fn live_structures_through_proxy() {
    use mccore::tools::Tools;
    use serde_json::json;
    let _serial = LIVE.lock().await;
    let Some(addr) = server() else { return };
    let config = Config {
        name: "java-test".into(),
        listen: "127.0.0.1:0".parse().unwrap(),
        upstream: addr.clone(),
        online_mode: false,
        allow_identities: vec![],
        offline: true,
    };
    let proxy = Proxy::start(config, None).await.unwrap();
    let listen = proxy.local_addr();
    let stream = tokio::net::TcpStream::connect(listen).await.unwrap();
    let mut bot = Bot::new(Leg::tcp(stream, "proxy"));
    bot.login("mcbridge", "localhost", listen.port(), protocol())
        .await
        .unwrap();
    // The bot records the translation key (or text) of every system_chat it receives.
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let seen2 = seen.clone();
    let bot_run = tokio::spawn(async move {
        use crate::packets::Packet;
        loop {
            let Ok((phase, p)) = bot.next().await else {
                return;
            };
            let v = bot.leg.version;
            let id = v.internal_id(
                crate::packets::Space::new(phase, Dir::Clientbound),
                crate::packets::packet_id(&p).unwrap_or(-1),
            );
            if phase == crate::session::Phase::Play
                && id == crate::packets::ids::play::clientbound::SYSTEM_CHAT
                && let Ok(c) = crate::packets::play::SystemChat::decode_for(v, &p)
            {
                let k = crate::observe::text_key(&c.content.0)
                    .unwrap_or_else(|| c.content.plain_in(v.lang()));
                seen2.lock().unwrap().push(k);
            }
        }
    });
    let connected = wait_for(Duration::from_secs(10), || {
        (proxy.snapshot().status == mccore::Status::Connected).then_some(())
    })
    .await;
    assert!(connected.is_some());
    let world = proxy.world();
    let (below, _) = wait_ground(&|| proxy.snapshot(), &world, Duration::from_secs(20))
        .await
        .expect("chunk under the player loaded");
    let dir = std::env::temp_dir().join(format!("mcbridge-live-structures-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tools = Tools::new(vec![proxy.clone() as Arc<dyn Backend>]).with_structures_dir(&dir);
    let call = async |name: &str, args: serde_json::Value| {
        let t = Instant::now();
        let r = tools.call(name, args).await;
        eprintln!("{name}: {} ms", t.elapsed().as_millis());
        r.unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    let pos = |x: i32, y: i32, z: i32| json!({"x": x, "y": y, "z": z});

    // The hut: 4x3 floor at the ground level 3 blocks east of the player, a door on the north
    // edge, a furnace facing north, east-facing stairs, a torch, a fence, glass on top.
    let (gx, gy, gz) = (below.x + 3, below.y, below.z + 3);
    let at = |dx: i32, dy: i32, dz: i32| pos(gx + dx, gy + dy, gz + dz);
    let b = |dx, dy, dz, block: &str| json!({"pos": at(dx, dy, dz), "block": block});
    // Clear the site (vanilla reports "No blocks were filled" as a failure when it is clear).
    call(
        "build",
        json!({"shapes": [{"shape": "box", "from": at(0, 0, 0), "to": at(3, 3, 2), "block": "air"}]}),
    )
    .await;
    let shapes = json!([
        {"shape": "box", "from": at(0, 0, 0), "to": at(3, 0, 2), "block": "stone"},
        {"shape": "blocks", "blocks": [
            b(0, 1, 2, "furnace[facing=north]"),
            b(3, 1, 2, "oak_stairs[facing=east,half=bottom,shape=straight]"),
            b(2, 1, 2, "torch"),
            b(1, 1, 0, "oak_door[facing=north,half=lower,hinge=left]"),
            b(1, 2, 0, "oak_door[facing=north,half=upper,hinge=left]"),
            b(3, 1, 0, "oak_fence"),
            b(0, 2, 2, "glass"),
        ]}
    ]);
    let before = seen.lock().unwrap().len();
    let v = call("build", json!({"shapes": shapes, "verify": true})).await;
    eprintln!("build: {}", v);
    assert_eq!(v["failed"], 0, "{v}");
    assert_eq!(v["verify"]["mismatched"], 0, "{v}");
    let ran = v["commands_run"].as_u64().unwrap() as usize;
    assert_eq!(
        v["feedback_withheld"].as_u64().unwrap() as usize,
        ran,
        "{v}"
    );
    // An ordinary command's feedback still reaches the client.
    let r = call(
        "run_commands",
        json!({"commands": [format!("setblock {} {} {} gold_block", gx + 3, gy + 3, gz + 2)]}),
    )
    .await;
    assert_eq!(r["results"][0]["success"], true, "{r}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let got: Vec<String> = seen.lock().unwrap()[before..].to_vec();
    eprintln!("client saw: {got:?}");
    assert_eq!(
        got.iter()
            .filter(|k| k.starts_with("commands.fill") || k.starts_with("commands.setblock"))
            .count(),
        1,
        "only the non-quiet setblock line reached the client: {got:?}"
    );

    // Save, list, and paste rotated 90 degrees 12 blocks further east.
    let v = call(
        "structure_save",
        json!({"name": "live hut", "from": at(0, 0, 0), "to": at(3, 2, 2), "overwrite": true}),
    )
    .await;
    eprintln!("save: {v}");
    assert_eq!(v["size"], json!([4, 3, 3]));
    assert_eq!(v["blocks"], 12 + 7);
    assert!(v["data_version"].as_i64().unwrap() > 0);
    let v = call("structure_list", json!({})).await;
    assert_eq!(v["structures"][0]["name"], "live hut");

    let (px, py, pz) = (gx + 12, gy, gz);
    let args =
        json!({"name": "live hut", "position": pos(px, py, pz), "rotate": 90, "verify": true});
    let mut dry = args.clone();
    dry["dry_run"] = json!(true);
    let v = call("structure_paste", dry).await;
    eprintln!("paste plan: {}", v["commands"]);
    assert_eq!(v["to"], pos(px + 2, py + 2, pz + 3));
    // Clear the target first so earlier runs do not matter.
    call(
        "build",
        json!({"shapes": [{"shape": "box", "from": pos(px, py, pz), "to": pos(px + 2, py + 3, pz + 3), "block": "air"}]}),
    )
    .await;
    let before = seen.lock().unwrap().len();
    let v = call("structure_paste", args).await;
    eprintln!("paste: {v}");
    assert_eq!(v["failed"], 0, "{v}");
    assert_eq!(v["verify"]["mismatched"], 0, "{v}");
    assert_eq!(v["verify"]["unknown"], 0, "{v}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let leaked: Vec<String> = seen.lock().unwrap()[before..].to_vec();
    assert!(
        leaked.is_empty(),
        "paste feedback reached the client: {leaked:?}"
    );

    // Rotating 90 clockwise maps (dx, dz) in a 4x3 footprint to (2 - dz, dx).
    let d = proxy.snapshot().dimension;
    let get = |dx: i32, dy: i32, dz: i32| {
        world
            .block_at(&d, BlockPos::new(px + 2 - dz, py + dy, pz + dx))
            .unwrap_or_else(|| panic!("loaded at {dx} {dy} {dz}"))
    };
    let furnace = get(0, 1, 2);
    assert_eq!(furnace.name, "minecraft:furnace");
    assert_eq!(furnace.properties["facing"], "east");
    let stairs = get(3, 1, 2);
    assert_eq!(stairs.properties["facing"], "south");
    let lower = get(1, 1, 0);
    let upper = get(1, 2, 0);
    assert_eq!(lower.name, "minecraft:oak_door", "{lower}");
    assert_eq!(lower.properties["facing"], "east");
    assert_eq!(lower.properties["half"], "lower");
    assert_eq!(upper.properties["half"], "upper");
    assert_eq!(get(2, 1, 2).name, "minecraft:torch");
    let fence = get(3, 1, 0);
    assert_eq!(fence.name, "minecraft:oak_fence");
    assert_eq!(get(0, 2, 2).name, "minecraft:glass");
    assert_eq!(get(2, 0, 1).name, "minecraft:stone");

    // One heightmap over both sites.
    let v = call(
        "blocks",
        json!({"query": "heightmap", "from": {"x": gx, "z": gz}, "to": {"x": px + 3, "z": pz + 3}}),
    )
    .await;
    eprintln!("heightmap: {}", v["rows"]);
    assert_eq!(v["unloaded"], 0, "{v}");
    assert!(v["max"].as_i64().unwrap() >= (gy + 2) as i64, "{v}");
    let _ = std::fs::remove_dir_all(&dir);
    bot_run.abort();
}

/// Prints the proxy's log to stderr for one test (`MCBRIDGE_TEST_LOG=debug`).
pub(crate) struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        eprintln!("[{}] {}", record.level(), record.args());
    }
    fn flush(&self) {}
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

    let snapshot = Arc::new(SnapshotStore::new());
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
