//! Small HTTP/1.1 client: TLS via rustls, `Content-Length` and chunked bodies, redirects,
//! JSON helpers. Implemented by the auth agent (it is the only consumer).

use std::collections::BTreeMap;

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

/// HTTP client with a shared TLS configuration. Cheap to clone.
#[derive(Clone, Default)]
pub struct Client {
    _private: (),
}

impl Client {
    pub fn new() -> Client {
        Client::default()
    }

    /// Send a request, following up to 5 redirects. Does not treat non-2xx as an error; use
    /// [`Client::send_ok`] for that.
    pub async fn send(&self, _req: Request) -> Result<Response, Error> {
        Err(Error::Protocol("http client not implemented yet".into()))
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
}
