//! Signals, SDP helpers and identity assertions.
//!
//! A signal travels as the text `"<TYPE> <connection id> <data>"`. The data of an offer or
//! answer is a complete SDP; of a candidate, one ICE candidate line in libwebrtc format; of an
//! error, a decimal error code. Which network a signal belongs to is carried by the signaling
//! channel (the HTTP path, the discovery packet header, the JSON-RPC envelope), not the text.
//! (Ported from go-nethernet `signal.go`, `conn.go` and `identity.go`.)

use std::fmt;
use std::io;
use std::net::IpAddr;

use p384::ecdsa::SigningKey;
use serde::{Deserialize, Serialize};

pub(crate) fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// The four signal types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignalType {
    /// `CONNECTREQUEST`: the client's SDP offer.
    Offer,
    /// `CONNECTRESPONSE`: the server's SDP answer.
    Answer,
    /// `CANDIDATEADD`: one trickled ICE candidate.
    Candidate,
    /// `CONNECTERROR`: a decimal [error code](ErrorCode).
    Error,
}

impl SignalType {
    pub fn as_str(self) -> &'static str {
        match self {
            SignalType::Offer => "CONNECTREQUEST",
            SignalType::Answer => "CONNECTRESPONSE",
            SignalType::Candidate => "CANDIDATEADD",
            SignalType::Error => "CONNECTERROR",
        }
    }

    pub fn parse(s: &str) -> Option<SignalType> {
        Some(match s {
            "CONNECTREQUEST" => SignalType::Offer,
            "CONNECTRESPONSE" => SignalType::Answer,
            "CANDIDATEADD" => SignalType::Candidate,
            "CONNECTERROR" => SignalType::Error,
            _ => return None,
        })
    }
}

impl fmt::Display for SignalType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One negotiation message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signal {
    pub typ: SignalType,
    /// Random id the client picks for one connection attempt.
    pub connection_id: u64,
    pub data: String,
    /// The remote network: the sender of an incoming signal, the recipient of an outgoing one.
    /// Not part of the wire text.
    pub network_id: String,
}

impl Signal {
    pub fn new(typ: SignalType, connection_id: u64, data: impl Into<String>) -> Signal {
        Signal {
            typ,
            connection_id,
            data: data.into(),
            network_id: String::new(),
        }
    }

    pub fn error(connection_id: u64, code: ErrorCode) -> Signal {
        Signal::new(SignalType::Error, connection_id, code.0.to_string())
    }

    /// Wire text: `"<TYPE> <connection id> <data>"`.
    pub fn encode(&self) -> String {
        format!("{} {} {}", self.typ, self.connection_id, self.data)
    }

    /// Parse the wire text. Numeric fields accept a decimal prefix (trailing text is ignored),
    /// as the vanilla client does; unknown types and malformed error codes are rejected.
    pub fn decode(text: &str, network_id: impl Into<String>) -> io::Result<Signal> {
        let mut parts = text.splitn(3, ' ');
        let (Some(typ), Some(id), Some(data)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(invalid(format!("signal without three fields: {text:?}")));
        };
        let typ = SignalType::parse(typ)
            .ok_or_else(|| invalid(format!("unknown signal type {typ:?}")))?;
        let connection_id = decimal_prefix(id, false)
            .parse::<u64>()
            .map_err(|e| invalid(format!("signal connection id {id:?}: {e}")))?;
        let signal = Signal {
            typ,
            connection_id,
            data: data.to_string(),
            network_id: network_id.into(),
        };
        if typ == SignalType::Error {
            signal.error_code()?;
        }
        Ok(signal)
    }

    /// The code of a `CONNECTERROR` signal.
    pub fn error_code(&self) -> io::Result<ErrorCode> {
        decimal_prefix(&self.data, true)
            .parse::<i32>()
            .map(ErrorCode)
            .map_err(|e| invalid(format!("signal error code {:?}: {e}", self.data)))
    }
}

impl fmt::Display for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.encode())
    }
}

/// The initial decimal digits of `s` (with a leading `-` when `signed`).
fn decimal_prefix(s: &str, signed: bool) -> &str {
    let b = s.as_bytes();
    let mut i = 0;
    if signed && b.first() == Some(&b'-') {
        i = 1;
    }
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    &s[..i]
}

/// `CONNECTERROR` codes (libwebrtc/NetherNet `ESessionError` order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ErrorCode(pub i32);

impl ErrorCode {
    pub const NONE: ErrorCode = ErrorCode(0);
    pub const DESTINATION_NOT_LOGGED_IN: ErrorCode = ErrorCode(1);
    pub const NEGOTIATION_TIMEOUT: ErrorCode = ErrorCode(2);
    pub const WRONG_TRANSPORT_VERSION: ErrorCode = ErrorCode(3);
    pub const FAILED_TO_CREATE_PEER_CONNECTION: ErrorCode = ErrorCode(4);
    pub const ICE: ErrorCode = ErrorCode(5);
    pub const CONNECT_REQUEST: ErrorCode = ErrorCode(6);
    pub const CONNECT_RESPONSE: ErrorCode = ErrorCode(7);
    pub const CANDIDATE_ADD: ErrorCode = ErrorCode(8);
    pub const INACTIVITY_TIMEOUT: ErrorCode = ErrorCode(9);
    pub const FAILED_TO_CREATE_OFFER: ErrorCode = ErrorCode(10);
    pub const FAILED_TO_CREATE_ANSWER: ErrorCode = ErrorCode(11);
    pub const FAILED_TO_SET_LOCAL_DESCRIPTION: ErrorCode = ErrorCode(12);
    pub const FAILED_TO_SET_REMOTE_DESCRIPTION: ErrorCode = ErrorCode(13);
    pub const NEGOTIATION_TIMEOUT_WAITING_FOR_RESPONSE: ErrorCode = ErrorCode(14);
    pub const NEGOTIATION_TIMEOUT_WAITING_FOR_ACCEPT: ErrorCode = ErrorCode(15);
    pub const INCOMING_CONNECTION_IGNORED: ErrorCode = ErrorCode(16);
    pub const SIGNALING_PARSING_FAILURE: ErrorCode = ErrorCode(17);
    pub const SIGNALING_UNKNOWN_ERROR: ErrorCode = ErrorCode(18);
    pub const SIGNALING_UNICAST_MESSAGE_DELIVERY_FAILED: ErrorCode = ErrorCode(19);
    pub const SIGNALING_BROADCAST_DELIVERY_FAILED: ErrorCode = ErrorCode(20);
    pub const SIGNALING_MESSAGE_DELIVERY_FAILED: ErrorCode = ErrorCode(21);
    pub const SIGNALING_TURN_AUTH_FAILED: ErrorCode = ErrorCode(22);
    pub const SIGNALING_FALLBACK_TO_BEST_EFFORT_DELIVERY: ErrorCode = ErrorCode(23);
    pub const NO_SIGNALING_CHANNEL: ErrorCode = ErrorCode(24);
    pub const NOT_LOGGED_IN: ErrorCode = ErrorCode(25);
    pub const SIGNALING_FAILED_TO_SEND: ErrorCode = ErrorCode(26);
    pub const RELAY_SERVER_CONFIGURATION_RESULT_FAILURE: ErrorCode = ErrorCode(27);
    pub const RELAY_SERVER_CONFIGURATION_PARSING_ERROR_NO_URLS: ErrorCode = ErrorCode(28);
    pub const RELAY_SERVER_CONFIGURATION_PARSING_ERROR_NO_CREDS: ErrorCode = ErrorCode(29);
    pub const RELAY_SERVER_CONFIGURATION_PARSING_ERROR_NO_SERVERS: ErrorCode = ErrorCode(30);
    pub const RELAY_SERVER_CONFIGURATION_PARSING_ERROR_NO_EXPIRATION: ErrorCode = ErrorCode(31);
    pub const DATA_CHANNEL_CLOSED: ErrorCode = ErrorCode(32);
    pub const INTERNAL_ERROR_JSON_SERIALIZATION: ErrorCode = ErrorCode(33);
    pub const INVALID_ARGUMENT: ErrorCode = ErrorCode(34);
    pub const GENERIC_FAILURE: ErrorCode = ErrorCode(35);
    pub const FAILED_TO_CREATE_IDENTITY_ASSERTION: ErrorCode = ErrorCode(36);
    pub const IDENTITY_NOT_ALLOWED: ErrorCode = ErrorCode(37);

    pub fn name(self) -> &'static str {
        const NAMES: [&str; 38] = [
            "None",
            "DestinationNotLoggedIn",
            "NegotiationTimeout",
            "WrongTransportVersion",
            "FailedToCreatePeerConnection",
            "ICE",
            "ConnectRequest",
            "ConnectResponse",
            "CandidateAdd",
            "InactivityTimeout",
            "FailedToCreateOffer",
            "FailedToCreateAnswer",
            "FailedToSetLocalDescription",
            "FailedToSetRemoteDescription",
            "NegotiationTimeoutWaitingForResponse",
            "NegotiationTimeoutWaitingForAccept",
            "IncomingConnectionIgnored",
            "SignalingParsingFailure",
            "SignalingUnknownError",
            "SignalingUnicastMessageDeliveryFailed",
            "SignalingBroadcastDeliveryFailed",
            "SignalingMessageDeliveryFailed",
            "SignalingTurnAuthFailed",
            "SignalingFallbackToBestEffortDelivery",
            "NoSignalingChannel",
            "NotLoggedIn",
            "SignalingFailedToSend",
            "RelayServerConfigurationResultFailure",
            "RelayServerConfigurationResultParsingErrorNoUrls",
            "RelayServerConfigurationResultParsingErrorNoCreds",
            "RelayServerConfigurationResultParsingErrorNoServers",
            "RelayServerConfigurationResultParsingErrorNoExpiration",
            "DataChannelClosed",
            "InternalErrorJsonSerialization",
            "InvalidArgument",
            "GenericFailure",
            "FailedToCreateIdentityAssertion",
            "IdentityNotAllowed",
        ];
        usize::try_from(self.0)
            .ok()
            .and_then(|i| NAMES.get(i))
            .copied()
            .unwrap_or("Unknown")
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.0, self.name())
    }
}

// ---------------------------------------------------------------------------------------------
// ICE candidates
// ---------------------------------------------------------------------------------------------

/// An ICE candidate as it appears after `candidate:` in SDP or a `CANDIDATEADD` signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub foundation: String,
    pub component: u16,
    /// `udp` or `tcp`, lower case.
    pub protocol: String,
    pub priority: u32,
    pub address: String,
    pub port: u16,
    /// `host`, `srflx`, `prflx` or `relay`.
    pub typ: String,
    pub related: Option<(String, u16)>,
    pub tcp_type: Option<String>,
}

impl Candidate {
    /// Parse `candidate:...` (optionally prefixed with `a=`). Extension attributes such as
    /// `generation`, `ufrag`, `network-id` and `network-cost` are ignored.
    pub fn parse(s: &str) -> io::Result<Candidate> {
        let s = s.trim();
        let s = s.strip_prefix("a=").unwrap_or(s);
        let s = s.strip_prefix("candidate:").unwrap_or(s);
        let f: Vec<&str> = s.split_whitespace().collect();
        if f.len() < 8 || f[6] != "typ" {
            return Err(invalid(format!("malformed ICE candidate {s:?}")));
        }
        let num = |v: &str, what: &str| -> io::Result<u64> {
            v.parse::<u64>()
                .map_err(|_| invalid(format!("ICE candidate {what} {v:?}")))
        };
        let mut c = Candidate {
            foundation: f[0].to_string(),
            component: num(f[1], "component")? as u16,
            protocol: f[2].to_ascii_lowercase(),
            priority: num(f[3], "priority")? as u32,
            address: f[4].to_string(),
            port: num(f[5], "port")? as u16,
            typ: f[7].to_string(),
            related: None,
            tcp_type: None,
        };
        let mut i = 8;
        let mut raddr = None;
        while i + 1 < f.len() {
            match f[i] {
                "raddr" => raddr = Some(f[i + 1].to_string()),
                "rport" => {
                    if let Some(a) = raddr.take() {
                        c.related = Some((a, num(f[i + 1], "rport")? as u16));
                    }
                }
                "tcptype" => c.tcp_type = Some(f[i + 1].to_string()),
                _ => {}
            }
            i += 2;
        }
        Ok(c)
    }

    /// Format as libwebrtc does, which is what the game expects:
    /// `candidate:<f> 1 udp <prio> <ip> <port> typ <t> [raddr <a> rport <p>] generation 0
    /// ufrag <ufrag> network-id <n> network-cost 0`.
    pub fn format(&self, ufrag: &str, network_id: usize) -> String {
        let mut s = format!(
            "candidate:{} {} {} {} {} {} typ {} ",
            self.foundation,
            self.component.max(1),
            self.protocol,
            self.priority,
            self.address,
            self.port,
            self.typ
        );
        if let Some((a, p)) = &self.related
            && (self.typ == "srflx" || self.typ == "relay" || self.typ == "prflx")
        {
            s.push_str(&format!("raddr {a} rport {p} "));
        }
        if let Some(t) = &self.tcp_type {
            s.push_str(&format!("tcptype {t} "));
        }
        s.push_str(&format!(
            "generation 0 ufrag {ufrag} network-id {network_id} network-cost 0"
        ));
        s
    }

    /// The pion-style string webrtc-rs parses (`candidate:` + core fields).
    pub fn to_webrtc(&self) -> String {
        let mut s = format!(
            "candidate:{} {} {} {} {} {} typ {}",
            self.foundation,
            self.component.max(1),
            self.protocol,
            self.priority,
            self.address,
            self.port,
            self.typ
        );
        if let Some((a, p)) = &self.related {
            s.push_str(&format!(" raddr {a} rport {p}"));
        }
        if let Some(t) = &self.tcp_type {
            s.push_str(&format!(" tcptype {t}"));
        }
        s
    }

    /// Candidates this implementation can use: UDP with a literal IP (no mDNS `.local` names).
    pub fn usable(&self) -> bool {
        self.protocol == "udp" && self.address.parse::<IpAddr>().is_ok()
    }

    fn type_preference(&self) -> u8 {
        match self.typ.as_str() {
            "host" => 1,
            "srflx" => 2,
            "relay" => 3,
            _ => 0,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// SDP
// ---------------------------------------------------------------------------------------------

/// The parts of an SDP that NetherNet negotiation uses. Remote descriptions are parsed into
/// this for validation and identity checks; local descriptions are re-encoded from it in the
/// exact shape vanilla emits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Description {
    pub ufrag: String,
    pub pwd: String,
    /// `(algorithm, value)`, e.g. `("sha-256", "AB:CD:...")`.
    pub fingerprints: Vec<(String, String)>,
    /// `actpass`, `active` or `passive`.
    pub setup: String,
    pub mid: String,
    pub sctp_port: u16,
    pub max_message_size: u32,
    /// Candidate lines without the `a=` prefix (`candidate:...`).
    pub candidates: Vec<String>,
    /// Base64 `a=identity` value, if present.
    pub identity: Option<String>,
}

/// Parse an SDP offer/answer. Requires exactly one media section with `ice-ufrag`, `ice-pwd`,
/// `fingerprint` (media or session level), `setup` and `max-message-size`.
pub fn parse_description(sdp: &str) -> io::Result<Description> {
    let mut session_fp = Vec::new();
    let mut identity = None;
    let mut media = 0;
    let mut d = Description {
        ufrag: String::new(),
        pwd: String::new(),
        fingerprints: Vec::new(),
        setup: String::new(),
        mid: String::new(),
        sctp_port: 5000,
        max_message_size: 0,
        candidates: Vec::new(),
        identity: None,
    };
    for line in sdp.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with("m=") {
            media += 1;
            continue;
        }
        let Some(attr) = line.strip_prefix("a=") else {
            continue;
        };
        let (key, value) = attr.split_once(':').unwrap_or((attr, ""));
        match key {
            "ice-ufrag" => d.ufrag = value.to_string(),
            "ice-pwd" => d.pwd = value.to_string(),
            "fingerprint" => {
                let (alg, v) = value
                    .split_once(' ')
                    .ok_or_else(|| invalid(format!("invalid fingerprint {value:?}")))?;
                let fp = (alg.to_string(), v.trim().to_string());
                if media == 0 {
                    session_fp.push(fp);
                } else {
                    d.fingerprints.push(fp);
                }
            }
            "setup" => d.setup = value.to_string(),
            "mid" => d.mid = value.to_string(),
            "sctp-port" => d.sctp_port = value.trim().parse().unwrap_or(5000),
            "max-message-size" => {
                d.max_message_size = value
                    .trim()
                    .parse()
                    .map_err(|_| invalid(format!("invalid max-message-size {value:?}")))?
            }
            "candidate" => d.candidates.push(format!("candidate:{value}")),
            "identity" => identity = Some(value.trim().to_string()),
            _ => {}
        }
    }
    if media != 1 {
        return Err(invalid(format!(
            "unexpected number of media descriptions: {media}, expected 1"
        )));
    }
    if d.fingerprints.is_empty() {
        d.fingerprints = session_fp;
    }
    for (what, missing) in [
        ("ice-ufrag", d.ufrag.is_empty()),
        ("ice-pwd", d.pwd.is_empty()),
        ("fingerprint", d.fingerprints.is_empty()),
        ("setup", d.setup.is_empty()),
        ("max-message-size", d.max_message_size == 0),
    ] {
        if missing {
            return Err(invalid(format!("SDP is missing the {what} attribute")));
        }
    }
    if !matches!(d.setup.as_str(), "actpass" | "active" | "passive") {
        return Err(invalid(format!("invalid setup attribute {:?}", d.setup)));
    }
    if d.max_message_size <= 1 {
        return Err(invalid("max-message-size must exceed one byte"));
    }
    d.identity = identity;
    Ok(d)
}

/// Remove `a=candidate`/`a=end-of-candidates` lines; candidates are added one by one instead so
/// that a single unusable candidate cannot fail the whole description.
pub fn strip_candidates(sdp: &str) -> String {
    let mut out = String::with_capacity(sdp.len());
    for line in sdp.split_inclusive('\n') {
        let t = line.trim_end();
        if t.starts_with("a=candidate:") || t == "a=end-of-candidates" {
            continue;
        }
        out.push_str(line);
    }
    out
}

/// libwebrtc's default candidate choice for the `m=`/`c=` lines (`api/jsep.cc`).
fn default_candidate(candidates: &[Candidate]) -> Option<&Candidate> {
    let mut best: Option<(&Candidate, u8, u8)> = None;
    for c in candidates {
        if c.protocol != "udp" || c.component != 1 {
            continue;
        }
        let family = match c.address.parse::<IpAddr>() {
            Ok(IpAddr::V4(_)) => 4,
            Ok(IpAddr::V6(_)) => 6,
            Err(_) => 0,
        };
        let pref = c.type_preference();
        if let Some((_, cur_family, cur_pref)) = best
            && ((pref <= cur_pref && cur_family == family) || (cur_family == 4 && family == 6))
        {
            continue;
        }
        best = Some((c, family, pref));
    }
    best.map(|b| b.0)
}

/// Encode a description in the shape vanilla peers emit. `candidates` are embedded only for
/// non-trickle negotiation (HTTP signaling); `identity` is the base64 `a=identity` value.
pub fn encode_description(
    d: &Description,
    candidates: &[Candidate],
    identity: Option<&str>,
    session_id: u64,
) -> String {
    let mut s = String::new();
    let mut line = |l: &str| {
        s.push_str(l);
        s.push_str("\r\n");
    };
    line("v=0");
    line(&format!("o=- {session_id} 2 IN IP4 127.0.0.1"));
    line("s=-");
    line("t=0 0");
    line(&format!("a=group:BUNDLE {}", d.mid));
    line("a=extmap-allow-mixed");
    line("a=msid-semantic: WMS");
    if let Some(id) = identity {
        line(&format!("a=identity:{id}"));
    }
    let (port, addr_type, addr) = match default_candidate(candidates) {
        Some(c) => {
            let v6 = matches!(c.address.parse::<IpAddr>(), Ok(IpAddr::V6(_)));
            (c.port, if v6 { "IP6" } else { "IP4" }, c.address.clone())
        }
        None => (9, "IP4", "0.0.0.0".to_string()),
    };
    line(&format!(
        "m=application {port} UDP/DTLS/SCTP webrtc-datachannel"
    ));
    line(&format!("c=IN {addr_type} {addr}"));
    for (i, c) in candidates.iter().enumerate() {
        line(&format!("a={}", c.format(&d.ufrag, i)));
    }
    line(&format!("a=ice-ufrag:{}", d.ufrag));
    line(&format!("a=ice-pwd:{}", d.pwd));
    line("a=ice-options:trickle");
    for (alg, v) in &d.fingerprints {
        line(&format!("a=fingerprint:{alg} {v}"));
    }
    line(&format!("a=setup:{}", d.setup));
    line(&format!("a=mid:{}", d.mid));
    line(&format!("a=sctp-port:{}", d.sctp_port));
    line(&format!("a=max-message-size:{}", d.max_message_size));
    s
}

// ---------------------------------------------------------------------------------------------
// Identity assertions (`a=identity`)
// ---------------------------------------------------------------------------------------------

/// The identity a peer presents in its SDP: a JWT whose `cpk` claim is the public key of
/// `key`, plus the identity provider domain. The key signs the SDP's DTLS fingerprints.
///
/// - Clients use the multiplayer token from the Minecraft authorization service for the same
///   P-384 key the Bedrock login uses, with the authorization service URL as domain.
/// - Servers use a self-signed token ([`Identity::server`]) with domain `self`.
#[derive(Clone)]
pub struct Identity {
    pub key: SigningKey,
    pub token: String,
    pub domain: String,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("domain", &self.domain)
            .finish_non_exhaustive()
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn auth_err(e: auth::Error) -> io::Error {
    invalid(e.to_string())
}

impl Identity {
    pub fn new(key: SigningKey, token: String, domain: String) -> Identity {
        Identity { key, token, domain }
    }

    /// A client-style self-signed identity (cpk as base64 SPKI DER, `x5u` header, one minute
    /// expiry), for servers that do not require an authorization-service token.
    pub fn self_signed(key: SigningKey, domain: &str) -> io::Result<Identity> {
        let pk = auth::jwt::p384_x5u(key.verifying_key());
        let iat = now_unix();
        let token = auth::jwt::sign_es384(
            &serde_json::json!({ "x5u": pk }),
            &serde_json::json!({ "cpk": pk, "exp": iat + 60, "iat": iat }),
            &key,
        )
        .map_err(auth_err)?;
        Ok(Identity::new(key, token, domain.to_string()))
    }

    /// A server identity like BDS issues: self-signed, cpk as a JWK, domain `self`.
    pub fn server(key: SigningKey) -> io::Result<Identity> {
        let pk = auth::jwt::p384_x5u(key.verifying_key());
        let iat = now_unix();
        let token = auth::jwt::sign_es384(
            &serde_json::json!({ "x5u": pk }),
            &serde_json::json!({ "cpk": jwk(&key), "exp": iat + 60, "iat": iat }),
            &key,
        )
        .map_err(auth_err)?;
        Ok(Identity::new(key, token, "self".to_string()))
    }

    /// The base64 `a=identity` value binding this identity to `fingerprints`.
    pub fn assert(&self, fingerprints: &[(String, String)]) -> io::Result<String> {
        let payload = fingerprint_payload(fingerprints);
        let token = auth::jwt::sign_es384(&serde_json::Value::Null, &payload, &self.key)
            .map_err(auth_err)?;
        // Detached JWS: drop the payload part.
        let mut parts = token.split('.');
        let (h, _, s) = (parts.next(), parts.next(), parts.next());
        let detached = format!("{}..{}", h.unwrap_or(""), s.unwrap_or(""));
        let assertion = serde_json::to_string(&Assertion {
            fingerprints: detached,
            token: self.token.clone(),
        })?;
        let data = IdentityData {
            assertion,
            idp: Idp {
                domain: self.domain.clone(),
                protocol: "default".into(),
            },
        };
        Ok(auth::jwt::b64_encode(&serde_json::to_vec(&data)?))
    }
}

fn jwk(key: &SigningKey) -> serde_json::Value {
    let spki = auth::jwt::p384_spki_der(key.verifying_key());
    // The SPKI of a P-384 key ends with the 97-byte uncompressed point 0x04 || x || y.
    let point = &spki[spki.len() - 97..];
    serde_json::json!({
        "kty": "EC",
        "crv": "P-384",
        "x": auth::jwt::b64url_encode(&point[1..49]),
        "y": auth::jwt::b64url_encode(&point[49..97]),
    })
}

#[derive(Serialize)]
struct FingerprintPayload<'a> {
    fingerprint: Vec<FingerprintEntry<'a>>,
}

#[derive(Serialize)]
struct FingerprintEntry<'a> {
    algorithm: &'a str,
    digest: &'a str,
}

/// `{"fingerprint":[{"algorithm":"sha-256","digest":"AB:..."}]}`, the signed payload.
fn fingerprint_payload(fingerprints: &[(String, String)]) -> FingerprintPayload<'_> {
    FingerprintPayload {
        fingerprint: fingerprints
            .iter()
            .map(|(a, d)| FingerprintEntry {
                algorithm: a,
                digest: d,
            })
            .collect(),
    }
}

#[derive(Serialize, Deserialize)]
struct IdentityData {
    /// JSON text of [`Assertion`] (a string inside the JSON).
    assertion: String,
    idp: Idp,
}

#[derive(Serialize, Deserialize)]
struct Assertion {
    fingerprints: String,
    token: String,
}

#[derive(Serialize, Deserialize)]
struct Idp {
    domain: String,
    protocol: String,
}

/// A verified remote identity.
#[derive(Debug, Clone)]
pub struct PeerIdentity {
    /// SPKI DER of the key that signed the fingerprints (the token's `cpk`).
    pub public_key: Vec<u8>,
    /// The identity token (a multiplayer token for real clients; self-signed for servers).
    pub token: String,
    pub domain: String,
}

/// Verify a remote `a=identity` value against the description's fingerprints. The token's
/// `cpk` is trusted as the identity key (like go-nethernet's default verifiers); when
/// `self_signed` is set the token must also be signed by that key (server identities).
/// Bedrock servers must still check that the Login token carries the same key.
pub fn verify_identity(
    identity_b64: &str,
    fingerprints: &[(String, String)],
    self_signed: bool,
) -> io::Result<PeerIdentity> {
    let raw = auth::jwt::b64_decode(identity_b64).map_err(auth_err)?;
    let data: IdentityData =
        serde_json::from_slice(&raw).map_err(|e| invalid(format!("identity attribute: {e}")))?;
    let assertion: Assertion = serde_json::from_str(&data.assertion)
        .map_err(|e| invalid(format!("identity assertion: {e}")))?;
    if data.idp.protocol != "default" {
        return Err(invalid(format!(
            "identity protocol {:?}",
            data.idp.protocol
        )));
    }
    let claims: serde_json::Value = auth::jwt::decode_claims(&assertion.token).map_err(auth_err)?;
    let key = cpk(&claims["cpk"])?;
    if self_signed {
        auth::jwt::verify_es384(&assertion.token, &key).map_err(auth_err)?;
    } else if let Some(exp) = claims["exp"].as_i64()
        && exp + 60 < now_unix()
    {
        return Err(invalid("identity token expired"));
    }
    let mut parts = assertion.fingerprints.split('.');
    let (Some(h), Some(""), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid("fingerprint assertion is not a detached JWS"));
    };
    let payload = serde_json::to_vec(&fingerprint_payload(fingerprints))?;
    let attached = format!("{h}.{}.{s}", auth::jwt::b64url_encode(&payload));
    auth::jwt::verify_es384(&attached, &key)
        .map_err(|e| invalid(format!("fingerprint assertion: {e}")))?;
    Ok(PeerIdentity {
        public_key: auth::jwt::p384_spki_der(&key),
        token: assertion.token,
        domain: data.idp.domain,
    })
}

/// Decode a `cpk` claim: base64 SPKI DER (clients, older servers) or a JWK (servers 26.40+).
fn cpk(v: &serde_json::Value) -> io::Result<p384::ecdsa::VerifyingKey> {
    match v {
        serde_json::Value::String(s) => auth::jwt::parse_x5u(s).map_err(auth_err),
        serde_json::Value::Object(m) => {
            if m.get("crv").and_then(|c| c.as_str()) != Some("P-384") {
                return Err(invalid("cpk JWK is not a P-384 key"));
            }
            let coord = |k: &str| -> io::Result<Vec<u8>> {
                let s = m
                    .get(k)
                    .and_then(|x| x.as_str())
                    .ok_or_else(|| invalid(format!("cpk JWK without {k}")))?;
                auth::jwt::b64url_decode(s).map_err(auth_err)
            };
            let mut point = vec![4u8];
            point.extend(coord("x")?);
            point.extend(coord("y")?);
            auth::jwt::parse_p384_public_key(&point).map_err(auth_err)
        }
        _ => Err(invalid("identity token without a cpk claim")),
    }
}

/// A fresh P-384 key from the OS RNG.
pub fn generate_key() -> io::Result<SigningKey> {
    auth::jwt::generate_p384().map_err(|e| io::Error::other(e.to_string()))
}

/// A random u64 from the OS RNG (connection ids, network ids, session ids).
pub fn random_u64() -> u64 {
    let mut b = [0u8; 8];
    // The OS RNG does not fail on supported platforms; fall back to time if it ever does.
    if getrandom::fill(&mut b).is_err() {
        return std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
    }
    u64::from_le_bytes(b) & (u64::MAX >> 1) | 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_round_trip() {
        let s = Signal::new(SignalType::Offer, 1234567890123, "v=0\r\ns=- x y\r\n");
        let text = s.encode();
        assert_eq!(text, "CONNECTREQUEST 1234567890123 v=0\r\ns=- x y\r\n");
        let back = Signal::decode(&text, "42").unwrap();
        assert_eq!(back.typ, SignalType::Offer);
        assert_eq!(back.connection_id, 1234567890123);
        assert_eq!(back.data, s.data);
        assert_eq!(back.network_id, "42");
    }

    #[test]
    fn signal_decode_rules() {
        assert!(Signal::decode("CONNECTREQUEST 12", "").is_err());
        assert!(Signal::decode("HELLO 1 x", "").is_err());
        // Decimal prefix, as vanilla accepts.
        assert_eq!(
            Signal::decode("CANDIDATEADD 77abc data", "")
                .unwrap()
                .connection_id,
            77
        );
        let e = Signal::decode("CONNECTERROR 5 37", "").unwrap();
        assert_eq!(e.error_code().unwrap(), ErrorCode::IDENTITY_NOT_ALLOWED);
        assert_eq!(
            Signal::decode("CONNECTERROR 5 -3x", "")
                .unwrap()
                .error_code()
                .unwrap(),
            ErrorCode(-3)
        );
        assert!(Signal::decode("CONNECTERROR 5 abc", "").is_err());
        assert!(Signal::decode("CONNECTERROR 5 99999999999", "").is_err());
        assert_eq!(
            Signal::error(9, ErrorCode::ICE).encode(),
            "CONNECTERROR 9 5"
        );
        assert_eq!(ErrorCode(37).name(), "IdentityNotAllowed");
    }

    #[test]
    fn candidate_parse_and_format() {
        let line = "candidate:3712458364 1 udp 2122260223 192.168.1.5 19140 typ host generation 0 ufrag Ab12 network-id 1 network-cost 10";
        let c = Candidate::parse(line).unwrap();
        assert_eq!(c.address, "192.168.1.5");
        assert_eq!(c.port, 19140);
        assert_eq!(c.typ, "host");
        assert!(c.usable());
        assert_eq!(
            c.format("Ab12", 0),
            "candidate:3712458364 1 udp 2122260223 192.168.1.5 19140 typ host generation 0 ufrag Ab12 network-id 0 network-cost 0"
        );
        assert_eq!(
            c.to_webrtc(),
            "candidate:3712458364 1 udp 2122260223 192.168.1.5 19140 typ host"
        );

        let srflx = Candidate::parse(
            "a=candidate:1 1 UDP 1686052607 1.2.3.4 5000 typ srflx raddr 10.0.0.2 rport 6000 generation 0",
        )
        .unwrap();
        assert_eq!(srflx.related, Some(("10.0.0.2".into(), 6000)));
        assert!(
            srflx
                .format("u", 2)
                .contains("raddr 10.0.0.2 rport 6000 generation 0")
        );

        let mdns = Candidate::parse("candidate:1 1 udp 1 abc.local 5 typ host").unwrap();
        assert!(!mdns.usable());
        let tcp =
            Candidate::parse("candidate:1 1 tcp 1 1.2.3.4 9 typ host tcptype active").unwrap();
        assert!(!tcp.usable());
        assert_eq!(tcp.tcp_type.as_deref(), Some("active"));
        assert!(Candidate::parse("candidate:1 1 udp").is_err());
    }

    fn sample_desc() -> Description {
        Description {
            ufrag: "ufrg".into(),
            pwd: "password-password-pw".into(),
            fingerprints: vec![("sha-256".into(), "AA:BB:CC".into())],
            setup: "actpass".into(),
            mid: "0".into(),
            sctp_port: 5000,
            max_message_size: 262144,
            candidates: vec![],
            identity: None,
        }
    }

    #[test]
    fn sdp_encode_parse_round_trip() {
        let cands = vec![
            Candidate::parse("candidate:1 1 udp 2122260223 fe80::1 1000 typ host").unwrap(),
            Candidate::parse("candidate:2 1 udp 2122194687 192.168.1.5 2000 typ host").unwrap(),
        ];
        let sdp = encode_description(&sample_desc(), &cands, Some("aWQ="), 77);
        assert!(sdp.starts_with("v=0\r\no=- 77 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n"));
        // IPv4 is preferred for the default candidate.
        assert!(sdp.contains(
            "m=application 2000 UDP/DTLS/SCTP webrtc-datachannel\r\nc=IN IP4 192.168.1.5\r\n"
        ));
        assert!(sdp.contains("a=candidate:1 1 udp 2122260223 fe80::1 1000 typ host generation 0 ufrag ufrg network-id 0 network-cost 0\r\n"));
        assert!(sdp.contains("a=ice-options:trickle\r\n"));
        let d = parse_description(&sdp).unwrap();
        assert_eq!(d.ufrag, "ufrg");
        assert_eq!(d.fingerprints, sample_desc().fingerprints);
        assert_eq!(d.candidates.len(), 2);
        assert_eq!(d.identity.as_deref(), Some("aWQ="));
        assert_eq!(d.max_message_size, 262144);

        let no_cands = encode_description(&sample_desc(), &[], None, 1);
        assert!(
            no_cands.contains(
                "m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\nc=IN IP4 0.0.0.0\r\n"
            )
        );
        assert!(!strip_candidates(&sdp).contains("a=candidate"));
    }

    #[test]
    fn sdp_parse_rejects_incomplete() {
        let sdp = encode_description(&sample_desc(), &[], None, 1);
        assert!(parse_description(&sdp.replace("a=setup:actpass\r\n", "")).is_err());
        assert!(parse_description(&sdp.replace("a=max-message-size:262144\r\n", "")).is_err());
        assert!(parse_description(&sdp.replace("a=setup:actpass", "a=setup:bogus")).is_err());
        let two = format!("{sdp}m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n");
        assert!(parse_description(&two).is_err());
        // Session-level fingerprint is accepted.
        let moved = sdp
            .replace("a=fingerprint:sha-256 AA:BB:CC\r\n", "")
            .replace("t=0 0\r\n", "t=0 0\r\na=fingerprint:sha-256 AA:BB:CC\r\n");
        assert_eq!(
            parse_description(&moved).unwrap().fingerprints,
            sample_desc().fingerprints
        );
    }

    #[test]
    fn identity_assert_and_verify() {
        let fps = vec![("sha-256".to_string(), "01:02:03".to_string())];
        let server = Identity::server(generate_key().unwrap()).unwrap();
        let attr = server.assert(&fps).unwrap();
        let peer = verify_identity(&attr, &fps, true).unwrap();
        assert_eq!(peer.domain, "self");
        assert_eq!(
            peer.public_key,
            auth::jwt::p384_spki_der(server.key.verifying_key())
        );
        // A different fingerprint does not verify.
        let other = vec![("sha-256".to_string(), "01:02:04".to_string())];
        assert!(verify_identity(&attr, &other, true).is_err());

        let client = Identity::self_signed(generate_key().unwrap(), "https://example/").unwrap();
        let attr = client.assert(&fps).unwrap();
        let peer = verify_identity(&attr, &fps, false).unwrap();
        assert_eq!(peer.domain, "https://example/");
        // The JWK form round-trips through cpk().
        let k = cpk(&jwk(&client.key)).unwrap();
        assert_eq!(&k, client.key.verifying_key());
    }
}
