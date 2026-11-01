//! Dialing: pick the signaling transport for a [`Target`] and run the negotiation.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::conn::{self, Inner};
use crate::discovery::{LanSignaling, LanSocket, Packet};
use crate::http_signaling::{self, HttpClientSignaling};
use crate::negotiate::{self, DialParams};
use crate::peer::PeerConfig;
use crate::signal::{self, Identity, random_u64};
use crate::{ConnectOptions, Target};

/// Domain a default (self-signed) client identity names.
const DEFAULT_IDENTITY_DOMAIN: &str = "https://authorization.franchise.minecraft-services.net/";

pub(crate) async fn connect(target: Target, opts: ConnectOptions) -> io::Result<Arc<Inner>> {
    let started = Instant::now();
    let deadline = started + opts.timeout;
    let identity = match opts.identity.clone() {
        Some(i) => i,
        None => Identity::self_signed(signal::generate_key()?, DEFAULT_IDENTITY_DOMAIN)?,
    };
    let connection_id = random_u64();
    let result = match target {
        Target::Lan(addr) => dial_http(addr, connection_id, identity, &opts, deadline).await,
        Target::LanDiscovery { addr, network_id } => {
            dial_discovery(addr, network_id, connection_id, identity, &opts, deadline).await
        }
        Target::Signaled {
            network_id,
            account,
        } => {
            crate::xbl_signaling::dial(
                account,
                network_id,
                connection_id,
                identity,
                &opts,
                deadline,
            )
            .await
        }
    };
    if let Ok(c) = &result {
        log::info!(
            "nethernet: connected to {} (conn {}) in {:?}, segment size {}",
            c.network_id(),
            c.connection_id(),
            started.elapsed(),
            c.segment_size()
        );
    }
    result
}

fn timed_out(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("nethernet: timed out {what}"),
    )
}

async fn dial_http(
    addr: SocketAddr,
    connection_id: u64,
    identity: Identity,
    opts: &ConnectOptions,
    deadline: Instant,
) -> io::Result<Arc<Inner>> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let (base, _) = tokio::time::timeout(remaining, http_signaling::probe(addr, remaining))
        .await
        .map_err(|_| timed_out("probing the signaling endpoint"))??;
    let (tx, inbox) = mpsc::channel(4);
    let local_network_id = random_u64();
    let signaling = Arc::new(HttpClientSignaling {
        base: base.clone(),
        local_network_id,
        inbox: tx,
        timeout: remaining.max(Duration::from_secs(1)),
    });
    let n = negotiate::dial(
        signaling,
        inbox,
        DialParams {
            connection_id,
            network_id: base.clone(),
            identity,
            peer: PeerConfig {
                ice_servers: Vec::new(),
                loopback: addr.ip().is_loopback(),
            },
            deadline,
            require_server_identity: opts.require_server_identity,
        },
    )
    .await?;
    Ok(conn::establish(n, connection_id, base, None).await)
}

async fn dial_discovery(
    addr: SocketAddr,
    network_id: Option<u64>,
    connection_id: u64,
    identity: Identity,
    opts: &ConnectOptions,
    deadline: Instant,
) -> io::Result<Arc<Inner>> {
    let sock = LanSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)), random_u64()).await?;
    let host = match network_id {
        Some(id) => {
            sock.learn(id, addr);
            id
        }
        None => loop {
            sock.send_packet(&Packet::Request, addr).await?;
            let wait = Instant::now() + Duration::from_millis(300);
            tokio::time::sleep_until(wait.min(deadline)).await;
            if let Some(s) = sock.responses().into_iter().next() {
                sock.learn(s.network_id, s.addr);
                break s.network_id;
            }
            if Instant::now() >= deadline {
                return Err(timed_out("waiting for a LAN discovery response"));
            }
        },
    };
    let inbox = sock.route(host, connection_id);
    let n = negotiate::dial(
        Arc::new(LanSignaling(sock.clone())),
        inbox,
        DialParams {
            connection_id,
            network_id: host.to_string(),
            identity,
            peer: PeerConfig {
                ice_servers: Vec::new(),
                loopback: addr.ip().is_loopback(),
            },
            deadline,
            require_server_identity: opts.require_server_identity,
        },
    )
    .await;
    let n = match n {
        Ok(n) => n,
        Err(e) => {
            sock.unroute(host, connection_id);
            return Err(e);
        }
    };
    // The socket stays alive (late trickled candidates) until the connection closes.
    let keep = sock.clone();
    let on_close: Box<dyn FnOnce() + Send> = Box::new(move || keep.unroute(host, connection_id));
    Ok(conn::establish(n, connection_id, host.to_string(), Some(on_close)).await)
}
