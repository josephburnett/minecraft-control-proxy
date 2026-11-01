//! The negotiation state machine shared by the dialer and the listener.
//!
//! ```text
//! dialer                                  listener
//!   create PC + both data channels
//!   createOffer / setLocalDescription
//!   [non-trickle: gather all candidates]
//!   CONNECTREQUEST (game-shaped SDP) ---->  parse, verify identity
//!                                           setRemoteDescription, createAnswer
//!                                           [non-trickle: gather all candidates]
//!                    <-------------------   CONNECTRESPONSE (game-shaped SDP + identity)
//!   [trickle: CANDIDATEADD <-> CANDIDATEADD as each side gathers]
//!   ICE -> DTLS -> SCTP -> DCEP open of ReliableDataChannel / UnreliableDataChannel
//! ```
//!
//! Either side may answer with `CONNECTERROR <code>` at any point. The SDP each side sends is
//! re-encoded from webrtc-rs's own local description into the exact shape vanilla emits
//! ([`signal::encode_description`]); remote SDP is handed to webrtc-rs with its candidate
//! lines removed, and usable candidates are added one by one.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::mpsc;
use tokio::time::Instant;
use webrtc::peer_connection::{
    RTCIceCandidateInit, RTCIceConnectionState, RTCPeerConnectionState, RTCSessionDescription,
};

use crate::peer::{self, Dc, Pc, PcEvent, PeerConfig, rtc_err};
use crate::segment::{MAX_MESSAGE_SIZE, Reassembler};
use crate::signal::{
    self, Candidate, Description, ErrorCode, Identity, PeerIdentity, Signal, SignalType,
};

/// A channel that carries signals to one remote network.
#[async_trait::async_trait]
pub(crate) trait Signaling: Send + Sync + 'static {
    /// Deliver `signal` to `signal.network_id`. Replies arrive on the negotiation's inbox.
    async fn signal(&self, signal: Signal) -> io::Result<()>;
    /// Whether candidates may be trickled (`CANDIDATEADD`); otherwise they go in the SDP.
    fn trickle(&self) -> bool;
}

pub(crate) type SignalingRef = Arc<dyn Signaling>;

/// What a data-channel pump delivers.
pub(crate) enum DcEvent {
    Open,
    Payload(Vec<u8>),
    Closed(String),
}

/// Bound on reassembled payloads queued per connection before the reader applies
/// backpressure to the SCTP stream.
pub(crate) const RECV_QUEUE: usize = 256;
const UNRELIABLE_QUEUE: usize = 64;

/// Forward one data channel's events, reassembling segments (reliable) or stripping the
/// zero prefix (unreliable). Ends when the channel closes.
pub(crate) fn pump(dc: Dc, reliable: bool) -> mpsc::Receiver<DcEvent> {
    let (tx, rx) = mpsc::channel(if reliable {
        RECV_QUEUE
    } else {
        UNRELIABLE_QUEUE
    });
    tokio::spawn(async move {
        let mut reassembler = Reassembler::new();
        let reason = loop {
            let Some(event) = dc.poll().await else {
                break "data channel closed".to_string();
            };
            use webrtc::data_channel::DataChannelEvent as E;
            match event {
                E::OnOpen => {
                    if tx.send(DcEvent::Open).await.is_err() {
                        return;
                    }
                }
                E::OnMessage(msg) => {
                    if reliable {
                        match reassembler.push(&msg.data) {
                            Ok(Some(payload)) => {
                                if tx.send(DcEvent::Payload(payload)).await.is_err() {
                                    return;
                                }
                            }
                            Ok(None) => {}
                            Err(e) => break format!("ReliableDataChannel: {e}"),
                        }
                    } else if msg.data.len() >= 2 && msg.data[0] == 0 {
                        // Unreliable messages are never segmented; drop when the reader lags.
                        let _ = tx.try_send(DcEvent::Payload(msg.data[1..].to_vec()));
                    } else {
                        log::debug!("nethernet: dropping malformed UnreliableDataChannel message");
                    }
                }
                E::OnClose => break "closed by peer".to_string(),
                _ => {}
            }
        };
        if reliable {
            let _ = dc.close().await;
        }
        let _ = tx.send(DcEvent::Closed(reason)).await;
    });
    rx
}

/// A negotiated connection whose `ReliableDataChannel` is open.
pub(crate) struct Negotiated {
    pub pc: Pc,
    pub events: mpsc::UnboundedReceiver<PcEvent>,
    pub reliable: Dc,
    pub reliable_rx: mpsc::Receiver<DcEvent>,
    pub unreliable: Option<(Dc, mpsc::Receiver<DcEvent>)>,
    pub inbox: mpsc::Receiver<Signal>,
    pub trickle: Trickle,
    pub peer_identity: Option<PeerIdentity>,
    pub mid: String,
}

/// Sends local candidates as `CANDIDATEADD` signals (trickle ICE only).
#[derive(Clone)]
pub(crate) struct Trickle {
    pub signaling: SignalingRef,
    pub enabled: bool,
    pub connection_id: u64,
    pub network_id: String,
    pub ufrag: String,
    pub index: Arc<AtomicUsize>,
}

impl Trickle {
    pub fn send(&self, c: &Candidate) {
        if !self.enabled || !c.usable() {
            return;
        }
        let data = c.format(&self.ufrag, self.index.fetch_add(1, Ordering::Relaxed));
        let mut s = Signal::new(SignalType::Candidate, self.connection_id, data);
        s.network_id = self.network_id.clone();
        let signaling = self.signaling.clone();
        tokio::spawn(async move {
            if let Err(e) = signaling.signal(s).await {
                log::debug!("nethernet: signal candidate: {e}");
            }
        });
    }
}

/// Add one remote candidate to the peer connection if it is usable here.
pub(crate) async fn add_candidate(pc: &Pc, mid: &str, line: &str) -> io::Result<()> {
    let c = Candidate::parse(line)?;
    if !c.usable() {
        log::debug!("nethernet: ignoring remote candidate {line:?}");
        return Ok(());
    }
    pc.add_ice_candidate(RTCIceCandidateInit {
        candidate: c.to_webrtc(),
        sdp_mid: Some(mid.to_string()),
        sdp_mline_index: Some(0),
        ..Default::default()
    })
    .await
    .map_err(|e| rtc_err("add remote candidate", e))
}

/// Our local description in the game's shape, plus the candidates to embed (non-trickle).
async fn local_description(
    pc: &Pc,
    mid: Option<&str>,
    gathered: &[Candidate],
    identity: &Identity,
) -> io::Result<(String, Description)> {
    let local = pc
        .local_description()
        .await
        .ok_or_else(|| io::Error::other("no local description"))?;
    let mut d = signal::parse_description(&local.sdp)
        .or_else(|_| parse_partial(&local.sdp))
        .map_err(|e| io::Error::other(format!("local description: {e}")))?;
    if let Some(mid) = mid {
        d.mid = mid.to_string();
    }
    if d.mid.is_empty() {
        d.mid = "0".into();
    }
    d.sctp_port = 5000;
    d.max_message_size = MAX_MESSAGE_SIZE;
    let identity_attr = identity.assert(&d.fingerprints)?;
    let sdp = signal::encode_description(&d, gathered, Some(&identity_attr), signal::random_u64());
    Ok((sdp, d))
}

/// webrtc-rs may omit `max-message-size` in its own SDP; fill it in before validation.
fn parse_partial(sdp: &str) -> io::Result<Description> {
    let patched = format!(
        "{}\r\na=max-message-size:{MAX_MESSAGE_SIZE}\r\n",
        sdp.trim_end_matches(['\r', '\n'])
    );
    signal::parse_description(&patched)
}

/// Wait for ICE gathering to finish (non-trickle), collecting usable candidates.
async fn gather(
    events: &mut mpsc::UnboundedReceiver<PcEvent>,
    deferred: &mut VecDeque<PcEvent>,
    deadline: Instant,
) -> Vec<Candidate> {
    let gather_deadline = deadline.min(Instant::now() + std::time::Duration::from_secs(5));
    let mut out = Vec::new();
    loop {
        match tokio::time::timeout_at(gather_deadline, events.recv()).await {
            Ok(Some(PcEvent::Candidate(c))) => {
                if c.usable() {
                    out.push(c);
                }
            }
            Ok(Some(PcEvent::GatheringComplete)) | Ok(None) => break,
            Ok(Some(other)) => deferred.push_back(other),
            Err(_) => {
                log::debug!(
                    "nethernet: ICE gathering did not complete; using {} candidates",
                    out.len()
                );
                break;
            }
        }
    }
    out
}

fn timeout_err(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("nethernet: timed out {what}"),
    )
}

fn remote_error(s: &Signal) -> io::Error {
    let code = s.error_code().unwrap_or(ErrorCode::GENERIC_FAILURE);
    io::Error::new(
        io::ErrorKind::ConnectionRefused,
        format!("nethernet: remote peer reported connection failure, code {code}"),
    )
}

fn terminal_state(ev: &PcEvent) -> Option<io::Error> {
    match ev {
        PcEvent::State(RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed) => {
            Some(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "nethernet: peer connection failed",
            ))
        }
        PcEvent::Ice(RTCIceConnectionState::Failed) => Some(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "nethernet: ICE failed (no reachable candidate pair)",
        )),
        _ => None,
    }
}

pub(crate) struct DialParams {
    pub connection_id: u64,
    pub network_id: String,
    pub identity: Identity,
    pub peer: PeerConfig,
    pub deadline: Instant,
    pub require_server_identity: bool,
}

/// Dial: offer, wait for the answer, exchange candidates, wait for `ReliableDataChannel`.
pub(crate) async fn dial(
    signaling: SignalingRef,
    mut inbox: mpsc::Receiver<Signal>,
    p: DialParams,
) -> io::Result<Negotiated> {
    let (pc, mut events) = peer::new_peer(&p.peer).await?;
    let result = dial_inner(&signaling, &mut inbox, &pc, &mut events, &p).await;
    match result {
        Ok((reliable, reliable_rx, unreliable, trickle, peer_identity, mid)) => Ok(Negotiated {
            pc,
            events,
            reliable,
            reliable_rx,
            unreliable,
            inbox,
            trickle,
            peer_identity,
            mid,
        }),
        Err((code, e)) => {
            if let Some(code) = code {
                let mut s = Signal::error(p.connection_id, code);
                s.network_id = p.network_id.clone();
                let sig = signaling.clone();
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), sig.signal(s))
                        .await;
                });
            }
            let _ = pc.close().await;
            Err(e)
        }
    }
}

type DialOk = (
    Dc,
    mpsc::Receiver<DcEvent>,
    Option<(Dc, mpsc::Receiver<DcEvent>)>,
    Trickle,
    Option<PeerIdentity>,
    String,
);

async fn dial_inner(
    signaling: &SignalingRef,
    inbox: &mut mpsc::Receiver<Signal>,
    pc: &Pc,
    events: &mut mpsc::UnboundedReceiver<PcEvent>,
    p: &DialParams,
) -> Result<DialOk, (Option<ErrorCode>, io::Error)> {
    let fail = |code: Option<ErrorCode>| move |e: io::Error| (code, e);
    let t0 = Instant::now();
    let (reliable, unreliable) = peer::create_channels(pc).await.map_err(fail(None))?;
    let mut reliable_rx = pump(reliable.clone(), true);
    let unreliable_rx = pump(unreliable.clone(), false);
    let offer = pc
        .create_offer(None)
        .await
        .map_err(|e| rtc_err("create offer", e))
        .map_err(fail(None))?;
    pc.set_local_description(offer)
        .await
        .map_err(|e| rtc_err("set local description", e))
        .map_err(fail(None))?;

    let trickle_enabled = signaling.trickle();
    let mut deferred = VecDeque::new();
    let gathered = if trickle_enabled {
        Vec::new()
    } else {
        gather(events, &mut deferred, p.deadline).await
    };
    let (sdp, local) = local_description(pc, None, &gathered, &p.identity)
        .await
        .map_err(fail(None))?;
    let trickle = Trickle {
        signaling: signaling.clone(),
        enabled: trickle_enabled,
        connection_id: p.connection_id,
        network_id: p.network_id.clone(),
        ufrag: local.ufrag.clone(),
        index: Arc::new(AtomicUsize::new(0)),
    };
    let mut offer = Signal::new(SignalType::Offer, p.connection_id, sdp);
    offer.network_id = p.network_id.clone();
    log::debug!(
        "nethernet: dial {} conn {}: sending offer ({} inline candidates) at {:?}",
        p.network_id,
        p.connection_id,
        gathered.len(),
        t0.elapsed()
    );
    tokio::time::timeout_at(p.deadline, signaling.signal(offer))
        .await
        .map_err(|_| (None, timeout_err("sending the offer")))?
        .map_err(fail(None))?;

    let mut answered = false;
    let mut peer_identity = None;
    let mut pending_candidates: Vec<String> = Vec::new();
    // Events that arrived while gathering.
    for ev in deferred.drain(..) {
        if let Some(e) = terminal_state(&ev) {
            return Err((Some(ErrorCode::ICE), e));
        }
    }
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(p.deadline) => {
                let code = if answered {
                    ErrorCode::INACTIVITY_TIMEOUT
                } else {
                    ErrorCode::NEGOTIATION_TIMEOUT_WAITING_FOR_RESPONSE
                };
                return Err((Some(code), timeout_err(if answered {
                    "establishing the WebRTC transports"
                } else {
                    "waiting for the answer"
                })));
            }
            ev = events.recv() => {
                let Some(ev) = ev else {
                    return Err((None, io::Error::other("peer connection gone")));
                };
                if let PcEvent::Candidate(c) = &ev {
                    trickle.send(c);
                }
                if let PcEvent::DataChannel(_) = &ev {
                    return Err((None, io::Error::other("server opened a data channel")));
                }
                if let PcEvent::Ice(state) = &ev {
                    log::debug!("nethernet: dial conn {}: ICE {state} at {:?}", p.connection_id, t0.elapsed());
                }
                if let Some(e) = terminal_state(&ev) {
                    return Err((Some(ErrorCode::ICE), e));
                }
            }
            s = inbox.recv() => {
                let Some(s) = s else {
                    return Err((None, io::Error::other("signaling channel closed")));
                };
                match s.typ {
                    SignalType::Answer if !answered => {
                        let remote = signal::parse_description(&s.data)
                            .map_err(fail(Some(ErrorCode::FAILED_TO_SET_REMOTE_DESCRIPTION)))?;
                        match &remote.identity {
                            Some(id) => {
                                let verified = signal::verify_identity(id, &remote.fingerprints, true)
                                    .map_err(fail(Some(ErrorCode::IDENTITY_NOT_ALLOWED)))?;
                                peer_identity = Some(verified);
                            }
                            None if p.require_server_identity => {
                                return Err((
                                    Some(ErrorCode::IDENTITY_NOT_ALLOWED),
                                    signal::invalid("answer has no identity assertion"),
                                ));
                            }
                            None => log::warn!("nethernet: answer without identity assertion"),
                        }
                        let desc = RTCSessionDescription::answer(signal::strip_candidates(&s.data))
                            .map_err(|e| rtc_err("answer", e))
                            .map_err(fail(Some(ErrorCode::FAILED_TO_SET_REMOTE_DESCRIPTION)))?;
                        pc.set_remote_description(desc)
                            .await
                            .map_err(|e| rtc_err("set remote description", e))
                            .map_err(fail(Some(ErrorCode::FAILED_TO_SET_REMOTE_DESCRIPTION)))?;
                        answered = true;
                        for c in remote.candidates.iter().chain(pending_candidates.iter()) {
                            if let Err(e) = add_candidate(pc, &local.mid, c).await {
                                log::debug!("nethernet: {e}");
                            }
                        }
                        pending_candidates.clear();
                        log::debug!(
                            "nethernet: dial {} conn {}: answer applied ({} inline candidates) at {:?}",
                            p.network_id, p.connection_id, remote.candidates.len(), t0.elapsed()
                        );
                    }
                    SignalType::Candidate => {
                        if answered {
                            if let Err(e) = add_candidate(pc, &local.mid, &s.data).await {
                                log::debug!("nethernet: {e}");
                            }
                        } else {
                            pending_candidates.push(s.data);
                        }
                    }
                    SignalType::Error => return Err((None, remote_error(&s))),
                    _ => log::debug!("nethernet: ignoring unexpected {} signal", s.typ),
                }
            }
            ev = reliable_rx.recv() => {
                match ev {
                    Some(DcEvent::Open) => {
                        log::debug!(
                            "nethernet: dial {} conn {}: ReliableDataChannel open at {:?}",
                            p.network_id, p.connection_id, t0.elapsed()
                        );
                        break;
                    }
                    Some(DcEvent::Payload(_)) => {}
                    Some(DcEvent::Closed(_)) | None => {
                        return Err((
                            Some(ErrorCode::DATA_CHANNEL_CLOSED),
                            io::Error::other("ReliableDataChannel closed before opening"),
                        ));
                    }
                }
            }
        }
    }
    Ok((
        reliable,
        reliable_rx,
        Some((unreliable, unreliable_rx)),
        trickle,
        peer_identity,
        local.mid,
    ))
}

pub(crate) struct AcceptParams {
    pub identity: Identity,
    pub allow_anonymous: bool,
    pub peer: PeerConfig,
    pub deadline: Instant,
}

/// Answer an offer and wait until the client's `ReliableDataChannel` (and, briefly,
/// `UnreliableDataChannel`) is open.
pub(crate) async fn accept(
    offer: Signal,
    signaling: SignalingRef,
    mut inbox: mpsc::Receiver<Signal>,
    p: AcceptParams,
) -> io::Result<Negotiated> {
    let connection_id = offer.connection_id;
    let network_id = offer.network_id.clone();
    let mut pc_slot = None;
    let result = accept_inner(&offer, &signaling, &mut inbox, &p, &mut pc_slot).await;
    match result {
        Ok(n) => Ok(Negotiated { inbox, ..n }),
        Err((code, e)) => {
            if let Some(code) = code {
                let mut s = Signal::error(connection_id, code);
                s.network_id = network_id;
                let _ =
                    tokio::time::timeout(std::time::Duration::from_secs(2), signaling.signal(s))
                        .await;
            }
            if let Some(pc) = pc_slot {
                let _ = pc.close().await;
            }
            Err(e)
        }
    }
}

async fn accept_inner(
    offer: &Signal,
    signaling: &SignalingRef,
    inbox: &mut mpsc::Receiver<Signal>,
    p: &AcceptParams,
    pc_slot: &mut Option<Pc>,
) -> Result<Negotiated, (Option<ErrorCode>, io::Error)> {
    let fail = |code: ErrorCode| move |e: io::Error| (Some(code), e);
    let remote = signal::parse_description(&offer.data)
        .map_err(fail(ErrorCode::FAILED_TO_SET_REMOTE_DESCRIPTION))?;
    let peer_identity = match &remote.identity {
        Some(id) => Some(
            signal::verify_identity(id, &remote.fingerprints, false)
                .map_err(fail(ErrorCode::IDENTITY_NOT_ALLOWED))?,
        ),
        None if p.allow_anonymous => None,
        None => {
            return Err((
                Some(ErrorCode::IDENTITY_NOT_ALLOWED),
                signal::invalid("offer without identity assertion (anonymous peers not allowed)"),
            ));
        }
    };
    let (pc, mut events) = peer::new_peer(&p.peer)
        .await
        .map_err(fail(ErrorCode::FAILED_TO_CREATE_PEER_CONNECTION))?;
    *pc_slot = Some(pc.clone());
    let desc = RTCSessionDescription::offer(signal::strip_candidates(&offer.data))
        .map_err(|e| rtc_err("offer", e))
        .map_err(fail(ErrorCode::FAILED_TO_SET_REMOTE_DESCRIPTION))?;
    pc.set_remote_description(desc)
        .await
        .map_err(|e| rtc_err("set remote description", e))
        .map_err(fail(ErrorCode::FAILED_TO_SET_REMOTE_DESCRIPTION))?;
    for c in &remote.candidates {
        if let Err(e) = add_candidate(&pc, &remote.mid, c).await {
            log::debug!("nethernet: {e}");
        }
    }
    let answer = pc
        .create_answer(None)
        .await
        .map_err(|e| rtc_err("create answer", e))
        .map_err(fail(ErrorCode::FAILED_TO_CREATE_ANSWER))?;
    pc.set_local_description(answer)
        .await
        .map_err(|e| rtc_err("set local description", e))
        .map_err(fail(ErrorCode::FAILED_TO_SET_LOCAL_DESCRIPTION))?;

    let trickle_enabled = signaling.trickle();
    let mut deferred = VecDeque::new();
    let gathered = if trickle_enabled {
        Vec::new()
    } else {
        let g = gather(&mut events, &mut deferred, p.deadline).await;
        if g.is_empty() {
            return Err((
                Some(ErrorCode::ICE),
                io::Error::other("no local ICE candidates were gathered"),
            ));
        }
        g
    };
    let (sdp, local) = local_description(&pc, Some(&remote.mid), &gathered, &p.identity)
        .await
        .map_err(fail(ErrorCode::FAILED_TO_CREATE_ANSWER))?;
    let trickle = Trickle {
        signaling: signaling.clone(),
        enabled: trickle_enabled,
        connection_id: offer.connection_id,
        network_id: offer.network_id.clone(),
        ufrag: local.ufrag.clone(),
        index: Arc::new(AtomicUsize::new(0)),
    };
    let mut answer = Signal::new(SignalType::Answer, offer.connection_id, sdp);
    answer.network_id = offer.network_id.clone();
    tokio::time::timeout_at(p.deadline, signaling.signal(answer))
        .await
        .map_err(|_| (None, timeout_err("sending the answer")))?
        .map_err(|e| (None, e))?;

    let mut reliable: Option<(Dc, mpsc::Receiver<DcEvent>)> = None;
    let mut unreliable: Option<(Dc, mpsc::Receiver<DcEvent>)> = None;
    let mut reliable_open = false;
    let mut unreliable_open = false;
    let mut grace: Option<Instant> = None;
    let mut inbox_open = true;
    let mut queue: VecDeque<PcEvent> = deferred;
    loop {
        // Process queued events first.
        while let Some(ev) = queue.pop_front() {
            match ev {
                PcEvent::Candidate(c) => trickle.send(&c),
                PcEvent::DataChannel(dc) => match peer::classify(&dc).await {
                    Some(true) if reliable.is_none() => {
                        reliable = Some((dc.clone(), pump(dc, true)));
                    }
                    Some(false) if unreliable.is_none() => {
                        unreliable = Some((dc.clone(), pump(dc, false)));
                    }
                    _ => {
                        let label = dc.label().await.unwrap_or_default();
                        return Err((
                            Some(ErrorCode::INVALID_ARGUMENT),
                            signal::invalid(format!("invalid data channel opened: {label:?}")),
                        ));
                    }
                },
                other => {
                    if let Some(e) = terminal_state(&other) {
                        return Err((Some(ErrorCode::ICE), e));
                    }
                }
            }
        }
        if reliable_open && (unreliable_open || grace.is_some_and(|g| Instant::now() >= g)) {
            break;
        }
        let wake = grace.unwrap_or(p.deadline).min(p.deadline);
        tokio::select! {
            _ = tokio::time::sleep_until(wake) => {
                if reliable_open {
                    break;
                }
                return Err((
                    Some(ErrorCode::NEGOTIATION_TIMEOUT_WAITING_FOR_ACCEPT),
                    timeout_err("waiting for the client's data channels"),
                ));
            }
            ev = events.recv() => match ev {
                Some(ev) => queue.push_back(ev),
                None => return Err((None, io::Error::other("peer connection gone"))),
            },
            s = inbox.recv(), if inbox_open => match s {
                Some(s) if s.typ == SignalType::Candidate => {
                    if let Err(e) = add_candidate(&pc, &remote.mid, &s.data).await {
                        log::debug!("nethernet: {e}");
                    }
                }
                Some(s) if s.typ == SignalType::Error => return Err((None, remote_error(&s))),
                Some(s) => log::debug!("nethernet: ignoring unexpected {} signal", s.typ),
                // Non-trickle transports (HTTP) close the inbox after the answer.
                None => inbox_open = false,
            },
            // Stop reading the reliable pump at `Open`: anything after it is game data that
            // the connection's reader must see.
            ev = recv_opt(&mut reliable), if !reliable_open => match ev {
                Some(DcEvent::Open) => {
                    reliable_open = true;
                    grace.get_or_insert(Instant::now() + std::time::Duration::from_millis(500));
                }
                Some(DcEvent::Payload(_)) => {}
                Some(DcEvent::Closed(r)) => {
                    return Err((None, io::Error::other(format!("ReliableDataChannel closed: {r}"))));
                }
                None => return Err((None, io::Error::other("ReliableDataChannel closed"))),
            },
            ev = recv_opt(&mut unreliable), if !unreliable_open => match ev {
                Some(DcEvent::Open) => unreliable_open = true,
                Some(DcEvent::Payload(_)) => {}
                // Closed: stop waiting for it.
                Some(DcEvent::Closed(_)) | None => unreliable_open = true,
            },
        }
    }
    let (reliable, reliable_rx) = reliable.expect("reliable channel open");
    Ok(Negotiated {
        pc,
        events,
        reliable,
        reliable_rx,
        unreliable,
        inbox: mpsc::channel(1).1,
        trickle,
        peer_identity,
        mid: remote.mid,
    })
}

/// Receive from an optional pump; pending forever when absent.
async fn recv_opt(slot: &mut Option<(Dc, mpsc::Receiver<DcEvent>)>) -> Option<DcEvent> {
    match slot {
        Some((_, rx)) => rx.recv().await,
        None => std::future::pending().await,
    }
}
