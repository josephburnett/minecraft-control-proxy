//! Xbox Live / minecraft-services signaling: JSON-RPC 2.0 over a WebSocket.
//!
//! 1. `GET {signaling-afd}/api/v1.0/configuration` (Authorization: `MCToken ...`) returns
//!    `{"result":{"signalingUri":"wss://...","pingFrequency":"hh:mm:ss"}}`, the nearest
//!    regional service. Without an AFD entry the `signaling` service URI is used directly.
//! 2. WebSocket `{signalingUri}/ws/v1.0/messaging/connect` with the same Authorization header.
//! 3. Client -> server calls: `System_Ping_v1_0 {}` every ping interval;
//!    `Signaling_TurnAuth_v1_0 {}` -> `{"ExpirationInSeconds":n,"TurnAuthServers":[{"Username",
//!    "Password","Urls"}]}`; `Signaling_SendClientMessage_v1_0 {"toPlayerId","messageId",
//!    "message"}` where `message` is the JSON text of an inner JSON-RPC notification:
//!    `Signaling_WebRtc_v1_0 {"netherNetId": <our network id>, "message": <signal text>}` or
//!    `Signaling_DeliveryNotification_V1_0 {"messageId": <envelope id>}`.
//! 4. Server -> client requests (answered with a `null` result): `System_Pong_v1_0`,
//!    `Signaling_ReceiveMessage_v1_0` (an envelope `{"From","Message","Id"}` or an array of them;
//!    `Message` is inner JSON-RPC text), `Signaling_ReceiveError_v1_0 {"messageId","code",
//!    "message"}`.
//!
//! Remote peers are addressed by their player messaging id (a UUID): a Realm's NetherNet
//! network id as returned by the Realms API. The connection is re-established on drop.
//! (Protocol from gophertunnel `minecraft/service/signaling` at HashimTheArab/gophertunnel#253,
//! method names confirmed in the BDS 1.26.61 binary. Unverified against the live service.)

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::ConnectOptions;
use crate::conn::{self, Inner};
use crate::http_signaling::USER_AGENT;
use crate::negotiate::{self, DialParams, Signaling};
use crate::peer::{Credentials, PeerConfig};
use crate::signal::{Identity, Signal, SignalType, invalid, random_u64};
use crate::ws::{self, Message, WsUrl};

pub const METHOD_PING: &str = "System_Ping_v1_0";
pub const METHOD_PONG: &str = "System_Pong_v1_0";
pub const METHOD_TURN_AUTH: &str = "Signaling_TurnAuth_v1_0";
pub const METHOD_SEND: &str = "Signaling_SendClientMessage_v1_0";
pub const METHOD_RECEIVE: &str = "Signaling_ReceiveMessage_v1_0";
pub const METHOD_RECEIVE_ERROR: &str = "Signaling_ReceiveError_v1_0";
pub const METHOD_DELIVERY: &str = "Signaling_DeliveryNotification_V1_0";
pub const METHOD_WEBRTC: &str = "Signaling_WebRtc_v1_0";

const DEFAULT_PING: Duration = Duration::from_secs(15);

/// What the client needs from the account: the services token and the discovery document.
#[async_trait::async_trait]
pub trait TokenSource: Send + Sync + 'static {
    /// `MCToken ...` authorization header value.
    async fn services_token(&self) -> io::Result<String>;
    /// Forget a token the service rejected.
    async fn reject(&self, token: &str);
    /// `serviceUri` of a discovery environment (`signaling-afd`, `signaling`).
    async fn service_uri(&self, name: &str) -> io::Result<Option<String>>;
}

#[async_trait::async_trait]
impl TokenSource for auth::bedrock::Account {
    async fn services_token(&self) -> io::Result<String> {
        auth::bedrock::Account::services_token(self)
            .await
            .map_err(|e| io::Error::other(e.to_string()))
    }
    async fn reject(&self, token: &str) {
        self.reject_services_token(token).await
    }
    async fn service_uri(&self, name: &str) -> io::Result<Option<String>> {
        self.discovery_service_uri(name)
            .await
            .map_err(|e| io::Error::other(e.to_string()))
    }
}

/// `hh:mm:ss` -> duration.
pub(crate) fn parse_ping_frequency(s: &str) -> Option<Duration> {
    let mut parts = s.split(':');
    let (h, m, sec) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let secs = h.parse::<u64>().ok()? * 3600
        + m.parse::<u64>().ok()? * 60
        + sec.parse::<f64>().ok()? as u64;
    (secs > 0).then(|| Duration::from_secs(secs))
}

fn uuid_v4() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

struct Config {
    ws: WsUrl,
    ping: Duration,
}

type RpcResult = Result<Value, String>;

/// One signaling session (a WebSocket that is re-established on drop).
pub struct XblSignaling {
    source: Arc<dyn TokenSource>,
    local_network_id: String,
    out: Mutex<Option<mpsc::UnboundedSender<String>>>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<RpcResult>>>,
    delivery: Mutex<HashMap<String, oneshot::Sender<Result<(), String>>>>,
    routes: Mutex<HashMap<(String, u64), mpsc::Sender<Signal>>>,
    credentials: Mutex<Option<(Credentials, Instant)>>,
    connected: watch::Sender<bool>,
    closed: AtomicBool,
}

impl XblSignaling {
    /// Connect (waiting for the first WebSocket session) and keep the session alive in the
    /// background until [`close`](XblSignaling::close).
    pub async fn connect(
        source: Arc<dyn TokenSource>,
        timeout: Duration,
    ) -> io::Result<Arc<XblSignaling>> {
        let (connected, _) = watch::channel(false);
        let s = Arc::new(XblSignaling {
            source,
            local_network_id: random_u64().to_string(),
            out: Mutex::new(None),
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            delivery: Mutex::new(HashMap::new()),
            routes: Mutex::new(HashMap::new()),
            credentials: Mutex::new(None),
            connected,
            closed: AtomicBool::new(false),
        });
        let (first_tx, first_rx) = oneshot::channel();
        tokio::spawn(run(Arc::downgrade(&s), first_tx));
        match tokio::time::timeout(timeout, first_rx).await {
            Ok(Ok(Ok(()))) => Ok(s),
            Ok(Ok(Err(e))) => {
                s.close();
                Err(e)
            }
            Ok(Err(_)) => Err(io::Error::other("signaling task ended")),
            Err(_) => {
                s.close();
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "connecting to the signaling service",
                ))
            }
        }
    }

    /// Our NetherNet network id (sent as `netherNetId`).
    pub fn local_network_id(&self) -> &str {
        &self.local_network_id
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        *self.out.lock().unwrap() = None;
        let _ = self.connected.send(false);
    }

    fn send_text(&self, text: String) -> io::Result<()> {
        match &*self.out.lock().unwrap() {
            Some(tx) => tx
                .send(text)
                .map_err(|_| io::Error::new(io::ErrorKind::NotConnected, "signaling disconnected")),
            None => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "signaling disconnected",
            )),
        }
    }

    /// Call a JSON-RPC method and wait for its result.
    pub async fn call(&self, method: &str, params: Value, timeout: Duration) -> io::Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Err(e) = self.send_text(req.to_string()) {
            self.pending.lock().unwrap().remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(io::Error::other(format!("{method}: {e}"))),
            Ok(Err(_)) => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                format!("{method}: disconnected"),
            )),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{method}: no response"),
                ))
            }
        }
    }

    /// STUN/TURN servers from `Signaling_TurnAuth_v1_0`, cached until they expire.
    pub async fn credentials(&self) -> io::Result<Credentials> {
        if let Some((c, until)) = &*self.credentials.lock().unwrap()
            && Instant::now() < *until
        {
            return Ok(c.clone());
        }
        let v = self
            .call(METHOD_TURN_AUTH, json!({}), Duration::from_secs(10))
            .await?;
        let c: Credentials =
            serde_json::from_value(v).map_err(|e| invalid(format!("credentials: {e}")))?;
        if c.expiration_in_seconds <= 0 {
            return Err(invalid("credentials without expiration"));
        }
        let until = Instant::now()
            + Duration::from_secs(c.expiration_in_seconds as u64)
                .saturating_sub(Duration::from_secs(30));
        *self.credentials.lock().unwrap() = Some((c.clone(), until));
        Ok(c)
    }

    /// Deliver signals from `(network, connection)` to the returned receiver.
    pub(crate) fn route(&self, network_id: &str, connection_id: u64) -> mpsc::Receiver<Signal> {
        let (tx, rx) = mpsc::channel(64);
        self.routes
            .lock()
            .unwrap()
            .insert((network_id.to_ascii_lowercase(), connection_id), tx);
        rx
    }

    pub(crate) fn unroute(&self, network_id: &str, connection_id: u64) {
        self.routes
            .lock()
            .unwrap()
            .remove(&(network_id.to_ascii_lowercase(), connection_id));
    }

    /// Send an inner message to a player; returns the envelope message id.
    async fn send_inner(&self, to: &str, inner: Value) -> io::Result<String> {
        let message_id = uuid_v4();
        self.call(
            METHOD_SEND,
            json!({"toPlayerId": to, "messageId": message_id, "message": inner.to_string()}),
            Duration::from_secs(10),
        )
        .await?;
        Ok(message_id)
    }

    fn handle_text(&self, text: &str) {
        let v: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                log::debug!("nethernet: signaling: bad JSON ({e}): {text:.200}");
                return;
            }
        };
        if let Some(method) = v.get("method").and_then(Value::as_str) {
            // A request from the server: acknowledge it, then handle it.
            if let Some(id) = v.get("id").filter(|id| !id.is_null()) {
                let _ =
                    self.send_text(json!({"jsonrpc": "2.0", "id": id, "result": null}).to_string());
            }
            let params = v.get("params").cloned().unwrap_or(Value::Null);
            match method {
                METHOD_PONG => {}
                METHOD_RECEIVE => match params {
                    Value::Array(items) => items.iter().for_each(|e| self.handle_envelope(e)),
                    other => self.handle_envelope(&other),
                },
                METHOD_RECEIVE_ERROR => {
                    let id = params["messageId"].as_str().unwrap_or_default().to_string();
                    let msg = format!(
                        "delivery failed, code {}: {}",
                        params["code"],
                        params["message"].as_str().unwrap_or_default()
                    );
                    if let Some(tx) = self.delivery.lock().unwrap().remove(&id) {
                        let _ = tx.send(Err(msg));
                    } else {
                        log::debug!("nethernet: signaling: {msg}");
                    }
                }
                other => log::debug!("nethernet: signaling: unhandled method {other}"),
            }
            return;
        }
        if let Some(id) = v.get("id").and_then(Value::as_u64)
            && let Some(tx) = self.pending.lock().unwrap().remove(&id)
        {
            let r = match v.get("error") {
                Some(e) if !e.is_null() => Err(e.to_string()),
                _ => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = tx.send(r);
        }
    }

    fn handle_envelope(&self, e: &Value) {
        let from = e["From"].as_str().unwrap_or_default().to_ascii_lowercase();
        let envelope_id = e["Id"].as_str().unwrap_or_default().to_string();
        let inner: Value = match e["Message"].as_str().map(serde_json::from_str) {
            Some(Ok(v)) => v,
            _ => {
                log::debug!("nethernet: signaling: envelope without a JSON message");
                return;
            }
        };
        match inner["method"].as_str().unwrap_or_default() {
            METHOD_WEBRTC => {
                let text = inner["params"]["message"].as_str().unwrap_or_default();
                let signal = match Signal::decode(text, from.clone()) {
                    Ok(s) => s,
                    Err(err) => {
                        log::debug!("nethernet: signaling: undecodable signal from {from}: {err}");
                        return;
                    }
                };
                let route = self
                    .routes
                    .lock()
                    .unwrap()
                    .get(&(from.clone(), signal.connection_id))
                    .cloned();
                match route {
                    Some(tx) => {
                        let _ = tx.try_send(signal);
                        // Acknowledge receipt like the game does.
                        let ack = json!({"jsonrpc": "2.0", "method": METHOD_DELIVERY,
                            "params": {"messageId": envelope_id}});
                        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                        let req = json!({"jsonrpc": "2.0", "id": id, "method": METHOD_SEND,
                            "params": {"toPlayerId": from, "messageId": uuid_v4(), "message": ack.to_string()}});
                        let _ = self.send_text(req.to_string());
                    }
                    None => log::debug!(
                        "nethernet: signaling: {} for unknown connection {} from {from}",
                        signal.typ,
                        signal.connection_id
                    ),
                }
            }
            METHOD_DELIVERY => {
                let id = inner["params"]["messageId"].as_str().unwrap_or_default();
                if let Some(tx) = self.delivery.lock().unwrap().remove(id) {
                    let _ = tx.send(Ok(()));
                }
            }
            other => {
                // An error object in place of a request: fail the message it refers to.
                if let Some(tx) = self.delivery.lock().unwrap().remove(&envelope_id) {
                    let _ = tx.send(Err(format!("signaling error: {inner}")));
                } else {
                    log::debug!("nethernet: signaling: unknown inner method {other:?}");
                }
            }
        }
    }
}

impl Drop for XblSignaling {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

async fn configuration(source: &dyn TokenSource, token: &str) -> io::Result<Config> {
    if let Some(afd) = source.service_uri("signaling-afd").await? {
        let url = format!("{}/api/v1.0/configuration", afd.trim_end_matches('/'));
        let resp = http::Client::new()
            .send(
                http::Request::get(url.clone())
                    .header("Authorization", token)
                    .header("User-Agent", USER_AGENT)
                    .header("Accept", "application/json"),
            )
            .await
            .map_err(|e| io::Error::other(format!("GET {url}: {e}")))?;
        if resp.status == 401 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("GET {url}: 401"),
            ));
        }
        if !resp.is_success() {
            return Err(io::Error::other(format!(
                "GET {url}: HTTP {}: {:.200}",
                resp.status,
                resp.text()
            )));
        }
        let v: Value = resp.json().map_err(|e| invalid(e.to_string()))?;
        let uri = v["result"]["signalingUri"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("signaling configuration without signalingUri"))?;
        let ping = v["result"]["pingFrequency"]
            .as_str()
            .and_then(parse_ping_frequency)
            .unwrap_or(DEFAULT_PING);
        return Ok(Config {
            ws: WsUrl::parse(uri)?.join("/ws/v1.0/messaging/connect"),
            ping,
        });
    }
    let uri = source
        .service_uri("signaling")
        .await?
        .ok_or_else(|| io::Error::other("discovery has no signaling service"))?;
    Ok(Config {
        ws: WsUrl::parse(&uri)?.join("/ws/v1.0/messaging/connect"),
        ping: DEFAULT_PING,
    })
}

/// Background loop: connect, serve, reconnect with backoff until closed.
async fn run(weak: std::sync::Weak<XblSignaling>, first: oneshot::Sender<io::Result<()>>) {
    let mut first = Some(first);
    let mut backoff = Duration::from_secs(1);
    loop {
        let Some(s) = weak.upgrade() else { return };
        if s.closed.load(Ordering::SeqCst) {
            return;
        }
        let source = s.source.clone();
        drop(s);
        let session = session(&weak, source.as_ref(), &mut first).await;
        match session {
            Ok(()) => backoff = Duration::from_secs(1),
            Err(e) => {
                if let Some(tx) = first.take() {
                    let _ = tx.send(Err(e));
                    return;
                }
                log::warn!("nethernet: signaling session ended: {e}");
            }
        }
        let Some(s) = weak.upgrade() else { return };
        if s.closed.load(Ordering::SeqCst) {
            return;
        }
        *s.out.lock().unwrap() = None;
        let _ = s.connected.send(false);
        for (_, tx) in s.pending.lock().unwrap().drain() {
            let _ = tx.send(Err("disconnected".into()));
        }
        drop(s);
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

async fn session(
    weak: &std::sync::Weak<XblSignaling>,
    source: &dyn TokenSource,
    first: &mut Option<oneshot::Sender<io::Result<()>>>,
) -> io::Result<()> {
    let mut token = source.services_token().await?;
    let cfg = match configuration(source, &token).await {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            source.reject(&token).await;
            token = source.services_token().await?;
            configuration(source, &token).await?
        }
        r => r?,
    };
    let mut attempt = 0;
    let (mut reader, mut writer, headers) = loop {
        let headers = [
            ("Authorization", token.as_str()),
            ("User-Agent", USER_AGENT),
        ];
        match ws::connect(&cfg.ws, &headers).await? {
            Ok(x) => break x,
            Err(h) if h.status == 401 && attempt == 0 => {
                attempt += 1;
                source.reject(&token).await;
                token = source.services_token().await?;
            }
            Err(h) => {
                return Err(io::Error::other(format!(
                    "signaling WebSocket upgrade: HTTP {}: {:.200}",
                    h.status, h.body
                )));
            }
        }
    };
    let version = headers
        .iter()
        .find(|(k, _)| k == "service-version")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    log::info!(
        "nethernet: connected to signaling service {}{} (version {version:?})",
        cfg.ws.host,
        cfg.ws.path
    );
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    {
        let Some(s) = weak.upgrade() else {
            return Ok(());
        };
        *s.out.lock().unwrap() = Some(tx);
        let _ = s.connected.send(true);
    }
    if let Some(tx) = first.take() {
        let _ = tx.send(Ok(()));
    }
    let (pong_tx, mut pong_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                m = rx.recv() => match m {
                    Some(text) => if writer.text(&text).await.is_err() { break },
                    None => { let _ = writer.close(1000).await; break }
                },
                p = pong_rx.recv() => match p {
                    Some(data) => if writer.pong(&data).await.is_err() { break },
                    None => break,
                },
            }
        }
    });
    let w2 = weak.clone();
    let ping_every = cfg.ping;
    let pinger = tokio::spawn(async move {
        let mut tick = tokio::time::interval(ping_every);
        tick.tick().await;
        loop {
            tick.tick().await;
            let Some(s) = w2.upgrade() else { return };
            if let Err(e) = s.call(METHOD_PING, json!({}), Duration::from_secs(5)).await {
                log::warn!("nethernet: signaling ping failed: {e}");
                *s.out.lock().unwrap() = None;
                return;
            }
        }
    });
    let result = loop {
        let msg = tokio::select! {
            m = reader.read() => m,
            _ = tokio::time::sleep(ping_every * 3) => Err(io::Error::new(io::ErrorKind::TimedOut, "signaling silent")),
        };
        let Some(s) = weak.upgrade() else {
            break Ok(());
        };
        if s.closed.load(Ordering::SeqCst) || writer_task.is_finished() {
            break Ok(());
        }
        match msg {
            Ok(Message::Text(t)) => s.handle_text(&t),
            Ok(Message::Binary(b)) => s.handle_text(&String::from_utf8_lossy(&b)),
            Ok(Message::Ping(p)) => {
                let _ = pong_tx.send(p);
            }
            Ok(Message::Pong(_)) => {}
            Ok(Message::Close(code, reason)) => {
                break Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    format!("signaling closed by server ({code:?} {reason})"),
                ));
            }
            Err(e) => break Err(e),
        }
    };
    pinger.abort();
    writer_task.abort();
    result
}

/// Signaling for one dial through an [`XblSignaling`] session (trickle ICE).
pub(crate) struct XblSignalingRef(pub Arc<XblSignaling>);

#[async_trait::async_trait]
impl Signaling for XblSignalingRef {
    async fn signal(&self, signal: Signal) -> io::Result<()> {
        let inner = json!({"jsonrpc": "2.0", "method": METHOD_WEBRTC,
            "params": {"netherNetId": self.0.local_network_id, "message": signal.encode()}});
        if signal.typ != SignalType::Offer {
            self.0.send_inner(&signal.network_id, inner).await?;
            return Ok(());
        }
        // Offers wait briefly for the recipient's delivery notification (or a delivery error).
        let message_id = uuid_v4();
        let (tx, rx) = oneshot::channel();
        self.0
            .delivery
            .lock()
            .unwrap()
            .insert(message_id.clone(), tx);
        let sent = self
            .0
            .call(
                METHOD_SEND,
                json!({"toPlayerId": signal.network_id, "messageId": message_id, "message": inner.to_string()}),
                Duration::from_secs(10),
            )
            .await;
        if let Err(e) = sent {
            self.0.delivery.lock().unwrap().remove(&message_id);
            return Err(e);
        }
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Err(e))) => Err(io::Error::new(io::ErrorKind::ConnectionRefused, e)),
            Ok(_) => Ok(()),
            Err(_) => {
                self.0.delivery.lock().unwrap().remove(&message_id);
                log::debug!("nethernet: no delivery notification for the offer; continuing");
                Ok(())
            }
        }
    }

    fn trickle(&self) -> bool {
        true
    }
}

pub(crate) async fn dial(
    account: Arc<auth::bedrock::Account>,
    network_id: String,
    connection_id: u64,
    identity: Identity,
    opts: &ConnectOptions,
    deadline: Instant,
) -> io::Result<Arc<Inner>> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let client = XblSignaling::connect(account, remaining).await?;
    let ice_servers = match client.credentials().await {
        Ok(c) => c.ice_servers,
        Err(e) => {
            log::warn!(
                "nethernet: no TURN credentials from signaling ({e}); using host candidates only"
            );
            Vec::new()
        }
    };
    let remote = network_id.to_ascii_lowercase();
    let inbox = client.route(&remote, connection_id);
    let n = negotiate::dial(
        Arc::new(XblSignalingRef(client.clone())),
        inbox,
        DialParams {
            connection_id,
            network_id: remote.clone(),
            identity,
            peer: PeerConfig {
                ice_servers,
                loopback: false,
            },
            deadline,
            require_server_identity: opts.require_server_identity,
        },
    )
    .await;
    let n = match n {
        Ok(n) => n,
        Err(e) => {
            client.close();
            return Err(e);
        }
    };
    let keep = client.clone();
    let r2 = remote.clone();
    let on_close: Box<dyn FnOnce() + Send> = Box::new(move || {
        keep.unroute(&r2, connection_id);
        keep.close();
    });
    Ok(conn::establish(n, connection_id, remote, Some(on_close)).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_frequency() {
        assert_eq!(
            parse_ping_frequency("00:00:50"),
            Some(Duration::from_secs(50))
        );
        assert_eq!(
            parse_ping_frequency("01:02:03"),
            Some(Duration::from_secs(3723))
        );
        assert_eq!(parse_ping_frequency("00:00:00"), None);
        assert_eq!(parse_ping_frequency("50"), None);
    }

    #[test]
    fn uuid_shape() {
        let u = uuid_v4();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert!(matches!(&u[19..20], "8" | "9" | "a" | "b"));
    }

    struct FakeSource {
        afd: String,
    }

    #[async_trait::async_trait]
    impl TokenSource for FakeSource {
        async fn services_token(&self) -> io::Result<String> {
            Ok("MCToken test".into())
        }
        async fn reject(&self, _: &str) {}
        async fn service_uri(&self, name: &str) -> io::Result<Option<String>> {
            Ok((name == "signaling-afd").then(|| self.afd.clone()))
        }
    }

    /// A fake signaling service: configuration endpoint + JSON-RPC WebSocket that answers
    /// TurnAuth, acknowledges sends, and echoes a CONNECTRESPONSE for every offer.
    #[tokio::test]
    async fn json_rpc_session_against_fake_service() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (seen_tx, mut seen_rx) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let seen_tx = seen_tx.clone();
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        head.push(s.read_u8().await.unwrap());
                    }
                    let text = String::from_utf8(head).unwrap();
                    assert!(text.contains("Authorization: MCToken test"));
                    if text.starts_with("GET /api/v1.0/configuration") {
                        let body = format!(
                            r#"{{"result":{{"signalingUri":"ws://{addr}","pingFrequency":"00:00:01"}}}}"#
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        s.write_all(resp.as_bytes()).await.unwrap();
                        return;
                    }
                    assert!(text.starts_with("GET /ws/v1.0/messaging/connect "));
                    let key = text
                        .lines()
                        .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
                        .unwrap()
                        .trim()
                        .to_string();
                    let resp = format!(
                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nService-Version: test\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                        ws::accept_key(&key)
                    );
                    s.write_all(resp.as_bytes()).await.unwrap();
                    loop {
                        let Ok(b0) = s.read_u8().await else { return };
                        let b1 = s.read_u8().await.unwrap();
                        let mut len = (b1 & 0x7f) as usize;
                        if len == 126 {
                            len = s.read_u16().await.unwrap() as usize;
                        } else if len == 127 {
                            len = s.read_u64().await.unwrap() as usize;
                        }
                        let mut mask = [0u8; 4];
                        s.read_exact(&mut mask).await.unwrap();
                        let mut p = vec![0u8; len];
                        s.read_exact(&mut p).await.unwrap();
                        for (i, b) in p.iter_mut().enumerate() {
                            *b ^= mask[i % 4];
                        }
                        if b0 & 0x0f != 1 {
                            continue;
                        }
                        let v: Value = serde_json::from_slice(&p).unwrap();
                        let _ = seen_tx.send(v.clone());
                        // Our replies to the service's own requests carry no method.
                        let Some(method) = v["method"].as_str() else {
                            continue;
                        };
                        let mut replies = Vec::new();
                        if let Some(id) = v.get("id") {
                            let result = match method {
                                METHOD_TURN_AUTH => json!({"ExpirationInSeconds": 600,
                                    "TurnAuthServers": [{"Username": "u", "Password": "p",
                                    "Urls": ["turn:relay.example:3478"]}]}),
                                _ => Value::Null,
                            };
                            replies.push(json!({"jsonrpc": "2.0", "id": id, "result": result}));
                        }
                        if v["method"] == METHOD_SEND {
                            let inner: Value =
                                serde_json::from_str(v["params"]["message"].as_str().unwrap())
                                    .unwrap();
                            if inner["method"] == METHOD_WEBRTC {
                                let sig = inner["params"]["message"].as_str().unwrap();
                                let cid = sig.split(' ').nth(1).unwrap();
                                let answer = json!({"jsonrpc": "2.0", "method": METHOD_WEBRTC,
                                    "params": {"netherNetId": "1", "message": format!("CONNECTRESPONSE {cid} v=0")}});
                                replies.push(json!({"jsonrpc": "2.0", "id": 9000,
                                    "method": METHOD_RECEIVE, "params": [{
                                        "From": v["params"]["toPlayerId"], "Id": "env-1",
                                        "Message": answer.to_string()}]}));
                            }
                        }
                        for r in replies {
                            let t = r.to_string();
                            let mut f = vec![0x81u8];
                            if t.len() < 126 {
                                f.push(t.len() as u8);
                            } else {
                                f.push(126);
                                f.extend((t.len() as u16).to_be_bytes());
                            }
                            f.extend(t.as_bytes());
                            s.write_all(&f).await.unwrap();
                        }
                    }
                });
            }
        });

        let src = Arc::new(FakeSource {
            afd: format!("http://{addr}"),
        });
        let client = XblSignaling::connect(src, Duration::from_secs(5))
            .await
            .unwrap();
        let creds = client.credentials().await.unwrap();
        assert_eq!(creds.ice_servers[0].urls, vec!["turn:relay.example:3478"]);
        let peer = "0b2b6f6e-1111-4222-8333-444455556666";
        let mut inbox = client.route(peer, 77);
        let sig = XblSignalingRef(client.clone());
        let mut offer = Signal::new(SignalType::Offer, 77, "v=0 offer");
        offer.network_id = peer.into();
        sig.signal(offer).await.unwrap();
        let answer = tokio::time::timeout(Duration::from_secs(5), inbox.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(answer.typ, SignalType::Answer);
        assert_eq!(answer.connection_id, 77);
        assert_eq!(answer.network_id, peer);

        // The service saw TurnAuth, the offer envelope, our ack for envelope env-1, and pings.
        let mut methods = Vec::new();
        let mut acked = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !(acked && methods.iter().any(|m| m == METHOD_PING)) {
            if let Ok(Some(v)) =
                tokio::time::timeout(Duration::from_millis(200), seen_rx.recv()).await
            {
                let m = v["method"].as_str().unwrap_or_default().to_string();
                if m == METHOD_SEND {
                    let inner: Value =
                        serde_json::from_str(v["params"]["message"].as_str().unwrap()).unwrap();
                    if inner["method"] == METHOD_DELIVERY {
                        assert_eq!(inner["params"]["messageId"], "env-1");
                        acked = true;
                    } else {
                        assert_eq!(inner["params"]["netherNetId"], client.local_network_id());
                        assert_eq!(v["params"]["toPlayerId"], peer);
                    }
                }
                methods.push(m);
            }
        }
        assert!(methods.iter().any(|m| m == METHOD_TURN_AUTH));
        assert!(acked, "no delivery notification sent: {methods:?}");
        assert!(methods.iter().any(|m| m == METHOD_PING), "{methods:?}");
        client.close();
    }
}
