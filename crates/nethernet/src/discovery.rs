//! UDP LAN discovery (port 7551) and the signaling that runs over it.
//!
//! Packet on the wire: `HMAC-SHA256(key, plain) || AES-256-ECB-PKCS7(key, plain)` where
//! `key = SHA-256(u64_le(0xdeadbeef))` and
//!
//! ```text
//! plain = u16_le total length (including these 2 bytes)
//!         u16_le packet id      0 request, 1 response, 2 message
//!         u64_le sender network id
//!         8 zero bytes
//!         body
//! request:  (empty)
//! response: u32_le length, hex(application data)   -- application data is ServerData
//! message:  u64_le recipient network id, u32_le length, signal text
//! ```
//!
//! Clients broadcast requests to 255.255.255.255:7551 every couple of seconds; hosts answer
//! each with a response. A LAN game is joined by exchanging signals in message packets with
//! the host's network id (trickle ICE). (Ported from go-nethernet `discovery`.)

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use crate::negotiate::Signaling;
use crate::signal::{Signal, invalid};

/// The LAN discovery port.
pub const DISCOVERY_PORT: u16 = 7551;
/// Version byte of [`ServerData`].
pub const SERVER_DATA_VERSION: u8 = 7;
/// `ConnectionType` value for "NetherNet signaled over LAN discovery".
pub const CONNECTION_TYPE_LAN: i32 = 4;

const ID_REQUEST: u16 = 0;
const ID_RESPONSE: u16 = 1;
const ID_MESSAGE: u16 = 2;

fn key() -> [u8; 32] {
    Sha256::digest(0xdead_beef_u64.to_le_bytes()).into()
}

fn hmac(data: &[u8]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(&key()).expect("HMAC takes any key size");
    m.update(data);
    m.finalize().into_bytes().into()
}

fn encrypt(plain: &[u8]) -> Vec<u8> {
    let cipher = aes::Aes256::new_from_slice(&key()).expect("32-byte key");
    let pad = 16 - plain.len() % 16;
    let mut buf = plain.to_vec();
    buf.extend(std::iter::repeat_n(pad as u8, pad));
    for chunk in buf.chunks_mut(16) {
        let mut block = aes::Block::default();
        block.copy_from_slice(chunk);
        cipher.encrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
    buf
}

fn decrypt(ct: &[u8]) -> io::Result<Vec<u8>> {
    if ct.is_empty() || !ct.len().is_multiple_of(16) {
        return Err(invalid(format!("invalid ciphertext length {}", ct.len())));
    }
    let cipher = aes::Aes256::new_from_slice(&key()).expect("32-byte key");
    let mut buf = ct.to_vec();
    for chunk in buf.chunks_mut(16) {
        let mut block = aes::Block::default();
        block.copy_from_slice(chunk);
        cipher.decrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
    let pad = *buf.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || buf[buf.len() - pad..].iter().any(|&b| b as usize != pad) {
        return Err(invalid("invalid PKCS#7 padding"));
    }
    buf.truncate(buf.len() - pad);
    Ok(buf)
}

/// A discovery packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet {
    Request,
    Response { application_data: Vec<u8> },
    Message { recipient: u64, data: String },
}

fn hex(data: &[u8]) -> Vec<u8> {
    const H: &[u8; 16] = b"0123456789abcdef";
    data.iter()
        .flat_map(|b| [H[(b >> 4) as usize], H[(b & 15) as usize]])
        .collect()
}

fn unhex(data: &[u8]) -> io::Result<Vec<u8>> {
    if !data.len().is_multiple_of(2) {
        return Err(invalid("odd hex length"));
    }
    let v = |c: u8| -> io::Result<u8> {
        (c as char)
            .to_digit(16)
            .map(|d| d as u8)
            .ok_or_else(|| invalid("invalid hex"))
    };
    data.chunks(2)
        .map(|p| Ok(v(p[0])? << 4 | v(p[1])?))
        .collect()
}

/// Encode `pk` sent by network `sender`.
pub fn marshal(pk: &Packet, sender: u64) -> Vec<u8> {
    let mut body = Vec::new();
    let id = match pk {
        Packet::Request => ID_REQUEST,
        Packet::Response { application_data } => {
            let h = hex(application_data);
            body.extend((h.len() as u32).to_le_bytes());
            body.extend(h);
            ID_RESPONSE
        }
        Packet::Message { recipient, data } => {
            body.extend(recipient.to_le_bytes());
            body.extend((data.len() as u32).to_le_bytes());
            body.extend(data.as_bytes());
            ID_MESSAGE
        }
    };
    let mut plain = Vec::with_capacity(20 + body.len());
    plain.extend(((2 + 18 + body.len()) as u16).to_le_bytes());
    plain.extend(id.to_le_bytes());
    plain.extend(sender.to_le_bytes());
    plain.extend([0u8; 8]);
    plain.extend(body);
    let mut out = hmac(&plain).to_vec();
    out.extend(encrypt(&plain));
    out
}

/// Decode a packet, returning it with the sender's network id.
pub fn unmarshal(b: &[u8]) -> io::Result<(Packet, u64)> {
    if b.len() < 32 {
        return Err(invalid("discovery packet too short"));
    }
    let plain = decrypt(&b[32..])?;
    if hmac(&plain) != b[..32] {
        return Err(invalid("discovery packet checksum mismatch"));
    }
    if plain.len() < 20 {
        return Err(invalid("discovery packet header truncated"));
    }
    let id = u16::from_le_bytes([plain[2], plain[3]]);
    let sender = u64::from_le_bytes(plain[4..12].try_into().expect("8 bytes"));
    let body = &plain[20..];
    let u32_at = |off: usize| -> io::Result<usize> {
        body.get(off..off + 4)
            .map(|s| u32::from_le_bytes(s.try_into().expect("4 bytes")) as usize)
            .ok_or_else(|| invalid("discovery packet body truncated"))
    };
    let pk = match id {
        ID_REQUEST => Packet::Request,
        ID_RESPONSE => {
            let n = u32_at(0)?;
            let data = body
                .get(4..4 + n)
                .ok_or_else(|| invalid("response data truncated"))?;
            if body.len() != 4 + n {
                return Err(invalid("unread bytes after response"));
            }
            Packet::Response {
                application_data: unhex(data)?,
            }
        }
        ID_MESSAGE => {
            let recipient = body
                .get(..8)
                .map(|s| u64::from_le_bytes(s.try_into().expect("8 bytes")))
                .ok_or_else(|| invalid("message truncated"))?;
            let n = u32_at(8)?;
            if body.len() < 12 + n {
                return Err(invalid("message data truncated"));
            }
            // Vanilla may write more data than the length prefix says; keep the rest.
            let data = String::from_utf8_lossy(&body[12..]).into_owned();
            Packet::Message { recipient, data }
        }
        other => return Err(invalid(format!("unknown discovery packet id {other}"))),
    };
    Ok((pk, sender))
}

/// The world card a host advertises (`ResponsePacket` application data, version 7).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerData {
    pub server_name: String,
    pub protocol: i32,
    pub version: String,
    pub level_name: String,
    pub game_type: i32,
    pub player_count: i32,
    pub max_player_count: i32,
    pub editor_world: bool,
    pub hardcore: bool,
    pub accepts_online_auth: bool,
    pub accepts_self_signed_auth: bool,
    /// Hex nonce the client must echo in ClientData `Nonce` of its Login.
    pub nonce: String,
    pub connection_type: i32,
}

fn put_varu32(out: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_vari32(out: &mut Vec<u8>, v: i32) {
    put_varu32(out, ((v << 1) ^ (v >> 31)) as u32);
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_varu32(out, s.len() as u32);
    out.extend(s.as_bytes());
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn byte(&mut self) -> io::Result<u8> {
        let (&b, rest) = self
            .0
            .split_first()
            .ok_or_else(|| invalid("server data truncated"))?;
        self.0 = rest;
        Ok(b)
    }
    fn varu32(&mut self) -> io::Result<u32> {
        let mut v = 0u32;
        for shift in (0..35).step_by(7) {
            let b = self.byte()?;
            v |= ((b & 0x7f) as u32) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(invalid("varuint32 too long"))
    }
    fn vari32(&mut self) -> io::Result<i32> {
        let u = self.varu32()?;
        Ok((u >> 1) as i32 ^ -((u & 1) as i32))
    }
    fn string(&mut self) -> io::Result<String> {
        let n = self.varu32()? as usize;
        if n > self.0.len() {
            return Err(invalid("server data string truncated"));
        }
        let (s, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(String::from_utf8_lossy(s).into_owned())
    }
    fn boolean(&mut self) -> io::Result<bool> {
        Ok(self.byte()? != 0)
    }
}

impl ServerData {
    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![SERVER_DATA_VERSION];
        put_str(&mut b, &self.server_name);
        put_vari32(&mut b, self.protocol);
        put_str(&mut b, &self.version);
        put_str(&mut b, &self.level_name);
        put_vari32(&mut b, self.player_count);
        put_vari32(&mut b, self.max_player_count);
        put_vari32(&mut b, self.game_type);
        b.push(self.editor_world as u8);
        b.push(self.hardcore as u8);
        b.push(self.accepts_online_auth as u8);
        b.push(self.accepts_self_signed_auth as u8);
        put_str(&mut b, &self.nonce);
        put_vari32(&mut b, self.connection_type);
        b
    }

    pub fn decode(data: &[u8]) -> io::Result<ServerData> {
        let mut r = Reader(data);
        let v = r.byte()?;
        if v != SERVER_DATA_VERSION {
            return Err(invalid(format!(
                "server data version {v}, want {SERVER_DATA_VERSION}"
            )));
        }
        let d = ServerData {
            server_name: r.string()?,
            protocol: r.vari32()?,
            version: r.string()?,
            level_name: r.string()?,
            player_count: r.vari32()?,
            max_player_count: r.vari32()?,
            game_type: r.vari32()?,
            editor_world: r.boolean()?,
            hardcore: r.boolean()?,
            accepts_online_auth: r.boolean()?,
            accepts_self_signed_auth: r.boolean()?,
            nonce: r.string()?,
            connection_type: r.vari32()?,
        };
        if !r.0.is_empty() {
            return Err(invalid(format!(
                "{} unread bytes after server data",
                r.0.len()
            )));
        }
        Ok(d)
    }
}

/// A host found by [`discover`].
#[derive(Debug, Clone)]
pub struct DiscoveredServer {
    pub network_id: u64,
    pub addr: SocketAddr,
    pub data: Option<ServerData>,
}

type RouteKey = (u64, u64);
/// New offers with the route already registered for their later signals.
pub(crate) type OfferSender = mpsc::Sender<(Signal, mpsc::Receiver<Signal>)>;

/// A discovery socket: answers requests (when it has server data), records responses, and
/// carries signals in message packets.
pub(crate) struct LanSocket {
    sock: UdpSocket,
    network_id: u64,
    peers: Mutex<HashMap<u64, (SocketAddr, Instant)>>,
    server_data: Mutex<Option<Vec<u8>>>,
    responses: Mutex<HashMap<u64, DiscoveredServer>>,
    routes: Mutex<HashMap<RouteKey, mpsc::Sender<Signal>>>,
    offers: Mutex<Option<OfferSender>>,
}

impl LanSocket {
    pub(crate) async fn bind(addr: SocketAddr, network_id: u64) -> io::Result<Arc<LanSocket>> {
        let sock = UdpSocket::bind(addr).await?;
        sock.set_broadcast(true)?;
        let s = Arc::new(LanSocket {
            sock,
            network_id,
            peers: Mutex::new(HashMap::new()),
            server_data: Mutex::new(None),
            responses: Mutex::new(HashMap::new()),
            routes: Mutex::new(HashMap::new()),
            offers: Mutex::new(None),
        });
        tokio::spawn(read_loop(Arc::downgrade(&s)));
        Ok(s)
    }

    pub(crate) fn set_server_data(&self, data: &ServerData) {
        *self.server_data.lock().unwrap() = Some(data.encode());
    }

    /// Deliver new offers to `tx`, each with the route for its later signals (registered
    /// before the offer is handed over, so trickled candidates right behind it are kept).
    pub(crate) fn accept_offers(&self, tx: OfferSender) {
        *self.offers.lock().unwrap() = Some(tx);
    }

    pub(crate) async fn send_packet(&self, pk: &Packet, to: SocketAddr) -> io::Result<()> {
        self.sock.send_to(&marshal(pk, self.network_id), to).await?;
        Ok(())
    }

    pub(crate) fn learn(&self, network_id: u64, addr: SocketAddr) {
        self.peers
            .lock()
            .unwrap()
            .insert(network_id, (addr, Instant::now()));
    }

    pub(crate) fn responses(&self) -> Vec<DiscoveredServer> {
        self.responses.lock().unwrap().values().cloned().collect()
    }

    /// Route signals for `(network, connection)` to the returned receiver.
    pub(crate) fn route(&self, network_id: u64, connection_id: u64) -> mpsc::Receiver<Signal> {
        let (tx, rx) = mpsc::channel(64);
        self.routes
            .lock()
            .unwrap()
            .insert((network_id, connection_id), tx);
        rx
    }

    pub(crate) fn unroute(&self, network_id: u64, connection_id: u64) {
        self.routes
            .lock()
            .unwrap()
            .remove(&(network_id, connection_id));
    }

    async fn handle(&self, data: &[u8], from: SocketAddr) -> io::Result<()> {
        let (pk, sender) = unmarshal(data)?;
        if sender == self.network_id {
            return Ok(());
        }
        self.learn(sender, from);
        match pk {
            Packet::Request => {
                let data = self.server_data.lock().unwrap().clone();
                if let Some(application_data) = data {
                    self.send_packet(&Packet::Response { application_data }, from)
                        .await?;
                }
            }
            Packet::Response { application_data } => {
                let data = ServerData::decode(&application_data).ok();
                self.responses.lock().unwrap().insert(
                    sender,
                    DiscoveredServer {
                        network_id: sender,
                        addr: from,
                        data,
                    },
                );
            }
            Packet::Message { recipient, data } => {
                if recipient != self.network_id || data.is_empty() || data == "Ping" {
                    return Ok(());
                }
                let signal = Signal::decode(&data, sender.to_string())?;
                let route = self
                    .routes
                    .lock()
                    .unwrap()
                    .get(&(sender, signal.connection_id))
                    .cloned();
                match route {
                    Some(tx) => {
                        let _ = tx.try_send(signal);
                    }
                    None => {
                        let offers = self.offers.lock().unwrap().clone();
                        match offers {
                            Some(tx) if signal.typ == crate::signal::SignalType::Offer => {
                                let cid = signal.connection_id;
                                let inbox = self.route(sender, cid);
                                if tx.try_send((signal, inbox)).is_err() {
                                    self.unroute(sender, cid);
                                }
                            }
                            _ => log::debug!(
                                "nethernet: LAN signal for unknown connection {} from {sender}",
                                signal.connection_id
                            ),
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

async fn read_loop(weak: std::sync::Weak<LanSocket>) {
    let mut buf = vec![0u8; 65535];
    loop {
        let Some(s) = weak.upgrade() else { return };
        let r = tokio::time::timeout(Duration::from_secs(1), s.sock.recv_from(&mut buf)).await;
        match r {
            Err(_) => {
                // Forget peers that have been silent for a while.
                s.peers
                    .lock()
                    .unwrap()
                    .retain(|_, (_, t)| t.elapsed() < Duration::from_secs(120));
            }
            Ok(Ok((n, from))) => {
                if let Err(e) = s.handle(&buf[..n], from).await {
                    log::debug!("nethernet: discovery packet from {from}: {e}");
                }
            }
            Ok(Err(e)) => {
                // ICMP port unreachable surfaces as ConnectionReset on some platforms.
                if e.kind() != io::ErrorKind::ConnectionReset {
                    log::debug!("nethernet: discovery socket: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }
}

/// Signaling over discovery message packets (trickle ICE).
pub(crate) struct LanSignaling(pub Arc<LanSocket>);

#[async_trait::async_trait]
impl Signaling for LanSignaling {
    async fn signal(&self, signal: Signal) -> io::Result<()> {
        let network_id: u64 = signal.network_id.parse().map_err(|_| {
            invalid(format!(
                "LAN network id {:?} is not a u64",
                signal.network_id
            ))
        })?;
        let addr = self
            .0
            .peers
            .lock()
            .unwrap()
            .get(&network_id)
            .map(|(a, _)| *a)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("no address known for network {network_id}"),
                )
            })?;
        self.0
            .send_packet(
                &Packet::Message {
                    recipient: network_id,
                    data: signal.encode(),
                },
                addr,
            )
            .await
    }

    fn trickle(&self) -> bool {
        true
    }
}

/// Broadcast discovery requests for `timeout` and return every host that answered. Requests go
/// to the limited broadcast address and to loopback (a host on this machine).
pub async fn discover(timeout: Duration) -> io::Result<Vec<DiscoveredServer>> {
    discover_at(
        &[
            SocketAddr::from((Ipv4Addr::BROADCAST, DISCOVERY_PORT)),
            SocketAddr::from((Ipv4Addr::LOCALHOST, DISCOVERY_PORT)),
        ],
        timeout,
    )
    .await
}

/// Like [`discover`], sending requests to the given addresses.
pub async fn discover_at(
    targets: &[SocketAddr],
    timeout: Duration,
) -> io::Result<Vec<DiscoveredServer>> {
    let sock = LanSocket::bind(
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        crate::signal::random_u64(),
    )
    .await?;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        for t in targets {
            if let Err(e) = sock.send_packet(&Packet::Request, *t).await {
                log::debug!("nethernet: discovery request to {t}: {e}");
            }
        }
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(500));
        tokio::time::sleep(wait).await;
    }
    Ok(sock.responses())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crypto_round_trip() {
        for n in [0usize, 1, 15, 16, 17, 100] {
            let data: Vec<u8> = (0..n as u8).collect();
            let ct = encrypt(&data);
            assert_eq!(ct.len() % 16, 0);
            assert!(ct.len() > data.len());
            assert_eq!(decrypt(&ct).unwrap(), data);
        }
        assert!(decrypt(&[0u8; 15]).is_err());
    }

    #[test]
    fn known_key() {
        // SHA-256 of 0xdeadbeef as u64 little-endian.
        let k = key();
        let expect = Sha256::digest([0xef, 0xbe, 0xad, 0xde, 0, 0, 0, 0]);
        assert_eq!(&k[..], &expect[..]);
    }

    #[test]
    fn packets_round_trip() {
        for pk in [
            Packet::Request,
            Packet::Response {
                application_data: vec![7, 0, 1, 255],
            },
            Packet::Message {
                recipient: 1234,
                data: "CONNECTREQUEST 5 v=0".into(),
            },
        ] {
            let b = marshal(&pk, 99);
            let (back, sender) = unmarshal(&b).unwrap();
            assert_eq!(back, pk);
            assert_eq!(sender, 99);
        }
        // Header layout: the plaintext length prefix counts itself.
        let b = marshal(&Packet::Request, 1);
        let plain = decrypt(&b[32..]).unwrap();
        assert_eq!(plain.len(), 20);
        assert_eq!(u16::from_le_bytes([plain[0], plain[1]]), 20);
        let mut bad = b.clone();
        bad[0] ^= 1;
        assert!(unmarshal(&bad).is_err());
    }

    #[test]
    fn message_with_overlong_data() {
        // Length prefix shorter than the data: the rest is still part of the signal.
        let mut plain = Vec::new();
        let body_len = 8 + 4 + 6;
        plain.extend(((20 + body_len) as u16).to_le_bytes());
        plain.extend(ID_MESSAGE.to_le_bytes());
        plain.extend(5u64.to_le_bytes());
        plain.extend([0u8; 8]);
        plain.extend(9u64.to_le_bytes());
        plain.extend(3u32.to_le_bytes());
        plain.extend(b"abcdef");
        let mut pkt = hmac(&plain).to_vec();
        pkt.extend(encrypt(&plain));
        let (pk, _) = unmarshal(&pkt).unwrap();
        assert_eq!(
            pk,
            Packet::Message {
                recipient: 9,
                data: "abcdef".into()
            }
        );
    }

    #[test]
    fn server_data_round_trip() {
        let d = ServerData {
            server_name: "Steve".into(),
            protocol: 2225,
            version: "1.26.60".into(),
            level_name: "My World".into(),
            game_type: 1,
            player_count: 1,
            max_player_count: 8,
            editor_world: false,
            hardcore: false,
            accepts_online_auth: true,
            accepts_self_signed_auth: true,
            nonce: "abcd".into(),
            connection_type: CONNECTION_TYPE_LAN,
        };
        let b = d.encode();
        assert_eq!(b[0], 7);
        assert_eq!(ServerData::decode(&b).unwrap(), d);
        let mut neg = d.clone();
        neg.protocol = -5;
        assert_eq!(ServerData::decode(&neg.encode()).unwrap().protocol, -5);
        let mut long = b.clone();
        long.push(0);
        assert!(ServerData::decode(&long).is_err());
    }
}
