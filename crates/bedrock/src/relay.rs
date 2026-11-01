//! The relay hot path: one task per direction.
//!
//! ```text
//! recv frame -> decrypt/decompress (BatchDecoder) -> peek ids
//!   -> re-frame the original packet slices for the other leg as one batch -> send now
//!   -> decode copies of watched packets into the shared model
//! ```
//!
//! The packets forwarded are the original slices, in order, one received batch becoming one
//! sent batch. Observation runs after the send, so a slow decode (a large LevelChunk) never adds
//! latency to the batch that carried it; it only reads the bytes. The DESIGN.md wording is
//! "decoded, observed and forwarded immediately"; forwarding first is the lower latency order
//! with the same result, since observation never changes what is sent.
//!
//! Injected packets (actions) are merged into the client->server task through an mpsc channel,
//! so they serialize with the client's own packets; each goes out as its own batch right away.
//! The optional server->client channel works the same way in the other direction.
//!
//! Payloads of the NetherNet unreliable channel (unused by the game today) are forwarded
//! untouched by two small extra tasks.
//!
//! The receive future of each task is created once per frame and never cancelled mid-way, so a
//! transport whose `recv` is not cancellation safe still loses nothing when an injected packet
//! wins the `select!`.

use crate::batch::{BatchDecoder, BatchEncoder, peek_id};
use crate::observe::{Direction, Shared, is_watched};
use crate::session::Leg;
use crate::transport::{Transport, recv_owned};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::mpsc;

/// Why a relay ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayEnd {
    /// Which direction stopped first.
    pub direction: Direction,
    /// Human readable cause (`client: ...` / `upstream: ...`).
    pub reason: String,
}

/// Channels feeding injected packets (each an encoded packet with header).
pub struct Injection {
    pub to_server: mpsc::UnboundedReceiver<Vec<u8>>,
    pub to_client: Option<mpsc::UnboundedReceiver<Vec<u8>>>,
}

struct Pump<A: Transport, B: Transport> {
    from: Arc<A>,
    dec: BatchDecoder,
    to: Arc<B>,
    enc: BatchEncoder,
    dir: Direction,
    from_name: &'static str,
    to_name: &'static str,
}

impl<A: Transport, B: Transport> Pump<A, B> {
    async fn send(&mut self, packets: &[&[u8]]) -> Result<(), String> {
        let frame = self
            .enc
            .encode(packets)
            .map_err(|e| format!("{}: encode: {e}", self.to_name))?;
        self.to
            .send(&frame)
            .await
            .map_err(|e| format!("{}: send: {e}", self.to_name))
    }

    async fn run(
        mut self,
        shared: Arc<Shared>,
        initial: VecDeque<Vec<u8>>,
        mut inject: Option<mpsc::UnboundedReceiver<Vec<u8>>>,
    ) -> Result<(), String> {
        // Packets the peer sent during its handshake, in order, as one batch.
        if !initial.is_empty() {
            let slices: Vec<&[u8]> = initial.iter().map(Vec::as_slice).collect();
            self.send(&slices).await?;
            for pk in &initial {
                if let Ok((id, _)) = peek_id(pk)
                    && is_watched(self.dir, id)
                {
                    shared.observe(self.dir, id, pk);
                }
            }
        }
        let mut recv = Box::pin(recv_owned(self.from.clone()));
        let mut watched: Vec<(usize, u32)> = Vec::new();
        loop {
            tokio::select! {
                biased;
                r = &mut recv => {
                    let frame = r.map_err(|e| format!("{}: {e}", self.from_name))?;
                    recv.set(recv_owned(self.from.clone()));
                    let batch = self
                        .dec
                        .decode(frame)
                        .map_err(|e| format!("{}: decode: {e}", self.from_name))?;
                    watched.clear();
                    for (i, pk) in batch.iter().enumerate() {
                        if let Ok((id, _)) = peek_id(pk)
                            && is_watched(self.dir, id)
                        {
                            watched.push((i, id));
                        }
                    }
                    self.send(&batch.packets()).await?;
                    for &(i, id) in &watched {
                        if let Some(pk) = batch.get(i) {
                            shared.observe(self.dir, id, pk);
                        }
                    }
                }
                pk = next_injected(&mut inject) => {
                    match pk {
                        Some(pk) => self.send(&[pk.as_slice()]).await?,
                        None => inject = None,
                    }
                }
            }
        }
    }
}

async fn next_injected(rx: &mut Option<mpsc::UnboundedReceiver<Vec<u8>>>) -> Option<Vec<u8>> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn forward_unreliable<A: Transport, B: Transport>(from: Arc<A>, to: Arc<B>) {
    while let Ok(p) = from.recv_unreliable().await {
        if let Err(e) = to.send_unreliable(&p).await {
            log::debug!("unreliable channel: {e}");
        }
    }
}

/// Relay until either side fails, then close both legs. `client.pending` (packets the client
/// sent during login) go to the server first; `upstream.pending` (e.g. ResourcePacksInfo sent
/// with or before PlayStatus) go to the client first.
pub async fn run<C: Transport, U: Transport>(
    client: Leg<C>,
    upstream: Leg<U>,
    shared: Arc<Shared>,
    injection: Injection,
) -> RelayEnd {
    let client_t = client.transport.clone();
    let upstream_t = upstream.transport.clone();
    let c2s = Pump {
        from: client.transport.clone(),
        dec: client.dec,
        to: upstream.transport.clone(),
        enc: upstream.enc,
        dir: Direction::ClientToServer,
        from_name: "client",
        to_name: "upstream",
    };
    let s2c = Pump {
        from: upstream.transport,
        dec: upstream.dec,
        to: client.transport,
        enc: client.enc,
        dir: Direction::ServerToClient,
        from_name: "upstream",
        to_name: "client",
    };
    let mut c2s = tokio::spawn(c2s.run(shared.clone(), client.pending, Some(injection.to_server)));
    let mut s2c = tokio::spawn(s2c.run(shared, upstream.pending, injection.to_client));
    // The unreliable channel (unused by the game today) is forwarded opaquely in both
    // directions; its failures never end the session.
    let unreliable = [
        tokio::spawn(forward_unreliable(client_t.clone(), upstream_t.clone())),
        tokio::spawn(forward_unreliable(upstream_t.clone(), client_t.clone())),
    ];
    let joined = |r: Result<Result<(), String>, tokio::task::JoinError>| match r {
        Ok(Ok(())) => "ended".to_string(),
        Ok(Err(e)) => e,
        Err(e) => format!("relay task failed: {e}"),
    };
    let (end, other) = tokio::select! {
        r = &mut c2s => (RelayEnd { direction: Direction::ClientToServer, reason: joined(r) }, s2c),
        r = &mut s2c => (RelayEnd { direction: Direction::ServerToClient, reason: joined(r) }, c2s),
    };
    client_t.close().await;
    upstream_t.close().await;
    // The other task ends once its transport fails; do not let it outlive the session.
    other.abort();
    let _ = other.await;
    for t in unreliable {
        t.abort();
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets;
    use crate::testutil::*;
    use crate::transport::MemTransport;

    async fn recv_packets(leg: &mut Leg<MemTransport>) -> Vec<Vec<u8>> {
        let b = tokio::time::timeout(std::time::Duration::from_secs(2), leg.recv_batch())
            .await
            .expect("batch in time")
            .unwrap();
        b.iter().map(<[u8]>::to_vec).collect()
    }

    #[tokio::test]
    async fn forwards_original_packets_in_order_and_interleaves_injection() {
        let (mut c, cp, mut u, up) = plain_legs();
        // Handshake leftovers go first in each direction.
        c.pending
            .push_back(pk(&packets::ClientCacheStatus { enabled: true }));
        u.pending
            .push_back(pk(&packets::ResourcePacksInfo { raw: vec![1, 2, 3] }));
        let shared = Arc::new(Shared::new());
        let (itx, irx) = mpsc::unbounded_channel();
        let (ctx_tx, ctx_rx) = mpsc::unbounded_channel();
        let relay = tokio::spawn(run(
            c,
            u,
            shared.clone(),
            Injection {
                to_server: irx,
                to_client: Some(ctx_rx),
            },
        ));
        let mut client = plain_peer(cp, "game");
        let mut server = plain_peer(up, "server");

        assert_eq!(
            recv_packets(&mut server).await,
            vec![pk(&packets::ClientCacheStatus { enabled: true })]
        );
        assert_eq!(
            recv_packets(&mut client).await,
            vec![pk(&packets::ResourcePacksInfo { raw: vec![1, 2, 3] })]
        );

        // Arbitrary (also unknown and odd-header) packets pass through byte for byte, one
        // batch for one batch.
        let a = vec![vec![0x90, 0x01, 1, 2, 3], vec![0xff, 0x07, 9], vec![0x05]];
        client.send_raw(&a).await.unwrap();
        assert_eq!(recv_packets(&mut server).await, a);
        itx.send(pk(&packets::Text::chat("Steve", "one", "")))
            .unwrap();
        itx.send(pk(&packets::Text::chat("Steve", "two", "")))
            .unwrap();
        assert_eq!(
            recv_packets(&mut server).await,
            vec![pk(&packets::Text::chat("Steve", "one", ""))]
        );
        assert_eq!(
            recv_packets(&mut server).await,
            vec![pk(&packets::Text::chat("Steve", "two", ""))]
        );
        let b = vec![vec![0x13, 0xaa], vec![0x13, 0xbb]];
        client.send_raw(&b).await.unwrap();
        assert_eq!(recv_packets(&mut server).await, b);

        // Server to client, with observation of a watched packet.
        let time = pk(&packets::SetTime { time: 6000 });
        server
            .send_raw(&[time.clone(), vec![0x22, 1]])
            .await
            .unwrap();
        assert_eq!(recv_packets(&mut client).await, vec![time, vec![0x22, 1]]);
        ctx_tx.send(vec![0x22, 2]).unwrap();
        assert_eq!(recv_packets(&mut client).await, vec![vec![0x22, 2]]);
        for _ in 0..50 {
            if shared.snapshot.get().world_time.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(shared.snapshot.get().world_time, Some(6000));

        // The client goes away: the relay ends and closes the upstream leg.
        client.transport.close().await;
        let end = relay.await.unwrap();
        assert_eq!(end.direction, Direction::ClientToServer);
        assert!(end.reason.starts_with("client"), "{}", end.reason);
        assert!(server.recv_batch().await.is_err());
    }

    #[tokio::test]
    async fn upstream_failure_ends_relay() {
        let (c, cp, u, up) = plain_legs();
        let (_itx, irx) = mpsc::unbounded_channel();
        let relay = tokio::spawn(run(
            c,
            u,
            Arc::new(Shared::new()),
            Injection {
                to_server: irx,
                to_client: None,
            },
        ));
        // Garbage that is not a batch ends the session.
        up.send(&[0x00, 0x01]).await.unwrap();
        let end = relay.await.unwrap();
        assert_eq!(end.direction, Direction::ServerToClient);
        assert!(end.reason.contains("upstream: decode"), "{}", end.reason);
        assert!(cp.recv().await.is_err());
    }
}
