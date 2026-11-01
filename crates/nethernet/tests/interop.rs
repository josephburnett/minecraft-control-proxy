//! Interop with a real Bedrock Dedicated Server (`test/compose.yml`). Ignored by default:
//!
//! ```text
//! MCBRIDGE_BDS=127.0.0.1:19140 cargo test -p mcbridge-nethernet --test interop -- --ignored --nocapture
//! ```
//!
//! `MCBRIDGE_BDS` is the server's signaling address (HTTP, TCP). `MCBRIDGE_BDS_LAN` (default
//! `127.0.0.1:7551`) is its LAN discovery endpoint, used for the discovery-signaled test.

use std::time::{Duration, Instant};

use nethernet::{Connection, Target};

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
    let _ = log::set_logger(&Logger);
    let level = match std::env::var("MCBRIDGE_LOG").as_deref() {
        Ok("trace") => log::LevelFilter::Trace,
        Ok("info") => log::LevelFilter::Info,
        _ => log::LevelFilter::Debug,
    };
    log::set_max_level(level);
}

/// RequestNetworkSettings (id 193) for protocol `proto`, as one uncompressed batch. NetherNet
/// has no 0xFE batch header: the payload is the batch itself.
fn request_network_settings(proto: i32) -> Vec<u8> {
    let mut pk = vec![0xc1, 0x01];
    pk.extend(proto.to_be_bytes());
    let mut batch = vec![pk.len() as u8];
    batch.extend(pk);
    batch
}

async fn exercise(conn: &Connection, started: Instant) {
    eprintln!(
        "established in {:?}: peer {:?}, segment size {}, identity {:?}",
        started.elapsed(),
        conn.peer_addr(),
        conn.segment_size(),
        conn.peer_identity().map(|i| i.domain.clone())
    );
    let t = Instant::now();
    conn.send(&request_network_settings(2225)).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(5), conn.recv()).await {
        Ok(Ok(reply)) => eprintln!(
            "reply after {:?}: {} bytes: {:02x?}",
            t.elapsed(),
            reply.len(),
            &reply[..reply.len().min(32)]
        ),
        Ok(Err(e)) => eprintln!("connection ended after {:?}: {e}", t.elapsed()),
        Err(_) => eprintln!("no reply within 5 s"),
    }
    tokio::time::sleep(Duration::from_millis(2500)).await;
    eprintln!("latency (ICE RTT): {:?}", conn.latency());
    conn.close().await;
}

#[tokio::test]
#[ignore]
async fn dial_bds_http() {
    init_log();
    let Ok(addr) = std::env::var("MCBRIDGE_BDS") else {
        eprintln!("MCBRIDGE_BDS not set");
        return;
    };
    let addr = addr.parse().expect("MCBRIDGE_BDS is ip:port");
    let t = Instant::now();
    match nethernet::status(addr, Duration::from_secs(3)).await {
        Ok(s) => eprintln!("status in {:?}: {s:?}", t.elapsed()),
        Err(e) => {
            eprintln!("status failed: {e}");
            panic!("BDS HTTP signaling endpoint not reachable at {addr}");
        }
    }
    let started = Instant::now();
    let conn = Connection::connect(Target::Lan(addr), Duration::from_secs(15))
        .await
        .expect("dial BDS over HTTP signaling");
    exercise(&conn, started).await;
}

#[tokio::test]
#[ignore]
async fn dial_bds_lan_discovery() {
    init_log();
    let addr = std::env::var("MCBRIDGE_BDS_LAN").unwrap_or_else(|_| "127.0.0.1:7551".into());
    let addr = addr.parse().expect("MCBRIDGE_BDS_LAN is ip:port");
    let t = Instant::now();
    let found = nethernet::discovery::discover_at(&[addr], Duration::from_millis(800))
        .await
        .unwrap();
    eprintln!("discovery in {:?}: {found:?}", t.elapsed());
    let started = Instant::now();
    let conn = Connection::connect(
        Target::LanDiscovery {
            addr,
            network_id: found.first().map(|s| s.network_id),
        },
        Duration::from_secs(15),
    )
    .await
    .expect("dial BDS over LAN discovery signaling");
    exercise(&conn, started).await;
}
