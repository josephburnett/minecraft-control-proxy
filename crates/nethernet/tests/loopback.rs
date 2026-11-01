//! Our listener <-> our dialer over HTTP signaling (non-trickle) and LAN discovery
//! signaling (trickle), on loopback.

use std::time::{Duration, Instant};

use nethernet::{Advertisement, Connection, ListenConfig, Listener, Target};

struct Logger;
impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.target().starts_with("nethernet") || m.level() <= log::Level::Warn
    }
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            eprintln!("[{:>5}] {}: {}", r.level(), r.target(), r.args());
        }
    }
    fn flush(&self) {}
}

fn init_log() {
    if std::env::var_os("MCBRIDGE_LOG").is_some() {
        let _ = log::set_logger(&Logger);
        log::set_max_level(log::LevelFilter::Debug);
    }
}

fn config(lan: bool) -> ListenConfig {
    ListenConfig {
        advertisement: Advertisement {
            motd: "mcbridge loopback".into(),
            level_name: "test".into(),
            game_mode: "Creative".into(),
            players: 0,
            max_players: 5,
            protocol_version: 2225,
            game_version: "1.26.60".into(),
        },
        lan_discovery: lan,
        ..ListenConfig::default()
    }
}

fn payload(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

async fn exchange(client: &Connection, server: &Connection) {
    // Small payloads both ways, in order.
    for i in 0..50u8 {
        client.send(&[i; 3]).await.unwrap();
    }
    for i in 0..50u8 {
        assert_eq!(server.recv().await.unwrap(), vec![i; 3]);
    }
    for i in 0..20u8 {
        server.send(&payload(100 + i as usize, i)).await.unwrap();
    }
    for i in 0..20u8 {
        assert_eq!(client.recv().await.unwrap(), payload(100 + i as usize, i));
    }
    // Multi-segment payloads (segment size 262143), interleaved with small ones, from two
    // concurrent senders: each payload must arrive whole.
    let big1 = payload(700_000, 1);
    let big2 = payload(262_143 * 2 + 1, 2);
    let (a, b) = tokio::join!(client.send(&big1), client.send(b"between"));
    a.unwrap();
    b.unwrap();
    client.send(&big2).await.unwrap();
    let mut got = vec![
        server.recv().await.unwrap(),
        server.recv().await.unwrap(),
        server.recv().await.unwrap(),
    ];
    assert_eq!(got.pop().unwrap(), big2);
    got.sort_by_key(|v| v.len());
    assert_eq!(got[0], b"between");
    assert_eq!(got[1], big1);
    // Exactly one segment, and one byte more.
    let seg = client.segment_size();
    assert_eq!(seg, 262_143);
    client.send(&payload(seg, 3)).await.unwrap();
    client.send(&payload(seg + 1, 4)).await.unwrap();
    assert_eq!(server.recv().await.unwrap(), payload(seg, 3));
    assert_eq!(server.recv().await.unwrap(), payload(seg + 1, 4));
    // Too large.
    assert!(client.send(&vec![0u8; seg * 255 + 1]).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_signaling_round_trip_and_close() {
    init_log();
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), config(false))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();

    let status = nethernet::status(addr, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(status.motd, "mcbridge loopback");
    assert_eq!(status.game_mode, "Creative");
    assert_eq!(status.max_players, 5);

    let started = Instant::now();
    let (client, server) = tokio::join!(
        Connection::connect(Target::Lan(addr), Duration::from_secs(10)),
        listener.accept()
    );
    let (client, server) = (client.unwrap(), server.unwrap());
    eprintln!(
        "HTTP-signaled loopback connection in {:?}",
        started.elapsed()
    );
    // The server proved its identity to the client and vice versa (self-signed).
    assert!(client.peer_identity().is_some());
    assert_eq!(client.peer_identity().unwrap().domain, "self");
    assert!(server.peer_identity().is_some());

    exchange(&client, &server).await;

    // Close propagates: the server's recv fails after already-queued payloads.
    client.send(b"last").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    client.close().await;
    assert!(client.send(b"x").await.is_err());
    let e = client.recv().await.unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::ConnectionAborted);
    assert_eq!(server.recv().await.unwrap(), b"last");
    let e = tokio::time::timeout(Duration::from_secs(10), server.recv())
        .await
        .expect("close did not propagate")
        .unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset, "{e}");
    assert!(server.is_closed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_close_propagates_to_client() {
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), config(false))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let (client, server) = tokio::join!(
        Connection::connect(Target::Lan(addr), Duration::from_secs(10)),
        listener.accept()
    );
    let (client, server) = (client.unwrap(), server.unwrap());
    server.send(b"bye").await.unwrap();
    server.close().await;
    assert_eq!(client.recv().await.unwrap(), b"bye");
    let e = tokio::time::timeout(Duration::from_secs(10), client.recv())
        .await
        .expect("close did not propagate")
        .unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connection_limit_refuses_offer() {
    let mut cfg = config(false);
    cfg.max_connections = 0;
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let e = Connection::connect(Target::Lan(addr), Duration::from_secs(5))
        .await
        .err()
        .expect("connection limit should refuse");
    eprintln!("refused as expected: {e}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lan_discovery_signaling_round_trip() {
    init_log();
    // A free UDP port instead of 7551, which a game or BDS on this host may hold.
    let port = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut cfg = config(true);
    cfg.network_id = Some(4242);
    cfg.discovery_port = port;
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    let discovery_addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let found = nethernet::discovery::discover_at(&[discovery_addr], Duration::from_millis(600))
        .await
        .unwrap();
    let us = found
        .iter()
        .find(|s| s.network_id == 4242)
        .expect("listener answers discovery");
    let data = us.data.clone().unwrap();
    assert_eq!(data.server_name, "mcbridge loopback");
    assert_eq!(data.game_type, 1);
    assert_eq!(data.connection_type, 4);

    let (client, server) = tokio::join!(
        Connection::connect(
            Target::LanDiscovery {
                addr: discovery_addr,
                network_id: Some(4242),
            },
            Duration::from_secs(10)
        ),
        listener.accept()
    );
    let (client, server) = (client.unwrap(), server.unwrap());
    exchange(&client, &server).await;
    client.close().await;
    assert!(
        tokio::time::timeout(Duration::from_secs(10), server.recv())
            .await
            .unwrap()
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_payload_sent_immediately_is_delivered() {
    // The client sends as soon as its channel opens, while the listener may still be inside
    // its accept grace period waiting for UnreliableDataChannel.
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), config(false))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    for _ in 0..3 {
        let client = tokio::spawn(async move {
            let c = Connection::connect(Target::Lan(addr), Duration::from_secs(10))
                .await
                .unwrap();
            c.send(b"RequestNetworkSettings").await.unwrap();
            c
        });
        let server = listener.accept().await.unwrap();
        let first = tokio::time::timeout(Duration::from_secs(5), server.recv())
            .await
            .expect("first payload lost")
            .unwrap();
        assert_eq!(first, b"RequestNetworkSettings");
        client.await.unwrap().close().await;
    }
}
