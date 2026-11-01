//! The listener: HTTP signaling server, LAN discovery responder, and per-offer negotiation.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::conn::{self, Inner as ConnInner};
use crate::discovery::{LanSignaling, LanSocket};
use crate::http_signaling::{self, IncomingOffer, Status};
use crate::negotiate::{self, AcceptParams};
use crate::peer::PeerConfig;
use crate::signal::{self, ErrorCode, Identity, Signal};
use crate::{Advertisement, ListenConfig};

pub(crate) struct Inner {
    local_addr: SocketAddr,
    network_id: u64,
    status: Arc<Mutex<Status>>,
    lan: Option<Arc<LanSocket>>,
    accepted: tokio::sync::Mutex<mpsc::Receiver<io::Result<Arc<ConnInner>>>>,
    closed: AtomicBool,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Inner {
    pub(crate) async fn bind(addr: SocketAddr, config: ListenConfig) -> io::Result<Arc<Inner>> {
        let tcp = TcpListener::bind(addr).await?;
        let local_addr = tcp.local_addr()?;
        let network_id = config.network_id.unwrap_or_else(signal::random_u64);
        let key = match config.identity_key.clone() {
            Some(k) => k,
            None => {
                log::warn!(
                    "nethernet: no persistent identity key configured; clients may show a \
                     trust-on-first-use prompt after every restart"
                );
                signal::generate_key()?
            }
        };
        // Fail early if the key cannot produce an identity.
        Identity::server(key.clone())?;
        let status = Arc::new(Mutex::new(config.advertisement.status()));
        let (offer_tx, offer_rx) =
            mpsc::channel::<IncomingOffer>(config.max_connections.max(1) * 2);
        let mut tasks = vec![tokio::spawn(http_signaling::serve(
            tcp,
            status.clone(),
            offer_tx.clone(),
            config.negotiation_timeout,
        ))];

        let lan = if config.lan_discovery {
            let bind_ip = match local_addr.ip() {
                IpAddr::V4(ip) if ip.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
                _ => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            };
            match LanSocket::bind(SocketAddr::new(bind_ip, config.discovery_port), network_id).await
            {
                Ok(sock) => {
                    sock.set_server_data(&config.advertisement.server_data());
                    let (sig_tx, sig_rx) = mpsc::channel(32);
                    sock.accept_offers(sig_tx);
                    tasks.push(tokio::spawn(lan_offers(
                        sock.clone(),
                        sig_rx,
                        offer_tx.clone(),
                    )));
                    Some(sock)
                }
                Err(e) => {
                    log::warn!(
                        "nethernet: LAN discovery disabled: cannot bind UDP {}: {e}",
                        config.discovery_port
                    );
                    None
                }
            }
        } else {
            None
        };

        let (acc_tx, acc_rx) = mpsc::channel(config.max_connections.max(1));
        tasks.push(tokio::spawn(accept_loop(
            offer_rx,
            acc_tx,
            key,
            config.clone(),
            local_addr,
        )));
        log::info!(
            "nethernet: listening on {local_addr} (network id {network_id}, LAN discovery {})",
            if lan.is_some() { "on" } else { "off" }
        );
        Ok(Arc::new(Inner {
            local_addr,
            network_id,
            status,
            lan,
            accepted: tokio::sync::Mutex::new(acc_rx),
            closed: AtomicBool::new(false),
            tasks: Mutex::new(tasks),
        }))
    }

    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub(crate) fn network_id(&self) -> u64 {
        self.network_id
    }

    pub(crate) fn set_advertisement(&self, adv: Advertisement) {
        *self.status.lock().unwrap() = adv.status();
        if let Some(lan) = &self.lan {
            lan.set_server_data(&adv.server_data());
        }
    }

    pub(crate) async fn accept(&self) -> io::Result<Arc<ConnInner>> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "listener closed",
            ));
        }
        let mut rx = self.accepted.lock().await;
        match rx.recv().await {
            Some(r) => r,
            None => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "listener closed",
            )),
        }
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.close();
    }
}

/// Turn offers received over LAN discovery into [`IncomingOffer`]s with a signal route.
async fn lan_offers(
    sock: Arc<LanSocket>,
    mut rx: mpsc::Receiver<(Signal, mpsc::Receiver<Signal>)>,
    offers: mpsc::Sender<IncomingOffer>,
) {
    while let Some((offer, inbox)) = rx.recv().await {
        let Ok(remote) = offer.network_id.parse::<u64>() else {
            continue;
        };
        let cid = offer.connection_id;
        let s2 = sock.clone();
        let incoming = IncomingOffer {
            offer,
            signaling: Arc::new(LanSignaling(sock.clone())),
            inbox,
            cleanup: Some(Box::new(move || s2.unroute(remote, cid))),
        };
        if let Err(e) = offers.try_send(incoming) {
            let o = match e {
                mpsc::error::TrySendError::Full(o) | mpsc::error::TrySendError::Closed(o) => o,
            };
            if let Some(f) = o.cleanup {
                f();
            }
        }
    }
}

async fn accept_loop(
    mut offers: mpsc::Receiver<IncomingOffer>,
    accepted: mpsc::Sender<io::Result<Arc<ConnInner>>>,
    key: p384::ecdsa::SigningKey,
    config: ListenConfig,
    local_addr: SocketAddr,
) {
    let active = Arc::new(AtomicUsize::new(0));
    let peer = PeerConfig {
        ice_servers: Vec::new(),
        loopback: local_addr.ip().is_loopback(),
    };
    while let Some(incoming) = offers.recv().await {
        let IncomingOffer {
            offer,
            signaling,
            inbox,
            cleanup,
        } = incoming;
        if active.load(Ordering::SeqCst) >= config.max_connections {
            log::warn!(
                "nethernet: refusing offer from {}: connection limit reached",
                offer.network_id
            );
            let mut e = Signal::error(offer.connection_id, ErrorCode::INCOMING_CONNECTION_IGNORED);
            e.network_id = offer.network_id.clone();
            tokio::spawn(async move {
                let _ = signaling.signal(e).await;
                if let Some(f) = cleanup {
                    f();
                }
            });
            continue;
        }
        active.fetch_add(1, Ordering::SeqCst);
        let identity = match Identity::server(key.clone()) {
            Ok(i) => i,
            Err(e) => {
                log::error!("nethernet: server identity: {e}");
                active.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
        };
        let params = AcceptParams {
            identity,
            allow_anonymous: config.allow_anonymous,
            peer: peer.clone(),
            deadline: Instant::now() + config.negotiation_timeout,
        };
        let (accepted, active) = (accepted.clone(), active.clone());
        tokio::spawn(async move {
            let cid = offer.connection_id;
            let network_id = offer.network_id.clone();
            let started = Instant::now();
            match negotiate::accept(offer, signaling, inbox, params).await {
                Ok(n) => {
                    let a2 = active.clone();
                    let on_close: Box<dyn FnOnce() + Send> = Box::new(move || {
                        a2.fetch_sub(1, Ordering::SeqCst);
                        if let Some(f) = cleanup {
                            f();
                        }
                    });
                    let c = conn::establish(n, cid, network_id.clone(), Some(on_close)).await;
                    log::info!(
                        "nethernet: accepted {network_id} (conn {cid}) in {:?}",
                        started.elapsed()
                    );
                    if accepted.try_send(Ok(c.clone())).is_err() {
                        log::warn!("nethernet: accept queue full; dropping connection {cid}");
                        c.close().await;
                    }
                }
                Err(e) => {
                    active.fetch_sub(1, Ordering::SeqCst);
                    if let Some(f) = cleanup {
                        f();
                    }
                    log::warn!("nethernet: negotiation with {network_id} (conn {cid}) failed: {e}");
                }
            }
        });
    }
}
