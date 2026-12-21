//! Interop tests of the 779 login against real 26.4.1 servers. Both are `#[ignore]`d and skip
//! unless their environment variable names a server:
//!
//! - `MCBRIDGE_JAVA_KEX_ONLINE=host:port`: an online-mode server. Logs in with the cached
//!   Java account in `MCBRIDGE_AUTH_DIR` (default: the repository's `.auth`), which is only
//!   used for the session server `join`; its access token is never printed.
//! - `MCBRIDGE_JAVA_KEX_OFFLINE=host:port`: an offline-mode server.
//!
//! `docs/JAVA-LOGIN-779.md` has the docker commands. Run with
//! `cargo test -p mcbridge-java kex::live -- --ignored --nocapture`.

use super::*;
use crate::codec::{VarIntPeek, peek_varint};
use crate::frame;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use uuid::Uuid;

const PROTOCOL: i32 = 779;
const STEP: Duration = Duration::from_secs(20);

/// A client connection with the 779 transport switches under the test's control.
struct Conn {
    stream: TcpStream,
    buf: Vec<u8>,
    streams: Option<Streams>,
    threshold: Option<usize>,
}

impl Conn {
    async fn connect(addr: &str) -> Conn {
        let stream = tokio::time::timeout(STEP, TcpStream::connect(addr))
            .await
            .expect("connect timed out")
            .expect("connect");
        Conn {
            stream,
            buf: Vec::new(),
            streams: None,
            threshold: None,
        }
    }

    async fn send(&mut self, packet: &[u8]) {
        let mut wire = frame::encode_frame(packet, self.threshold);
        if let Some(s) = &mut self.streams {
            s.outbound.apply(&mut wire);
        }
        self.stream.write_all(&wire).await.expect("write");
    }

    /// The next packet, one frame at a time so a transport switch never touches bytes that
    /// belong to a later frame.
    async fn recv(&mut self, what: &str) -> Vec<u8> {
        loop {
            if let VarIntPeek::Complete(len, used) = peek_varint(&self.buf).expect("frame length") {
                let end = used + len as usize;
                if self.buf.len() >= end {
                    let body = self.buf[used..end].to_vec();
                    self.buf.drain(..end);
                    return frame::decode_frame_body(&body, self.threshold)
                        .unwrap_or_else(|e| panic!("decoding {what}: {e}"));
                }
            }
            let mut chunk = [0u8; 8192];
            let n = tokio::time::timeout(STEP, self.stream.read(&mut chunk))
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
                .expect("read");
            assert!(
                n > 0,
                "server closed the connection while we waited for {what}"
            );
            let start = self.buf.len();
            self.buf.extend_from_slice(&chunk[..n]);
            if let Some(s) = &mut self.streams {
                s.inbound.apply(&mut self.buf[start..]);
            }
        }
    }

    /// Start encrypting: nothing may be buffered, the server waits for `options_applied`.
    fn encrypt(&mut self, streams: Streams) {
        assert!(self.buf.is_empty(), "bytes in flight across the switch");
        self.streams = Some(streams);
    }

    async fn hello(&mut self, host: &str, port: u16, name: &str, uuid: Uuid) {
        let mut w = Writer::new();
        // Handshake `intention`: protocol, host, port, next state 2 (login).
        w.varint(0x00)
            .varint(PROTOCOL)
            .string(host)
            .u16(port)
            .varint(2);
        self.send(&w.into_inner()).await;
        let mut w = Writer::new();
        w.varint(0x00).string(name).uuid(&uuid);
        self.send(&w.into_inner()).await;
    }
}

/// The fields of a 779 `login_finished`.
#[derive(Debug)]
struct Finished {
    uuid: Uuid,
    name: String,
    properties: usize,
    options: u8,
}

fn decode_finished(packet: &[u8]) -> Finished {
    let mut r = Reader::new(packet);
    assert_eq!(r.varint().unwrap(), ids::clientbound::LOGIN_FINISHED);
    let uuid = r.uuid().unwrap();
    let name = r.string(16).unwrap();
    let properties = r
        .array_of(16, |r| {
            r.string(64)?;
            r.string(32767)?;
            r.option(|r| r.string(1024))?;
            Ok(())
        })
        .unwrap()
        .len();
    let _session_id = r.uuid().unwrap();
    let options = r.u8().unwrap();
    r.finish()
        .expect("login_finished ends with the options byte");
    assert_eq!(login_finished_options(packet), Some(options));
    Finished {
        uuid,
        name,
        properties,
        options,
    }
}

fn disconnect_reason(packet: &[u8]) -> String {
    String::from_utf8_lossy(&packet[1..]).into_owned()
}

fn split(addr: &str) -> (String, u16) {
    let (host, port) = addr.rsplit_once(':').expect("host:port");
    (host.to_owned(), port.parse().expect("port"))
}

/// Compression half of the login, shared by both tests: `setup_compression` (optional), then
/// `login_finished`, the acknowledgement, and the first configuration packet.
async fn finish_login(conn: &mut Conn) -> Finished {
    let mut announced = None;
    let finished = loop {
        let p = conn.recv("setup_compression or login_finished").await;
        match i32::from(p[0]) {
            ids::clientbound::SETUP_COMPRESSION => {
                let c = SetupCompression::decode(&p).unwrap();
                eprintln!("setup_compression: threshold {}", c.threshold);
                assert_eq!(conn.threshold, None);
                announced = Some(c.threshold);
            }
            ids::clientbound::LOGIN_FINISHED => break decode_finished(&p),
            0x00 => panic!("server refused login: {}", disconnect_reason(&p)),
            other => panic!("unexpected login packet {other:#x}"),
        }
    };
    eprintln!(
        "login_finished: {} properties, options {:#04x}",
        finished.properties, finished.options
    );
    // Acknowledge with the framing still uncompressed, then switch.
    conn.send(&[ids::serverbound::LOGIN_ACKNOWLEDGED as u8])
        .await;
    if finished.options & FLAG_COMPRESSION != 0 {
        let threshold = announced.expect("login_finished asks for compression without a threshold");
        conn.threshold = frame::threshold_from_wire(threshold);
    }
    // Configuration state: the server speaks first (brand payload, feature flags, known packs).
    let mut seen = Vec::new();
    for _ in 0..3 {
        let p = conn.recv("configuration packet").await;
        seen.push(format!("{:#04x} ({} bytes)", p[0], p.len()));
    }
    eprintln!("configuration packets: {}", seen.join(", "));
    finished
}

#[tokio::test]
#[ignore = "needs a 26.4.1 online-mode server (MCBRIDGE_JAVA_KEX_ONLINE) and a cached Java sign-in"]
async fn online_login_against_real_server() {
    let Ok(addr) = std::env::var("MCBRIDGE_JAVA_KEX_ONLINE") else {
        eprintln!("MCBRIDGE_JAVA_KEX_ONLINE not set; skipping");
        return;
    };
    let auth_dir = std::env::var("MCBRIDGE_AUTH_DIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../.auth").to_owned());
    let account = auth::java::Account::login(&auth::CacheDir(auth_dir.into()), None)
        .await
        .expect("cached Java sign-in (run `mcbridge auth java` first)");
    let name = account.profile().name.clone();
    let uuid = Uuid::parse_str(&account.profile().id).expect("profile id");

    let (host, port) = split(&addr);
    let mut conn = Conn::connect(&addr).await;
    conn.hello(&host, port, &name, uuid).await;

    let p = conn.recv("key").await;
    assert_ne!(p[0], 0x00, "server refused: {}", disconnect_reason(&p));
    let request = ClientboundKey::decode(&p).expect("clientbound key");
    eprintln!(
        "key: server_id {:?}, should_authenticate {}",
        request.server_id, request.should_authenticate
    );
    assert_eq!(request.server_id, SERVER_NAME);
    assert!(request.should_authenticate);

    let exchange = respond(&request, PROTOCOL, &name, &KeyPair::generate()).expect("exchange");
    account
        .session_join(exchange.keys.session_digest())
        .await
        .expect("session server join");
    conn.send(&exchange.reply.encode()).await;

    let p = conn.recv("apply_options").await;
    assert_ne!(p[0], 0x00, "server refused: {}", disconnect_reason(&p));
    let apply = ApplyOptions::decode(&p).expect("apply_options");
    eprintln!("apply_options: {:#04x}", apply.options);
    assert_eq!(apply.options, FLAG_ENCRYPTION);
    conn.send(&OptionsApplied.encode()).await;
    conn.encrypt(exchange.keys.streams(Role::Client));

    let finished = finish_login(&mut conn).await;
    assert_eq!(finished.name, name);
    assert_eq!(
        finished.uuid, uuid,
        "the server confirmed the account's profile"
    );
    assert!(
        finished.properties >= 1,
        "an authenticated profile has textures"
    );
    assert_eq!(finished.options, FLAG_COMPRESSION);
}

#[tokio::test]
#[ignore = "needs a 26.4.1 offline-mode server (MCBRIDGE_JAVA_KEX_OFFLINE)"]
async fn offline_login_has_no_key_exchange() {
    let Ok(addr) = std::env::var("MCBRIDGE_JAVA_KEX_OFFLINE") else {
        eprintln!("MCBRIDGE_JAVA_KEX_OFFLINE not set; skipping");
        return;
    };
    let (host, port) = split(&addr);
    let mut conn = Conn::connect(&addr).await;
    conn.hello(&host, port, "mcbridge_kex", Uuid::from_u128(7))
        .await;
    // No `key`, no `apply_options`: straight to the compression half, unencrypted.
    let finished = finish_login(&mut conn).await;
    assert!(conn.streams.is_none());
    assert_eq!(finished.name, "mcbridge_kex");
    assert_eq!(finished.properties, 0);
    assert_eq!(finished.options, FLAG_COMPRESSION);
}
