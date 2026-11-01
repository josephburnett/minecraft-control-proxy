//! A minimal RFC 6455 WebSocket client over TLS (tokio-rustls): handshake, masked client
//! frames, text/binary messages with fragmentation, ping/pong and close.

use std::io;
use std::sync::Arc;

use sha1::Digest as _;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;

use crate::signal::invalid;

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// Largest message accepted from the server.
const MAX_MESSAGE: usize = 16 << 20;

pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Stream for T {}

pub(crate) type BoxStream = Box<dyn Stream>;

/// A parsed `ws://` / `wss://` URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WsUrl {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl WsUrl {
    pub(crate) fn parse(s: &str) -> io::Result<WsUrl> {
        let (tls, rest) = if let Some(r) = s.strip_prefix("wss://") {
            (true, r)
        } else if let Some(r) = s.strip_prefix("ws://") {
            (false, r)
        } else if let Some(r) = s.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = s.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(invalid(format!("not a WebSocket URL: {s:?}")));
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let default_port = if tls { 443 } else { 80 };
        let (host, port) = if let Some(h) = authority.strip_prefix('[') {
            let (h, p) = h.split_once(']').ok_or_else(|| invalid("bad IPv6 host"))?;
            let port = p.strip_prefix(':').map(|p| p.parse()).transpose();
            (
                h.to_string(),
                port.map_err(|_| invalid("bad port"))?
                    .unwrap_or(default_port),
            )
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), p.parse().map_err(|_| invalid("bad port"))?),
                None => (authority.to_string(), default_port),
            }
        };
        if host.is_empty() {
            return Err(invalid(format!("no host in {s:?}")));
        }
        Ok(WsUrl {
            tls,
            host,
            port,
            path: path.to_string(),
        })
    }

    /// Append a path segment to the URL's path.
    pub(crate) fn join(&self, path: &str) -> WsUrl {
        let mut u = self.clone();
        u.path = format!(
            "{}/{}",
            u.path.trim_end_matches('/'),
            path.trim_start_matches('/')
        );
        u
    }
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

fn base64(data: &[u8]) -> String {
    auth::jwt::b64_encode(data)
}

pub(crate) fn accept_key(key: &str) -> String {
    base64(&sha1::Sha1::digest(format!("{key}{GUID}").as_bytes()))
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    let _ = getrandom::fill(&mut b);
    b
}

/// The HTTP status and headers of a failed upgrade.
#[derive(Debug)]
pub(crate) struct HandshakeError {
    pub status: u16,
    pub body: String,
}

/// Connect and upgrade. `headers` are extra request headers (e.g. `Authorization`).
pub(crate) async fn connect(
    url: &WsUrl,
    headers: &[(&str, &str)],
) -> io::Result<Result<(WsReader, WsWriter, Vec<(String, String)>), HandshakeError>> {
    let tcp = TcpStream::connect((url.host.as_str(), url.port)).await?;
    tcp.set_nodelay(true)?;
    let mut stream: BoxStream = if url.tls {
        let name = rustls::pki_types::ServerName::try_from(url.host.clone())
            .map_err(|e| invalid(format!("server name {:?}: {e}", url.host)))?;
        let tls = tokio_rustls::TlsConnector::from(tls_config())
            .connect(name, tcp)
            .await?;
        Box::new(tls)
    } else {
        Box::new(tcp)
    };
    let key = base64(&random_bytes::<16>());
    let host = if (url.tls && url.port == 443) || (!url.tls && url.port == 80) {
        url.host.clone()
    } else {
        format!("{}:{}", url.host, url.port)
    };
    let mut req = format!(
        "GET {} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n",
        url.path
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    // Read the response head byte by byte so no frame data is consumed.
    let mut head = Vec::new();
    loop {
        let b = stream.read_u8().await?;
        head.push(b);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
        if head.len() > 64 * 1024 {
            return Err(invalid("WebSocket handshake response too large"));
        }
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let mut lines = text.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid("malformed WebSocket handshake response"))?;
    let resp_headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    if status != 101 {
        // Best effort: read a short body for diagnostics.
        let mut body = vec![0u8; 2048];
        let n = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            stream.read(&mut body),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(0);
        return Ok(Err(HandshakeError {
            status,
            body: String::from_utf8_lossy(&body[..n]).into_owned(),
        }));
    }
    let expect = accept_key(&key);
    let got = resp_headers
        .iter()
        .find(|(k, _)| k == "sec-websocket-accept")
        .map(|(_, v)| v.as_str());
    if got != Some(expect.as_str()) {
        return Err(invalid("WebSocket handshake: bad Sec-WebSocket-Accept"));
    }
    let (r, w) = tokio::io::split(stream);
    Ok(Ok((
        WsReader {
            r,
            partial: Vec::new(),
            partial_op: 0,
        },
        WsWriter { w },
        resp_headers,
    )))
}

/// A complete message or control event.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<u16>, String),
}

pub(crate) struct WsReader {
    r: ReadHalf<BoxStream>,
    partial: Vec<u8>,
    partial_op: u8,
}

impl WsReader {
    /// Read the next message (fragments are joined; control frames returned as they come).
    pub(crate) async fn read(&mut self) -> io::Result<Message> {
        loop {
            let b0 = self.r.read_u8().await?;
            let b1 = self.r.read_u8().await?;
            let fin = b0 & 0x80 != 0;
            let op = b0 & 0x0f;
            let masked = b1 & 0x80 != 0;
            let mut len = (b1 & 0x7f) as u64;
            if len == 126 {
                len = self.r.read_u16().await? as u64;
            } else if len == 127 {
                len = self.r.read_u64().await?;
            }
            if len as usize > MAX_MESSAGE || self.partial.len() + len as usize > MAX_MESSAGE {
                return Err(invalid("WebSocket message too large"));
            }
            let mask = if masked {
                let mut m = [0u8; 4];
                self.r.read_exact(&mut m).await?;
                Some(m)
            } else {
                None
            };
            let mut payload = vec![0u8; len as usize];
            self.r.read_exact(&mut payload).await?;
            if let Some(m) = mask {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
            match op {
                0x8 => {
                    let code =
                        (payload.len() >= 2).then(|| u16::from_be_bytes([payload[0], payload[1]]));
                    let reason =
                        String::from_utf8_lossy(payload.get(2..).unwrap_or_default()).into_owned();
                    return Ok(Message::Close(code, reason));
                }
                0x9 => return Ok(Message::Ping(payload)),
                0xA => return Ok(Message::Pong(payload)),
                0x0..=0x2 => {
                    if op != 0 {
                        self.partial_op = op;
                        self.partial.clear();
                    }
                    self.partial.extend_from_slice(&payload);
                    if !fin {
                        continue;
                    }
                    let data = std::mem::take(&mut self.partial);
                    return Ok(if self.partial_op == 0x1 {
                        Message::Text(
                            String::from_utf8(data).map_err(|_| invalid("non-UTF-8 text frame"))?,
                        )
                    } else {
                        Message::Binary(data)
                    });
                }
                other => return Err(invalid(format!("unknown WebSocket opcode {other}"))),
            }
        }
    }
}

pub(crate) struct WsWriter {
    w: WriteHalf<BoxStream>,
}

/// Encode one masked client frame.
pub(crate) fn frame(op: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | op);
    match payload.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n if n <= u16::MAX as usize => {
            out.push(0x80 | 126);
            out.extend((n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend((n as u64).to_be_bytes());
        }
    }
    out.extend(mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

impl WsWriter {
    async fn send(&mut self, op: u8, payload: &[u8]) -> io::Result<()> {
        self.w
            .write_all(&frame(op, payload, random_bytes::<4>()))
            .await?;
        self.w.flush().await
    }
    pub(crate) async fn text(&mut self, s: &str) -> io::Result<()> {
        self.send(0x1, s.as_bytes()).await
    }
    pub(crate) async fn pong(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(0xA, data).await
    }
    pub(crate) async fn close(&mut self, code: u16) -> io::Result<()> {
        self.send(0x8, &code.to_be_bytes()).await?;
        let _ = self.w.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_key_rfc_example() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn url_parse() {
        let u = WsUrl::parse("wss://signal.franchise.minecraft-services.net").unwrap();
        assert!(u.tls);
        assert_eq!(u.port, 443);
        assert_eq!(u.path, "/");
        assert_eq!(
            u.join("/ws/v1.0/messaging/connect").path,
            "/ws/v1.0/messaging/connect"
        );
        let u = WsUrl::parse("ws://127.0.0.1:9000/x").unwrap();
        assert!(!u.tls);
        assert_eq!(
            (u.host.as_str(), u.port, u.path.as_str()),
            ("127.0.0.1", 9000, "/x")
        );
        assert!(WsUrl::parse("ftp://x").is_err());
    }

    #[test]
    fn frame_encoding() {
        let f = frame(0x1, b"Hi", [1, 2, 3, 4]);
        assert_eq!(f, vec![0x81, 0x82, 1, 2, 3, 4, b'H' ^ 1, b'i' ^ 2]);
        let f = frame(0x2, &[0u8; 300], [0; 4]);
        assert_eq!(&f[..4], &[0x82, 0x80 | 126, 1, 44]);
        let f = frame(0x2, &vec![0u8; 70000], [0; 4]);
        assert_eq!(f[1], 0x80 | 127);
    }

    #[tokio::test]
    async fn round_trip_against_tiny_server() {
        use tokio::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(s.read_u8().await.unwrap());
            }
            let text = String::from_utf8(head).unwrap();
            assert!(text.contains("Authorization: MCToken abc\r\n"));
            let key = text
                .lines()
                .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
                .unwrap()
                .trim()
                .to_string();
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                accept_key(&key)
            );
            s.write_all(resp.as_bytes()).await.unwrap();
            // Read one masked text frame and echo it unmasked in two fragments, then ping.
            let b0 = s.read_u8().await.unwrap();
            assert_eq!(b0, 0x81);
            let len = (s.read_u8().await.unwrap() & 0x7f) as usize;
            let mut mask = [0u8; 4];
            s.read_exact(&mut mask).await.unwrap();
            let mut p = vec![0u8; len];
            s.read_exact(&mut p).await.unwrap();
            for (i, b) in p.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
            let (a, b) = p.split_at(2);
            let mut out = vec![0x01, a.len() as u8];
            out.extend(a);
            out.extend([0x80, b.len() as u8]);
            out.extend(b);
            out.extend([0x89, 1, 7]);
            out.extend([0x88, 2, 0x03, 0xe8]);
            s.write_all(&out).await.unwrap();
        });
        let url = WsUrl::parse(&format!("ws://{addr}/ws")).unwrap();
        let (mut r, mut w, _) = connect(&url, &[("Authorization", "MCToken abc")])
            .await
            .unwrap()
            .unwrap();
        w.text("hello world").await.unwrap();
        assert_eq!(r.read().await.unwrap(), Message::Text("hello world".into()));
        assert_eq!(r.read().await.unwrap(), Message::Ping(vec![7]));
        assert_eq!(
            r.read().await.unwrap(),
            Message::Close(Some(1000), String::new())
        );
    }
}
