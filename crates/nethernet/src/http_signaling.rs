//! HTTP signaling, as dedicated servers and "Add server" entries use it.
//!
//! - `GET /v1/join` -> `200 application/json` status object (capability check and ping):
//!   `{"name","protocol","version","level","players","maxPlayers","gameType"}`.
//! - `POST /v1/join/{networkId}` with `Content-Type: application/sdp` and the complete offer
//!   (all candidates inline, no trickle) -> `200 application/sdp` with the complete answer.
//!   `{networkId}` is the client's own decimal network id. A failure is a non-2xx status; BDS
//!   and go-nethernet put a decimal `CONNECTERROR` code in a 500 body.
//!
//! The client tries `https://host:port` and then `http://host:port`, like the game. The server
//! here is plaintext HTTP/1.1 only (BDS also rejects TLS on this port); clients then rely on
//! trust-on-first-use of the server's identity key.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

use crate::negotiate::{Signaling, SignalingRef};
use crate::signal::{ErrorCode, Signal, SignalType, invalid, random_u64};

/// User agent of the game's HTTP client (libHttpClient).
pub const USER_AGENT: &str = "libhttpclient/1.0.0.0";
/// Upper bound for SDP bodies, as go-nethernet uses.
pub const MAX_SDP_BODY: usize = 1 << 20;

/// The `GET /v1/join` response body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub protocol: i32,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub players: i32,
    #[serde(rename = "maxPlayers", default)]
    pub max_players: i32,
    /// 0 survival, 1 creative, 2 adventure.
    #[serde(rename = "gameType", default)]
    pub game_type: i32,
}

fn http_err(e: http::Error) -> io::Error {
    io::Error::other(e.to_string())
}

fn host_port(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(a) => a.to_string(),
        SocketAddr::V6(a) => format!("[{}]:{}", a.ip(), a.port()),
    }
}

/// Probe `https://addr` then `http://addr` with `GET /v1/join`; return the base URL that
/// answered and its status.
pub(crate) async fn probe(addr: SocketAddr, timeout: Duration) -> io::Result<(String, Status)> {
    let client = http::Client::new().with_timeout(timeout);
    let mut last = None;
    for scheme in ["https", "http"] {
        let base = format!("{scheme}://{}", host_port(addr));
        let req = http::Request::get(format!("{base}/v1/join"))
            .header("User-Agent", USER_AGENT)
            .timeout(timeout);
        match client.send(req).await {
            Ok(resp) if resp.is_success() => {
                let status = if resp.body.is_empty() {
                    Status::default()
                } else {
                    resp.json::<Status>().map_err(http_err)?
                };
                return Ok((base, status));
            }
            Ok(resp) => {
                last = Some(io::Error::new(
                    io::ErrorKind::ConnectionRefused,
                    format!("GET {base}/v1/join: HTTP {}", resp.status),
                ))
            }
            Err(e) => last = Some(io::Error::other(format!("GET {base}/v1/join: {e}"))),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no signaling endpoint")))
}

/// Client-side HTTP signaling: the offer is POSTed and the answer comes back in the response.
pub(crate) struct HttpClientSignaling {
    pub base: String,
    pub local_network_id: u64,
    pub inbox: mpsc::Sender<Signal>,
    pub timeout: Duration,
}

#[async_trait::async_trait]
impl Signaling for HttpClientSignaling {
    async fn signal(&self, signal: Signal) -> io::Result<()> {
        match signal.typ {
            SignalType::Offer => {
                let url = format!("{}/v1/join/{}", self.base, self.local_network_id);
                let req = http::Request::post(url.clone())
                    .header("Content-Type", "application/sdp")
                    .header("User-Agent", USER_AGENT)
                    .body(signal.data.into_bytes())
                    .timeout(self.timeout);
                let resp = http::Client::new()
                    .with_timeout(self.timeout)
                    .send(req)
                    .await
                    .map_err(|e| io::Error::other(format!("POST {url}: {e}")))?;
                let body = resp.text();
                if !resp.is_success() {
                    let code = body
                        .trim()
                        .parse::<i32>()
                        .map(|c| format!(", code {}", ErrorCode(c)))
                        .unwrap_or_default();
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        format!("POST {url}: HTTP {}{code}", resp.status),
                    ));
                }
                if body.len() > MAX_SDP_BODY {
                    return Err(invalid("SDP answer too large"));
                }
                if let Ok(code) = body.trim().parse::<u32>() {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        format!("negotiation failed with code {}", ErrorCode(code as i32)),
                    ));
                }
                if body.trim().is_empty() {
                    return Err(invalid("missing SDP answer in response body"));
                }
                let mut answer = Signal::new(SignalType::Answer, signal.connection_id, body);
                answer.network_id = signal.network_id;
                self.inbox
                    .send(answer)
                    .await
                    .map_err(|_| io::Error::other("negotiation ended"))
            }
            // There is no channel back to the server once the POST returned.
            SignalType::Error => Ok(()),
            _ => Err(invalid("HTTP signaling does not support trickle ICE")),
        }
    }

    fn trickle(&self) -> bool {
        false
    }
}

/// An offer that arrived through a signaling transport, ready for the listener.
pub(crate) struct IncomingOffer {
    pub offer: Signal,
    pub signaling: SignalingRef,
    pub inbox: mpsc::Receiver<Signal>,
    /// Run when the negotiation finishes either way (unregisters routes).
    pub cleanup: Option<Box<dyn FnOnce() + Send>>,
}

/// Server side of one POST: the answer (or error) completes the HTTP response.
struct HttpAnswer {
    tx: Mutex<Option<oneshot::Sender<Signal>>>,
}

#[async_trait::async_trait]
impl Signaling for HttpAnswer {
    async fn signal(&self, signal: Signal) -> io::Result<()> {
        match signal.typ {
            SignalType::Answer | SignalType::Error => {
                let tx = self.tx.lock().unwrap().take();
                match tx {
                    Some(tx) => tx
                        .send(signal)
                        .map_err(|_| io::Error::other("HTTP request gone")),
                    None => Ok(()),
                }
            }
            _ => Err(invalid("HTTP signaling does not support trickle ICE")),
        }
    }

    fn trickle(&self) -> bool {
        false
    }
}

/// Serve `GET /v1/join` and `POST /v1/join/{networkId}` on `listener` until it is dropped.
pub(crate) async fn serve(
    listener: TcpListener,
    status: Arc<Mutex<Status>>,
    offers: mpsc::Sender<IncomingOffer>,
    negotiation_timeout: Duration,
) {
    let open = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                log::debug!("nethernet: signaling accept: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        if open.load(std::sync::atomic::Ordering::Relaxed) >= 64 {
            drop(stream);
            continue;
        }
        open.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (status, offers, open) = (status.clone(), offers.clone(), open.clone());
        tokio::spawn(async move {
            if let Err(e) = handle(stream, peer, status, offers, negotiation_timeout).await {
                log::debug!("nethernet: signaling request from {peer}: {e}");
            }
            open.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        });
    }
}

struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
}

async fn read_request(stream: &mut TcpStream) -> io::Result<Request> {
    let mut buf = Vec::with_capacity(4096);
    let head_end = loop {
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed",
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.first() == Some(&0x16) {
            return Err(invalid("TLS ClientHello on the plaintext signaling port"));
        }
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > 64 * 1024 {
            return Err(invalid("request head too large"));
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = v
                .trim()
                .parse()
                .map_err(|_| invalid("bad Content-Length"))?;
        }
    }
    if content_length > MAX_SDP_BODY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "body too large",
        ));
    }
    let mut body = buf[head_end..].to_vec();
    while body.len() < content_length {
        let mut chunk = vec![0u8; (content_length - body.len()).min(64 * 1024)];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "body truncated",
            ));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);
    Ok(Request { method, path, body })
}

async fn respond(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}

async fn handle(
    mut stream: TcpStream,
    peer: SocketAddr,
    status: Arc<Mutex<Status>>,
    offers: mpsc::Sender<IncomingOffer>,
    negotiation_timeout: Duration,
) -> io::Result<()> {
    let req = match tokio::time::timeout(Duration::from_secs(10), read_request(&mut stream)).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) if e.kind() == io::ErrorKind::InvalidInput => {
            return respond(&mut stream, 413, "text/plain", b"SDP offer is too large").await;
        }
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "request timed out")),
    };
    let path = req.path.split('?').next().unwrap_or_default();
    match (req.method.as_str(), path) {
        ("GET", "/v1/join") => {
            let body = serde_json::to_vec(&*status.lock().unwrap())?;
            respond(&mut stream, 200, "application/json", &body).await
        }
        ("POST", p) if p.starts_with("/v1/join/") => {
            let network_id = &p["/v1/join/".len()..];
            if network_id.is_empty() || network_id.parse::<u64>().is_err() {
                return respond(&mut stream, 400, "text/plain", b"Network ID must be uint64").await;
            }
            if req.body.is_empty() {
                return respond(
                    &mut stream,
                    400,
                    "text/plain",
                    b"Missing SDP offer in request body",
                )
                .await;
            }
            let mut offer = Signal::new(
                SignalType::Offer,
                random_u64(),
                String::from_utf8_lossy(&req.body).into_owned(),
            );
            offer.network_id = network_id.to_string();
            log::debug!("nethernet: HTTP offer from {peer} (network {network_id})");
            let (tx, rx) = oneshot::channel();
            let incoming = IncomingOffer {
                offer,
                signaling: Arc::new(HttpAnswer {
                    tx: Mutex::new(Some(tx)),
                }),
                inbox: mpsc::channel(1).1,
                cleanup: None,
            };
            if offers.try_send(incoming).is_err() {
                return respond(&mut stream, 503, "text/plain", b"Service unavailable").await;
            }
            match tokio::time::timeout(negotiation_timeout, rx).await {
                Ok(Ok(s)) if s.typ == SignalType::Answer => {
                    respond(&mut stream, 200, "application/sdp", s.data.as_bytes()).await
                }
                Ok(Ok(s)) => respond(&mut stream, 500, "text/plain", s.data.as_bytes()).await,
                Ok(Err(_)) => {
                    respond(
                        &mut stream,
                        500,
                        "text/plain",
                        b"An error has occurred while handling this request",
                    )
                    .await
                }
                Err(_) => {
                    respond(
                        &mut stream,
                        502,
                        "text/plain",
                        b"Timed out waiting for answer",
                    )
                    .await
                }
            }
        }
        (_, "/v1/join") => respond(&mut stream, 405, "text/plain", b"Method not allowed").await,
        _ => respond(&mut stream, 404, "text/plain", b"Not found").await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_json_shape() {
        let s = Status {
            name: "Dedicated Server".into(),
            protocol: 2225,
            version: "1.26.60".into(),
            level: "Bedrock level".into(),
            players: 1,
            max_players: 10,
            game_type: 1,
        };
        let j = serde_json::to_value(&s).unwrap();
        assert_eq!(
            j,
            serde_json::json!({"name":"Dedicated Server","protocol":2225,"version":"1.26.60",
                "level":"Bedrock level","players":1,"maxPlayers":10,"gameType":1})
        );
        let back: Status = serde_json::from_value(j).unwrap();
        assert_eq!(back, s);
    }

    #[tokio::test]
    async fn server_endpoints() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let status = Arc::new(Mutex::new(Status {
            name: "proxy".into(),
            ..Default::default()
        }));
        let (tx, mut rx) = mpsc::channel::<IncomingOffer>(4);
        tokio::spawn(serve(listener, status, tx, Duration::from_secs(5)));
        tokio::spawn(async move {
            while let Some(o) = rx.recv().await {
                let mut a = Signal::new(SignalType::Answer, o.offer.connection_id, "v=0\r\nanswer");
                a.network_id = o.offer.network_id.clone();
                assert_eq!(o.offer.data, "v=0\r\noffer");
                assert_eq!(o.offer.network_id, "1234");
                o.signaling.signal(a).await.unwrap();
            }
        });

        let (base, st) = probe(addr, Duration::from_secs(5)).await.unwrap();
        assert_eq!(st.name, "proxy");
        assert!(base.starts_with("http://"));

        let (itx, mut irx) = mpsc::channel(1);
        let client = HttpClientSignaling {
            base: base.clone(),
            local_network_id: 1234,
            inbox: itx,
            timeout: Duration::from_secs(5),
        };
        let mut offer = Signal::new(SignalType::Offer, 7, "v=0\r\noffer");
        offer.network_id = base.clone();
        client.signal(offer).await.unwrap();
        let answer = irx.recv().await.unwrap();
        assert_eq!(answer.typ, SignalType::Answer);
        assert_eq!(answer.connection_id, 7);
        assert_eq!(answer.data, "v=0\r\nanswer");

        // Bad network id.
        let resp = http::Client::new()
            .send(http::Request::post(format!("{base}/v1/join/abc")).body(b"x".to_vec()))
            .await
            .unwrap();
        assert_eq!(resp.status, 400);
        let resp = http::Client::new()
            .send(http::Request::get(format!("{base}/nope")))
            .await
            .unwrap();
        assert_eq!(resp.status, 404);
    }
}
