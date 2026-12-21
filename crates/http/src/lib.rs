//! Small HTTP/1.1 client: TLS via rustls, `Content-Length` and chunked bodies, redirects,
//! JSON helpers. Implemented by the auth agent (it is the only consumer).
//!
//! One connection per request (`Connection: close`), no pooling, no compression. That is all the
//! handful of sign-in and Realms calls need.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

pub mod testing;

/// Default per-request timeout (connect, send and receive together).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Redirects followed by [`Client::send`] before giving up.
pub const MAX_REDIRECTS: usize = 5;
/// Upper bound on a response body, to keep a misbehaving server from exhausting memory.
const MAX_BODY: usize = 64 * 1024 * 1024;
/// Upper bound on the response head (status line plus headers).
const MAX_HEAD: usize = 64 * 1024;
const DEFAULT_USER_AGENT: &str = concat!("mcbridge/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    /// Header names lower-cased.
    pub headers: BTreeMap<String, Vec<String>>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, Error> {
        serde_json::from_slice(&self.body).map_err(|e| Error::Json(e.to_string()))
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .and_then(|v| v.first())
            .map(String::as_str)
    }
    /// True for 2xx statuses.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Url(String),
    Io(String),
    Tls(String),
    Protocol(String),
    Json(String),
    /// Non-2xx with the response attached as text for diagnostics.
    Status {
        status: u16,
        body: String,
    },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Url(s) => write!(f, "bad url: {s}"),
            Error::Io(s) => write!(f, "io: {s}"),
            Error::Tls(s) => write!(f, "tls: {s}"),
            Error::Protocol(s) => write!(f, "http: {s}"),
            Error::Json(s) => write!(f, "json: {s}"),
            Error::Status { status, body } => write!(f, "http status {status}: {body}"),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Overrides the client's timeout for this request (connect + send + receive, per hop).
    pub timeout: Option<Duration>,
    /// Overrides the largest accepted response body (default 64 MiB), e.g. for a download.
    pub max_body: Option<usize>,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Request {
        Request {
            method: "GET".into(),
            url: url.into(),
            ..Default::default()
        }
    }
    pub fn post(url: impl Into<String>) -> Request {
        Request {
            method: "POST".into(),
            url: url.into(),
            ..Default::default()
        }
    }
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Request {
        self.headers.push((name.into(), value.into()));
        self
    }
    pub fn json<T: serde::Serialize>(self, value: &T) -> Request {
        let body = serde_json::to_vec(value).unwrap_or_default();
        self.header("Content-Type", "application/json").body(body)
    }
    pub fn form(self, pairs: &[(&str, &str)]) -> Request {
        let body = pairs
            .iter()
            .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
            .collect::<Vec<_>>()
            .join("&");
        self.header("Content-Type", "application/x-www-form-urlencoded")
            .body(body.into_bytes())
    }
    pub fn body(mut self, body: Vec<u8>) -> Request {
        self.body = body;
        self
    }
    pub fn timeout(mut self, timeout: Duration) -> Request {
        self.timeout = Some(timeout);
        self
    }
    pub fn max_body(mut self, bytes: usize) -> Request {
        self.max_body = Some(bytes);
        self
    }
    /// First value of a request header, matched case-insensitively.
    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Percent-encode for `application/x-www-form-urlencoded` and query strings.
pub fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// A parsed absolute `http`/`https` URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    /// `http` or `https`, lower-cased.
    pub scheme: String,
    /// Host name or IP literal, without brackets, lower-cased.
    pub host: String,
    /// Explicit port or the scheme default.
    pub port: u16,
    /// Path plus query (`/a/b?x=y`), always starting with `/`. The fragment is dropped.
    pub path: String,
}

impl Url {
    pub fn parse(s: &str) -> Result<Url, Error> {
        let s = s.trim();
        let (scheme, rest) = s
            .split_once("://")
            .ok_or_else(|| Error::Url(format!("{s}: missing scheme")))?;
        let scheme = scheme.to_ascii_lowercase();
        let default_port = match scheme.as_str() {
            "http" => 80,
            "https" => 443,
            other => return Err(Error::Url(format!("{s}: unsupported scheme {other}"))),
        };
        let rest = rest.split('#').next().unwrap_or("");
        let split = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(split);
        if authority.contains('@') {
            return Err(Error::Url(format!("{s}: userinfo is not supported")));
        }
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (h, after) = v6
                .split_once(']')
                .ok_or_else(|| Error::Url(format!("{s}: unterminated IPv6 literal")))?;
            let port = match after.strip_prefix(':') {
                Some(p) => Some(p),
                None if after.is_empty() => None,
                None => return Err(Error::Url(format!("{s}: junk after IPv6 literal"))),
            };
            (h.to_string(), port)
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), Some(p)),
                None => (authority.to_string(), None),
            }
        };
        if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c == '/') {
            return Err(Error::Url(format!("{s}: bad host")));
        }
        let port = match port {
            Some("") | None => default_port,
            Some(p) => p
                .parse::<u16>()
                .map_err(|_| Error::Url(format!("{s}: bad port {p}")))?,
        };
        let path = if path.is_empty() {
            "/".to_string()
        } else if path.starts_with('?') {
            format!("/{path}")
        } else {
            path.to_string()
        };
        if path.bytes().any(|b| b <= b' ' || b == 0x7f) {
            return Err(Error::Url(format!(
                "{s}: path contains whitespace or controls"
            )));
        }
        Ok(Url {
            scheme,
            host: host.to_ascii_lowercase(),
            port,
            path,
        })
    }

    pub fn is_https(&self) -> bool {
        self.scheme == "https"
    }

    fn default_port(&self) -> bool {
        (self.is_https() && self.port == 443) || (!self.is_https() && self.port == 80)
    }

    /// `host[:port]` as used in the `Host` header (port omitted when it is the default).
    pub fn authority(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.default_port() {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    /// Path without the query string.
    pub fn path_only(&self) -> &str {
        self.path.split('?').next().unwrap_or("/")
    }

    /// Query string without the leading `?`, if any.
    pub fn query(&self) -> Option<&str> {
        self.path.split_once('?').map(|(_, q)| q)
    }

    /// Resolve a `Location` header value against this URL.
    pub fn join(&self, location: &str) -> Result<Url, Error> {
        let location = location.trim();
        if location.contains("://") {
            return Url::parse(location);
        }
        if let Some(rest) = location.strip_prefix("//") {
            return Url::parse(&format!("{}://{rest}", self.scheme));
        }
        let path = if location.starts_with('/') {
            location.to_string()
        } else if location.starts_with('?') {
            format!("{}{location}", self.path_only())
        } else {
            let base = self.path_only();
            let dir = &base[..base.rfind('/').map(|i| i + 1).unwrap_or(0)];
            format!("{dir}{location}")
        };
        Url::parse(&format!("{}://{}{path}", self.scheme, self.authority()))
    }
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}://{}{}", self.scheme, self.authority(), self.path)
    }
}

/// HTTP client with a shared TLS configuration. Cheap to clone.
#[derive(Clone)]
pub struct Client {
    tls: Arc<rustls::ClientConfig>,
    timeout: Duration,
}

impl Default for Client {
    fn default() -> Self {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring provider supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Client {
            tls: Arc::new(config),
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl Client {
    pub fn new() -> Client {
        Client::default()
    }

    /// Same client with a different default per-request timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Client {
        self.timeout = timeout;
        self
    }

    /// Send a request, following up to 5 redirects. Does not treat non-2xx as an error; use
    /// [`Client::send_ok`] for that.
    pub async fn send(&self, req: Request) -> Result<Response, Error> {
        let mut req = req;
        let mut url = Url::parse(&req.url)?;
        for _ in 0..=MAX_REDIRECTS {
            let timeout = req.timeout.unwrap_or(self.timeout);
            let resp = match tokio::time::timeout(timeout, self.send_once(&req, &url)).await {
                Ok(r) => r?,
                Err(_) => {
                    return Err(Error::Io(format!(
                        "{} {url}: timed out after {timeout:?}",
                        req.method
                    )));
                }
            };
            let redirect = matches!(resp.status, 301 | 302 | 303 | 307 | 308);
            let Some(location) = resp.header("location").filter(|_| redirect) else {
                return Ok(resp);
            };
            let next = url.join(location)?;
            log::debug!("{} {url} -> {} {next}", req.method, resp.status);
            // 303 always becomes GET; 301/302 turn POST into GET like browsers and Go do.
            // 307/308 repeat the method and body.
            let to_get = resp.status == 303
                || (matches!(resp.status, 301 | 302) && req.method.eq_ignore_ascii_case("POST"));
            if to_get && !req.method.eq_ignore_ascii_case("HEAD") {
                req.method = "GET".into();
                req.body.clear();
                req.headers.retain(|(k, _)| {
                    !k.eq_ignore_ascii_case("content-type")
                        && !k.eq_ignore_ascii_case("content-length")
                });
            }
            // Never forward credentials to another host.
            if next.host != url.host {
                req.headers.retain(|(k, _)| {
                    !k.eq_ignore_ascii_case("authorization") && !k.eq_ignore_ascii_case("cookie")
                });
            }
            req.url = next.to_string();
            url = next;
        }
        Err(Error::Protocol(format!(
            "{} {}: more than {MAX_REDIRECTS} redirects",
            req.method, req.url
        )))
    }

    /// Like [`send`](Client::send) but returns `Error::Status` for non-2xx responses.
    pub async fn send_ok(&self, req: Request) -> Result<Response, Error> {
        let resp = self.send(req).await?;
        if (200..300).contains(&resp.status) {
            Ok(resp)
        } else {
            Err(Error::Status {
                status: resp.status,
                body: resp.text(),
            })
        }
    }

    async fn send_once(&self, req: &Request, url: &Url) -> Result<Response, Error> {
        let tcp = TcpStream::connect((url.host.as_str(), url.port))
            .await
            .map_err(|e| Error::Io(format!("connect {}:{}: {e}", url.host, url.port)))?;
        let _ = tcp.set_nodelay(true);
        if url.is_https() {
            let name = rustls::pki_types::ServerName::try_from(url.host.clone())
                .map_err(|e| Error::Tls(format!("{}: {e}", url.host)))?;
            let connector = tokio_rustls::TlsConnector::from(self.tls.clone());
            let tls = connector
                .connect(name, tcp)
                .await
                .map_err(|e| Error::Tls(format!("{}: {e}", url.host)))?;
            exchange(tls, req, url).await
        } else {
            exchange(tcp, req, url).await
        }
    }
}

/// Serialize the request head and body.
fn encode_request(req: &Request, url: &Url) -> Vec<u8> {
    let method = if req.method.is_empty() {
        "GET".to_string()
    } else {
        req.method.to_ascii_uppercase()
    };
    let mut head = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\n",
        url.path,
        url.authority()
    );
    let has = |name: &str| {
        req.headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case(name))
    };
    if !has("user-agent") {
        head.push_str(&format!("User-Agent: {DEFAULT_USER_AGENT}\r\n"));
    }
    if !has("accept") {
        head.push_str("Accept: */*\r\n");
    }
    for (k, v) in &req.headers {
        if k.eq_ignore_ascii_case("host")
            || k.eq_ignore_ascii_case("content-length")
            || k.eq_ignore_ascii_case("connection")
            || k.eq_ignore_ascii_case("transfer-encoding")
        {
            continue;
        }
        // Header injection guard: values must not contain line breaks.
        let v: String = v.chars().filter(|c| *c != '\r' && *c != '\n').collect();
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    let body_method = matches!(method.as_str(), "POST" | "PUT" | "PATCH");
    if !req.body.is_empty() || body_method {
        head.push_str(&format!("Content-Length: {}\r\n", req.body.len()));
    }
    head.push_str("Connection: close\r\n\r\n");
    let mut out = head.into_bytes();
    out.extend_from_slice(&req.body);
    out
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    req: &Request,
    url: &Url,
) -> Result<Response, Error> {
    let bytes = encode_request(req, url);
    stream
        .write_all(&bytes)
        .await
        .map_err(|e| Error::Io(format!("write {url}: {e}")))?;
    stream
        .flush()
        .await
        .map_err(|e| Error::Io(format!("write {url}: {e}")))?;
    let head_only = req.method.eq_ignore_ascii_case("HEAD");
    let mut reader = BufReader::new(stream);
    loop {
        let resp = read_response(&mut reader, head_only, req.max_body.unwrap_or(MAX_BODY)).await?;
        // Interim responses (100 Continue and friends) are followed by the real one.
        if (100..200).contains(&resp.status) && resp.status != 101 {
            continue;
        }
        return Ok(resp);
    }
}

/// Minimal buffered reader that tolerates TLS peers closing without `close_notify`.
struct BufReader<S> {
    inner: S,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl<S: AsyncRead + Unpin> BufReader<S> {
    fn new(inner: S) -> Self {
        BufReader {
            inner,
            buf: Vec::new(),
            pos: 0,
            eof: false,
        }
    }

    fn available(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    /// Read more bytes into the buffer; returns false at EOF.
    async fn fill(&mut self) -> Result<bool, Error> {
        if self.eof {
            return Ok(false);
        }
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        let mut chunk = [0u8; 16 * 1024];
        match self.inner.read(&mut chunk).await {
            Ok(0) => {
                self.eof = true;
                Ok(false)
            }
            Ok(n) => {
                self.buf.extend_from_slice(&chunk[..n]);
                Ok(true)
            }
            // rustls reports a peer that closes without close_notify as UnexpectedEof. With
            // `Connection: close` the framing tells us whether the body is complete.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                self.eof = true;
                Ok(false)
            }
            Err(e) => Err(Error::Io(e.to_string())),
        }
    }

    /// Read one CRLF (or LF) terminated line, without the terminator.
    async fn line(&mut self, limit: usize) -> Result<String, Error> {
        loop {
            if let Some(i) = self.available().iter().position(|b| *b == b'\n') {
                let raw = &self.buf[self.pos..self.pos + i];
                let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
                let line = String::from_utf8_lossy(raw).into_owned();
                self.pos += i + 1;
                return Ok(line);
            }
            if self.available().len() > limit {
                return Err(Error::Protocol("line too long".into()));
            }
            if !self.fill().await? {
                return Err(Error::Protocol("connection closed mid-line".into()));
            }
        }
    }

    async fn exact(&mut self, n: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        let mut need = n;
        while need > 0 {
            if self.available().is_empty() && !self.fill().await? {
                return Err(Error::Protocol(format!(
                    "connection closed with {need} body bytes missing"
                )));
            }
            let take = need.min(self.available().len());
            out.extend_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            need -= take;
        }
        Ok(())
    }

    async fn read_to_close(&mut self, out: &mut Vec<u8>, max_body: usize) -> Result<(), Error> {
        loop {
            out.extend_from_slice(self.available());
            self.pos = self.buf.len();
            if out.len() > max_body {
                return Err(Error::Protocol("response body too large".into()));
            }
            if !self.fill().await? {
                return Ok(());
            }
        }
    }
}

async fn read_response<S: AsyncRead + Unpin>(
    r: &mut BufReader<S>,
    head_only: bool,
    max_body: usize,
) -> Result<Response, Error> {
    let status_line = r.line(MAX_HEAD).await?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(Error::Protocol(format!("bad status line: {status_line:?}")));
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Error::Protocol(format!("bad status line: {status_line:?}")))?;
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut head_len = status_line.len();
    loop {
        let line = r.line(MAX_HEAD).await?;
        if line.is_empty() {
            break;
        }
        head_len += line.len();
        if head_len > MAX_HEAD {
            return Err(Error::Protocol("response head too large".into()));
        }
        let (k, v) = line
            .split_once(':')
            .ok_or_else(|| Error::Protocol(format!("bad header line: {line:?}")))?;
        headers
            .entry(k.trim().to_ascii_lowercase())
            .or_default()
            .push(v.trim().to_string());
    }
    let first = |name: &str| headers.get(name).and_then(|v| v.first()).cloned();
    let mut body = Vec::new();
    let no_body = head_only || status == 204 || status == 304 || (100..200).contains(&status);
    if !no_body {
        let chunked = first("transfer-encoding")
            .map(|v| v.to_ascii_lowercase().contains("chunked"))
            .unwrap_or(false);
        if chunked {
            read_chunked(r, &mut body, max_body).await?;
        } else if let Some(len) = first("content-length") {
            let len: usize = len
                .trim()
                .parse()
                .map_err(|_| Error::Protocol(format!("bad content-length {len:?}")))?;
            if len > max_body {
                return Err(Error::Protocol("response body too large".into()));
            }
            body.reserve(len);
            r.exact(len, &mut body).await?;
        } else {
            r.read_to_close(&mut body, max_body).await?;
        }
    }
    Ok(Response {
        status,
        headers,
        body,
    })
}

async fn read_chunked<S: AsyncRead + Unpin>(
    r: &mut BufReader<S>,
    body: &mut Vec<u8>,
    max_body: usize,
) -> Result<(), Error> {
    loop {
        let line = r.line(4096).await?;
        let size_str = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| Error::Protocol(format!("bad chunk size {line:?}")))?;
        if size == 0 {
            // Trailers until an empty line.
            loop {
                if r.line(MAX_HEAD).await?.is_empty() {
                    return Ok(());
                }
            }
        }
        if body.len() + size > max_body {
            return Err(Error::Protocol("response body too large".into()));
        }
        r.exact(size, body).await?;
        let crlf = r.line(16).await?;
        if !crlf.is_empty() {
            return Err(Error::Protocol("missing CRLF after chunk".into()));
        }
    }
}

#[cfg(test)]
mod tests;
