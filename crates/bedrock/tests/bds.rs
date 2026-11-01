//! Integration with the offline BDS from `test/compose.yml`. Ignored by default:
//!
//! ```text
//! MCBRIDGE_BDS=127.0.0.1:19140 cargo test -p mcbridge-bedrock --test bds -- --ignored --nocapture
//! ```
//!
//! `MCBRIDGE_BDS` is the server's address. The proxy tries HTTP signaling there and falls back to
//! LAN discovery signaling on UDP 7551 of the same host (what BDS 1.26.61 answers).
//! `MCBRIDGE_PROXY_LISTEN` (default `127.0.0.1:19150`) is where the chain test's proxy listens.

#![recursion_limit = "256"]

use bedrock::codec::Writer;
use bedrock::jwt::KeyPair;
use bedrock::login::{self, IdentityData, UpstreamAuth};
use bedrock::observe::{Direction, Shared, is_watched};
use bedrock::packets::{self, ids, play_status};
use bedrock::proxy::{Proxy, connect_address};
use bedrock::session::{self, ClientLogin, Leg};
use mccore::Backend;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

struct Logger;
impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= log::Level::Info
            || (m.target().starts_with("bedrock") && m.level() <= log::Level::Debug)
    }
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            eprintln!("[{:>5}] {}: {}", r.level(), r.target(), r.args());
        }
    }
    fn flush(&self) {}
}

fn init() -> Option<SocketAddr> {
    let _ = log::set_logger(&Logger);
    log::set_max_level(log::LevelFilter::Debug);
    match std::env::var("MCBRIDGE_BDS") {
        Ok(a) => Some(a.parse().expect("MCBRIDGE_BDS is ip:port")),
        Err(_) => {
            eprintln!("MCBRIDGE_BDS not set; skipping");
            None
        }
    }
}

fn game_client(name: &str) -> (KeyPair, ClientLogin) {
    let key = KeyPair::generate();
    let identity = IdentityData {
        identity: uuid::Uuid::new_v4().to_string(),
        display_name: name.into(),
        ..Default::default()
    };
    // gophertunnel `defaultClientData` (dial.go): BDS rejects a client data JWT that lacks
    // these ("Connection Request invalid. readNoHeader failed!").
    let b64 = |b: &[u8]| {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(b)
    };
    let mut cd = serde_json::json!({
        "AnimatedImageData": [], "ArmSize": "", "CapeData": "", "CapeId": "",
        "CapeImageHeight": 0, "CapeImageWidth": 0, "CapeOnClassicSkin": false,
        "ClientEditorConnectionIntent": 0, "ClientIsEditorCapable": false,
        "ClientRandomId": 3360026343710664664i64, "CompatibleWithClientSideChunkGen": false,
        "CurrentInputMode": 2, "DefaultInputMode": 2,
        "DeviceId": uuid::Uuid::new_v4().simple().to_string(), "DeviceModel": "", "DeviceOS": 1,
        "FilterProfanity": false, "GameVersion": bedrock::protocol::GAME_VERSION,
        "GraphicsMode": 0, "GuiScale": 0, "IsPartyLeader": false, "LanguageCode": "en_GB",
        "MaxViewDistance": 0, "MemoryTier": 0, "OverrideSkin": false, "PartyId": "",
        "PersonaPieces": [], "PersonaSkin": false, "PieceTintColors": [],
        "PlatformOfflineId": "", "PlatformOnlineId": "", "PlatformType": 0,
        "PlayFabId": "d8b6ca06866a0e1c", "PremiumSkin": false, "ProfileHash": "",
        "SelfSignedId": uuid::Uuid::new_v4().to_string(), "ServerAddress": "",
        "SkinAnimationData": "", "SkinColor": "",
        "SkinGeometryDataEngineVersion": b64(b"0.0.0"),
        "SkinId": uuid::Uuid::new_v4().to_string(), "SkinImageHeight": 32, "SkinImageWidth": 64,
        "ThirdPartyName": name, "TrustedSkin": false, "UIProfile": 0
    });
    let m = cd.as_object_mut().unwrap();
    m.insert(
        "SkinData".into(),
        b64(&[0u8, 0, 0, 255].repeat(32 * 64)).into(),
    );
    m.insert(
        "SkinGeometryData".into(),
        b64(include_bytes!("data/skin_geometry.json")).into(),
    );
    m.insert(
        "SkinResourcePatch".into(),
        b64(include_bytes!("data/skin_resource_patch.json")).into(),
    );
    let bytes = login::encode_offline_request(&key, &identity, cd.as_object().unwrap(), false);
    let parsed = login::parse_request(&bytes).unwrap();
    (
        key,
        ClientLogin {
            parsed,
            protocol: bedrock::protocol::PROTOCOL_VERSION,
            identity,
            verified: false,
        },
    )
}

fn raw(id: u32, body: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    w.varu32(id);
    body(&mut w);
    w.into_inner()
}

/// The client side of the spawn sequence (gophertunnel conn.go): answers resource packs,
/// requests a chunk radius after ItemRegistry and confirms the spawn. Observes everything into
/// `shared`. Returns once StartGame, PlayerSpawn and a LevelChunk were seen.
async fn spawn<T: bedrock::transport::Transport>(leg: &mut Leg<T>, shared: &Shared) {
    let (mut start_game, mut spawned, mut chunk) = (false, false, false);
    let mut runtime_id = 0u64;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !(start_game && spawned && chunk) {
        let batch = tokio::time::timeout_at(deadline, leg.recv_batch())
            .await
            .expect("spawn sequence in time")
            .expect("receive");
        for pk in batch.iter() {
            let (id, _) = bedrock::batch::peek_id(pk).unwrap();
            if is_watched(Direction::ServerToClient, id) {
                shared.observe(Direction::ServerToClient, id, pk);
            }
            match id {
                ids::RESOURCE_PACKS_INFO => {
                    leg.send_raw(&[raw(ids::RESOURCE_PACK_CLIENT_RESPONSE, |w| {
                        w.varu32(2);
                        w.string("downloadingfinished");
                    })])
                    .await
                    .unwrap();
                }
                ids::RESOURCE_PACK_STACK => {
                    leg.send_raw(&[raw(ids::RESOURCE_PACK_CLIENT_RESPONSE, |w| {
                        w.varu32(3);
                        w.string("resourcepackstackfinished");
                    })])
                    .await
                    .unwrap();
                }
                ids::START_GAME => {
                    let (_, body) = packets::split_header(pk).unwrap();
                    let sg = <packets::StartGame as packets::Packet>::decode(body)
                        .expect("StartGame decodes strictly");
                    runtime_id = sg.entity_runtime_id;
                    eprintln!(
                        "StartGame: level {:?}, rid {}, hashes {}",
                        sg.world_name, sg.entity_runtime_id, sg.use_block_network_id_hashes
                    );
                    start_game = true;
                }
                ids::ITEM_REGISTRY => {
                    leg.send_raw(&[raw(ids::REQUEST_CHUNK_RADIUS, |w| {
                        w.vari32(4);
                        w.u8(4);
                    })])
                    .await
                    .unwrap();
                }
                ids::PLAY_STATUS => {
                    let s: packets::PlayStatus = packets::decode_packet(pk).unwrap();
                    if s.status == play_status::PLAYER_SPAWN {
                        leg.send(&packets::SetLocalPlayerAsInitialised {
                            entity_runtime_id: runtime_id,
                        })
                        .await
                        .unwrap();
                        spawned = true;
                    }
                }
                ids::LEVEL_CHUNK => {
                    chunk = true;
                    // Request mode: ask for the column's sub chunks like the game does.
                    let lc: packets::LevelChunk = packets::decode_packet(pk).unwrap();
                    if lc.request_mode() {
                        leg.send(&packets::SubChunkRequest {
                            dimension: lc.dimension,
                            offsets: (-4i8..20).map(|y| [0, y, 0]).collect(),
                            position: [lc.chunk_x, 0, lc.chunk_z],
                        })
                        .await
                        .unwrap();
                    }
                }
                ids::DISCONNECT => {
                    let d: packets::Disconnect = packets::decode_packet(pk).unwrap();
                    panic!("disconnected: {d:?}");
                }
                _ => {}
            }
        }
    }
}

#[tokio::test]
#[ignore]
async fn dial_bds_offline_login_spawn_and_command() {
    let Some(addr) = init() else { return };
    let key = KeyPair::generate();
    let identity = nethernet::Identity::self_signed(
        key.signing.clone(),
        bedrock::proxy::OFFLINE_IDENTITY_DOMAIN,
    )
    .unwrap();
    let conn = connect_address(
        nethernet::Target::Lan(addr),
        nethernet::ConnectOptions {
            timeout: Duration::from_secs(15),
            identity: Some(identity),
            ..Default::default()
        },
    )
    .await
    .expect("NetherNet connection to BDS");
    let mut leg = Leg::new(Arc::new(conn), "upstream");
    let (_, client) = game_client("mcbridge");
    let auth = UpstreamAuth::Offline {
        identity: IdentityData {
            xuid: String::new(),
            ..client.identity.clone()
        },
        legacy: false,
    };
    let info = match session::dial_upstream(&mut leg, &client, &key, &auth, &addr.to_string()).await
    {
        Ok(i) => i,
        Err(e) => {
            for pk in &leg.pending {
                eprintln!("deferred: {pk:02x?} {:?}", String::from_utf8_lossy(pk));
            }
            panic!("upstream login: {e}");
        }
    };
    eprintln!("logged in: {info:?}, {} deferred", leg.pending.len());
    assert!(
        !info.encrypted,
        "NetherNet runs without Minecraft encryption"
    );
    let shared = Shared::new();
    for pk in leg.pending.drain(..).collect::<Vec<_>>() {
        let (id, _) = bedrock::batch::peek_id(&pk).unwrap();
        assert_eq!(id, ids::RESOURCE_PACKS_INFO, "only RPI may come early");
        leg.send_raw(&[raw(ids::RESOURCE_PACK_CLIENT_RESPONSE, |w| {
            w.varu32(2);
            w.string("downloadingfinished");
        })])
        .await
        .unwrap();
    }
    leg.send(&packets::ClientCacheStatus { enabled: false })
        .await
        .unwrap();
    spawn(&mut leg, &shared).await;
    let snap = shared.full_snapshot();
    eprintln!(
        "snapshot: pos {:?} dim {:?} mode {:?}, chunks {:?}",
        snap.position,
        snap.dimension,
        snap.game_mode,
        shared.world.loaded_chunks(&snap.dimension).len()
    );
    assert!(snap.position.is_some());
    assert_eq!(
        shared
            .stats
            .decode_errors
            .load(std::sync::atomic::Ordering::Relaxed),
        0,
        "every watched packet from BDS decodes"
    );

    // A command with the default conventions, answered by CommandOutput.
    let req = shared.build_command_request("time query daytime").unwrap();
    leg.send(&req).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let batch = tokio::time::timeout_at(deadline, leg.recv_batch())
            .await
            .expect("CommandOutput in time")
            .unwrap();
        for pk in batch.iter() {
            let (id, _) = bedrock::batch::peek_id(pk).unwrap();
            if is_watched(Direction::ServerToClient, id) {
                shared.observe(Direction::ServerToClient, id, pk);
            }
        }
        let out = batch
            .iter()
            .find_map(|pk| packets::decode_packet::<packets::CommandOutput>(pk).ok());
        if let Some(out) = out {
            eprintln!("CommandOutput: {out:?}");
            assert_eq!(
                out.origin.uuid, req.origin.uuid,
                "server echoes the origin UUID"
            );
            assert!(out.success_count > 0);
            assert!(
                out.messages
                    .iter()
                    .any(|m| m.parameters.iter().any(|p| p.parse::<i64>().is_ok())),
                "daytime value in the output"
            );
            break;
        }
    }
    let r = shared.run_command("x", Duration::from_millis(1)).await;
    assert!(
        r.is_err(),
        "not connected: the dialer test has no injection channel"
    );
    let dim = shared.full_snapshot().dimension;
    let chunks = shared.world.loaded_chunks(&dim);
    eprintln!("{} chunks with sections", chunks.len());
    assert!(!chunks.is_empty(), "SubChunk responses filled the world");
    let feet = shared.full_snapshot().position.unwrap().block_pos();
    eprintln!(
        "block below the player at {:?}: {:?}",
        feet.offset(0, -1, 0),
        shared.world.block_at(&dim, feet.offset(0, -1, 0))
    );
    assert_eq!(
        shared
            .stats
            .decode_errors
            .load(std::sync::atomic::Ordering::Relaxed),
        0,
        "every watched packet from BDS decodes"
    );
    leg.transport.close().await;
}

#[tokio::test]
#[ignore]
async fn chain_dialer_proxy_bds() {
    let Some(addr) = init() else { return };
    let listen: SocketAddr = std::env::var("MCBRIDGE_PROXY_LISTEN")
        .unwrap_or_else(|_| "127.0.0.1:19150".into())
        .parse()
        .unwrap();
    let proxy = Proxy::start_with(
        bedrock::Config {
            name: "test".into(),
            listen,
            upstream: bedrock::UpstreamConfig::Address(addr.to_string()),
            allow_identities: vec![],
            offline: true,
        },
        None,
        bedrock::proxy::ProxyOptions::default(),
    )
    .await
    .expect("proxy starts");
    // Like a real client, prove the Login key on the transport.
    let (key, client) = game_client("chain");
    let identity = nethernet::Identity::self_signed(
        key.signing.clone(),
        bedrock::proxy::OFFLINE_IDENTITY_DOMAIN,
    )
    .unwrap();
    let conn = connect_address(
        nethernet::Target::Lan(listen),
        nethernet::ConnectOptions {
            timeout: Duration::from_secs(15),
            identity: Some(identity),
            ..Default::default()
        },
    )
    .await
    .expect("NetherNet connection to the proxy");
    let mut leg = Leg::new(Arc::new(conn), "proxy");
    let auth = UpstreamAuth::Offline {
        identity: client.identity.clone(),
        legacy: false,
    };
    session::dial_upstream(&mut leg, &client, &key, &auth, &listen.to_string())
        .await
        .expect("login through the proxy");
    leg.send(&packets::ClientCacheStatus { enabled: false })
        .await
        .unwrap();
    let local = Shared::new();
    spawn(&mut leg, &local).await;
    assert_eq!(proxy.snapshot().status, mccore::Status::Connected);

    // Keep reading as a real client would while the proxy runs a command as the player.
    let reader = tokio::spawn(async move {
        loop {
            if leg.recv_batch().await.is_err() {
                break;
            }
        }
    });
    let r = proxy
        .run_command("time query daytime", Duration::from_secs(10))
        .await
        .expect("command through the proxy");
    eprintln!("{r:?}");
    assert_eq!(r.success, Some(true));
    assert!(!r.output.is_empty());
    let snap = proxy.snapshot();
    assert!(snap.position.is_some());
    assert!(!proxy.world().loaded_chunks(&snap.dimension).is_empty());
    reader.abort();
}
