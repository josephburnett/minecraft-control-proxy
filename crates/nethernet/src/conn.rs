//! An established NetherNet connection: segmentation on send, reassembly on receive, close
//! propagation, and transport statistics.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use bytes::BytesMut;
use tokio::sync::{mpsc, watch};
use webrtc::peer_connection::{RTCPeerConnectionState, RTCStatsReportEntry, StatsSelector};

use crate::negotiate::{self, DcEvent, Negotiated, Trickle};
use crate::peer::{Dc, Pc, PcEvent};
use crate::segment::{self, DEFAULT_SEGMENT_SIZE};
use crate::signal::{PeerIdentity, SignalType};

/// How long `close` waits for queued reliable data to be acknowledged.
pub(crate) const CLOSE_LINGER: Duration = Duration::from_secs(2);

/// Which data channel a payload travels on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reliability {
    /// `ReliableDataChannel`: ordered, reliable, segmented. Carries the game stream.
    Reliable,
    /// `UnreliableDataChannel`: unordered, no retransmits, one message per payload.
    Unreliable,
}

pub(crate) struct Inner {
    pc: Pc,
    reliable: Dc,
    unreliable: Option<Dc>,
    rx: tokio::sync::Mutex<mpsc::Receiver<DcEvent>>,
    unreliable_rx: tokio::sync::Mutex<Option<mpsc::Receiver<DcEvent>>>,
    send_lock: tokio::sync::Mutex<()>,
    segment_size: AtomicUsize,
    closed: AtomicBool,
    close_reason: Mutex<Option<(io::ErrorKind, String)>>,
    closed_tx: watch::Sender<bool>,
    rtt_micros: AtomicU64,
    peer_addr: Mutex<Option<SocketAddr>>,
    peer_identity: Option<PeerIdentity>,
    connection_id: u64,
    network_id: String,
    on_close: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Inner {
    fn mark_closed(&self, kind: io::ErrorKind, reason: String) -> bool {
        if self.closed.swap(true, Ordering::SeqCst) {
            return false;
        }
        log::debug!(
            "nethernet: connection {} ({}) closed: {reason}",
            self.connection_id,
            self.network_id
        );
        *self.close_reason.lock().unwrap() = Some((kind, reason));
        let _ = self.closed_tx.send(true);
        if let Some(f) = self.on_close.lock().unwrap().take() {
            f();
        }
        true
    }

    fn closed_error(&self) -> io::Error {
        match &*self.close_reason.lock().unwrap() {
            Some((kind, reason)) => {
                io::Error::new(*kind, format!("nethernet: connection closed: {reason}"))
            }
            None => io::Error::new(io::ErrorKind::NotConnected, "nethernet: connection closed"),
        }
    }

    async fn shutdown(&self) {
        let _ = self.reliable.close().await;
        if let Some(u) = &self.unreliable {
            let _ = u.close().await;
        }
        let _ = self.pc.close().await;
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(f) = self.on_close.lock().unwrap().take() {
            f();
        }
        let pc = self.pc.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let _ = pc.close().await;
            });
        }
    }
}

pub(crate) async fn establish(
    n: Negotiated,
    connection_id: u64,
    network_id: String,
    on_close: Option<Box<dyn FnOnce() + Send>>,
) -> Arc<Inner> {
    let segment_size = match n.pc.sctp().await {
        Some(sctp) => match sctp.max_message_size().await {
            Ok(m) if m > 1 => (m - 1) as usize,
            _ => DEFAULT_SEGMENT_SIZE,
        },
        None => DEFAULT_SEGMENT_SIZE,
    };
    let (closed_tx, closed_rx) = watch::channel(false);
    let (unreliable, unreliable_rx) = match n.unreliable {
        Some((dc, rx)) => (Some(dc), Some(rx)),
        None => (None, None),
    };
    let inner = Arc::new(Inner {
        pc: n.pc.clone(),
        reliable: n.reliable,
        unreliable,
        rx: tokio::sync::Mutex::new(n.reliable_rx),
        unreliable_rx: tokio::sync::Mutex::new(unreliable_rx),
        send_lock: tokio::sync::Mutex::new(()),
        segment_size: AtomicUsize::new(segment_size),
        closed: AtomicBool::new(false),
        close_reason: Mutex::new(None),
        closed_tx,
        rtt_micros: AtomicU64::new(0),
        peer_addr: Mutex::new(None),
        peer_identity: n.peer_identity,
        connection_id,
        network_id,
        on_close: Mutex::new(on_close),
    });
    refresh_stats(&inner).await;
    tokio::spawn(control(
        Arc::downgrade(&inner),
        n.pc,
        n.events,
        n.inbox,
        n.trickle,
        n.mid,
        closed_rx,
    ));
    inner
}

/// Background task for one connection: peer-connection state, late signals (trickled
/// candidates, `CONNECTERROR`), and periodic RTT / selected-pair sampling.
async fn control(
    weak: Weak<Inner>,
    pc: Pc,
    mut events: mpsc::UnboundedReceiver<PcEvent>,
    mut inbox: mpsc::Receiver<crate::signal::Signal>,
    trickle: Trickle,
    mid: String,
    mut closed_rx: watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.tick().await;
    let mut inbox_open = true;
    loop {
        tokio::select! {
            _ = closed_rx.changed() => break,
            ev = events.recv() => {
                let Some(ev) = ev else { break };
                let Some(inner) = weak.upgrade() else { break };
                match ev {
                    PcEvent::Candidate(c) => trickle.send(&c),
                    PcEvent::State(RTCPeerConnectionState::Failed) => {
                        inner.mark_closed(io::ErrorKind::ConnectionReset, "peer connection failed".into());
                        inner.shutdown().await;
                        break;
                    }
                    PcEvent::State(RTCPeerConnectionState::Closed) => {
                        inner.mark_closed(io::ErrorKind::ConnectionReset, "peer connection closed".into());
                        break;
                    }
                    PcEvent::State(s) => log::debug!("nethernet: connection {}: state {s}", inner.connection_id),
                    _ => {}
                }
            }
            s = inbox.recv(), if inbox_open => {
                let Some(s) = s else { inbox_open = false; continue };
                let Some(inner) = weak.upgrade() else { break };
                match s.typ {
                    SignalType::Candidate => {
                        if let Err(e) = negotiate::add_candidate(&pc, &mid, &s.data).await {
                            log::debug!("nethernet: {e}");
                        }
                    }
                    SignalType::Error => {
                        let code = s.error_code().map(|c| c.to_string()).unwrap_or_default();
                        inner.mark_closed(io::ErrorKind::ConnectionReset, format!("remote peer reported failure, code {code}"));
                        inner.shutdown().await;
                        break;
                    }
                    _ => {}
                }
            }
            _ = tick.tick() => {
                let Some(inner) = weak.upgrade() else { break };
                refresh_stats(&inner).await;
            }
        }
    }
}

async fn refresh_stats(inner: &Inner) {
    let report = inner
        .pc
        .get_stats(Instant::now(), StatsSelector::None)
        .await;
    let mut best: Option<f64> = None;
    for entry in report.iter() {
        if let RTCStatsReportEntry::IceCandidatePair(p) = entry
            && p.nominated
            && p.current_round_trip_time > 0.0
        {
            best = Some(best.map_or(p.current_round_trip_time, |b: f64| {
                b.min(p.current_round_trip_time)
            }));
        }
    }
    if let Some(rtt) = best {
        inner
            .rtt_micros
            .store((rtt * 1_000_000.0) as u64, Ordering::Relaxed);
    }
    if inner.peer_addr.lock().unwrap().is_none()
        && let Some(sctp) = inner.pc.sctp().await
        && let Ok(Some(pair)) = sctp
            .transport()
            .ice_transport()
            .get_selected_candidate_pair()
            .await
        && let Ok(ip) = pair.remote().address.parse::<IpAddr>()
    {
        *inner.peer_addr.lock().unwrap() = Some(SocketAddr::new(ip, pair.remote().port));
    }
}

impl Inner {
    pub(crate) async fn send(&self, payload: &[u8], reliability: Reliability) -> io::Result<()> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(self.closed_error());
        }
        let segment_size = self.segment_size.load(Ordering::Relaxed);
        match reliability {
            Reliability::Reliable => {
                let msgs = segment::split(payload, segment_size)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                // One payload's segments must not interleave with another's.
                let _guard = self.send_lock.lock().await;
                for m in msgs {
                    self.reliable
                        .send(BytesMut::from(&m[..]))
                        .await
                        .map_err(|e| self.send_error(e))?;
                }
                Ok(())
            }
            Reliability::Unreliable => {
                let dc = self.unreliable.as_ref().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::Unsupported, "no UnreliableDataChannel")
                })?;
                if payload.len() > segment_size {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "{} bytes cannot be sent on UnreliableDataChannel (max {segment_size})",
                            payload.len()
                        ),
                    ));
                }
                let mut m = BytesMut::with_capacity(payload.len() + 1);
                m.extend_from_slice(&[0]);
                m.extend_from_slice(payload);
                dc.send(m).await.map_err(|e| self.send_error(e))
            }
        }
    }

    fn send_error(&self, e: impl std::fmt::Display) -> io::Error {
        if self.closed.load(Ordering::SeqCst) {
            self.closed_error()
        } else {
            io::Error::new(io::ErrorKind::BrokenPipe, format!("nethernet: send: {e}"))
        }
    }

    pub(crate) async fn recv(&self) -> io::Result<Vec<u8>> {
        let mut rx = self.rx.lock().await;
        loop {
            match rx.recv().await {
                Some(DcEvent::Payload(p)) => return Ok(p),
                Some(DcEvent::Open) => continue,
                Some(DcEvent::Closed(reason)) => {
                    self.mark_closed(io::ErrorKind::ConnectionReset, reason);
                    self.shutdown().await;
                    return Err(self.closed_error());
                }
                None => {
                    self.mark_closed(io::ErrorKind::ConnectionReset, "data channel gone".into());
                    return Err(self.closed_error());
                }
            }
        }
    }

    pub(crate) async fn recv_unreliable(&self) -> io::Result<Vec<u8>> {
        let mut guard = self.unreliable_rx.lock().await;
        let Some(rx) = guard.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no UnreliableDataChannel",
            ));
        };
        loop {
            match rx.recv().await {
                Some(DcEvent::Payload(p)) => return Ok(p),
                Some(DcEvent::Open) => continue,
                Some(DcEvent::Closed(_)) | None => {
                    *guard = None;
                    return Err(if self.closed.load(Ordering::SeqCst) {
                        self.closed_error()
                    } else {
                        io::Error::new(
                            io::ErrorKind::ConnectionReset,
                            "UnreliableDataChannel closed",
                        )
                    });
                }
            }
        }
    }

    /// Close after giving queued payloads up to [`CLOSE_LINGER`] to be acknowledged, so a
    /// final packet (e.g. a Disconnect) sent just before `close` still arrives.
    pub(crate) async fn close(&self) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        {
            // Wait for in-flight sends to be handed over, then for SCTP to drain.
            let _guard = self.send_lock.lock().await;
            let until = Instant::now() + CLOSE_LINGER;
            while Instant::now() < until {
                match self.reliable.outstanding_bytes().await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        }
        if self.mark_closed(io::ErrorKind::ConnectionAborted, "closed locally".into()) {
            self.shutdown().await;
        }
    }

    pub(crate) fn peer_addr(&self) -> Option<SocketAddr> {
        *self.peer_addr.lock().unwrap()
    }

    pub(crate) fn latency(&self) -> Duration {
        Duration::from_micros(self.rtt_micros.load(Ordering::Relaxed))
    }

    pub(crate) fn segment_size(&self) -> usize {
        self.segment_size.load(Ordering::Relaxed)
    }

    pub(crate) fn peer_identity(&self) -> Option<&PeerIdentity> {
        self.peer_identity.as_ref()
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub(crate) fn connection_id(&self) -> u64 {
        self.connection_id
    }

    pub(crate) fn network_id(&self) -> &str {
        &self.network_id
    }
}
