//! Message transport under the Bedrock session layer.
//!
//! A transport carries whole RakNet-style payloads (one `0xFE` batch per message) in order. The
//! real one is a NetherNet connection; tests use the in-memory [`MemTransport`] pair. Both are
//! shared between the two relay tasks of a session (one receives, the other sends), so every
//! method takes `&self`.

use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, watch};

/// An ordered, reliable message transport.
pub trait Transport: Send + Sync + 'static {
    /// Send one payload. Returns once it is handed to the transport (no buffering here).
    fn send(&self, payload: &[u8]) -> impl Future<Output = io::Result<()>> + Send;
    /// Receive the next payload. Errors once the peer or this side closed.
    fn recv(&self) -> impl Future<Output = io::Result<Vec<u8>>> + Send;
    /// Close the transport. Pending and future `recv` calls on both sides fail.
    fn close(&self) -> impl Future<Output = ()> + Send;
    /// SPKI DER of the key the peer proved possession of at the transport level, if any
    /// (NetherNet `a=identity`). The Login key must match it.
    fn peer_public_key(&self) -> Option<Vec<u8>> {
        None
    }
    /// Whether batches start with the `0xFE` header. NetherNet frames messages itself and has
    /// none (go-nethernet `Conn.BatchHeader` returns nil).
    fn batch_header(&self) -> bool {
        true
    }
    /// Whether the Minecraft encryption handshake runs on this transport. NetherNet is already
    /// DTLS-encrypted and disables it (go-nethernet `Conn.DisableEncryption`); gophertunnel then
    /// skips ServerToClientHandshake/ClientToServerHandshake entirely.
    fn minecraft_encryption(&self) -> bool {
        true
    }
    /// Next payload of the unreliable channel (NetherNet `UnreliableDataChannel`). Transports
    /// without one never yield.
    fn recv_unreliable(&self) -> impl Future<Output = io::Result<Vec<u8>>> + Send {
        std::future::pending()
    }
    /// Send on the unreliable channel; a no-op where there is none.
    fn send_unreliable(&self, _payload: &[u8]) -> impl Future<Output = io::Result<()>> + Send {
        std::future::ready(Ok(()))
    }
}

impl Transport for nethernet::Connection {
    async fn send(&self, payload: &[u8]) -> io::Result<()> {
        nethernet::Connection::send(self, payload).await
    }
    async fn recv(&self) -> io::Result<Vec<u8>> {
        nethernet::Connection::recv(self).await
    }
    async fn close(&self) {
        nethernet::Connection::close(self).await
    }
    fn peer_public_key(&self) -> Option<Vec<u8>> {
        self.peer_identity().map(|p| p.public_key.clone())
    }
    fn batch_header(&self) -> bool {
        false
    }
    fn minecraft_encryption(&self) -> bool {
        false
    }
    async fn recv_unreliable(&self) -> io::Result<Vec<u8>> {
        nethernet::Connection::recv_unreliable(self).await
    }
    async fn send_unreliable(&self, payload: &[u8]) -> io::Result<()> {
        self.send_on(nethernet::Reliability::Unreliable, payload)
            .await
    }
}

/// Receive from a shared transport with a `'static` future (used where a receive must not be
/// cancelled half way, see `relay`).
pub async fn recv_owned<T: Transport>(t: Arc<T>) -> io::Result<Vec<u8>> {
    t.recv().await
}

/// One end of an in-memory duplex pair.
pub struct MemTransport {
    /// What [`Transport::peer_public_key`] reports (tests of the replay check).
    pub peer_key: Option<Vec<u8>>,
    /// Behave like NetherNet: no `0xFE` header, no Minecraft encryption.
    pub nethernet_framing: bool,
    tx: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<Vec<u8>>>,
    closed_tx: watch::Sender<bool>,
    peer_closed: watch::Receiver<bool>,
}

impl MemTransport {
    /// A connected pair: what one end sends, the other receives.
    pub fn pair() -> (MemTransport, MemTransport) {
        let (a_tx, b_rx) = mpsc::unbounded_channel();
        let (b_tx, a_rx) = mpsc::unbounded_channel();
        let (a_closed, a_closed_rx) = watch::channel(false);
        let (b_closed, b_closed_rx) = watch::channel(false);
        (
            MemTransport {
                peer_key: None,
                nethernet_framing: false,
                tx: Mutex::new(Some(a_tx)),
                rx: tokio::sync::Mutex::new(a_rx),
                closed_tx: a_closed,
                peer_closed: b_closed_rx,
            },
            MemTransport {
                peer_key: None,
                nethernet_framing: false,
                tx: Mutex::new(Some(b_tx)),
                rx: tokio::sync::Mutex::new(b_rx),
                closed_tx: b_closed,
                peer_closed: a_closed_rx,
            },
        )
    }

    fn closed_err() -> io::Error {
        io::Error::new(io::ErrorKind::ConnectionAborted, "transport closed")
    }
}

impl Transport for MemTransport {
    async fn send(&self, payload: &[u8]) -> io::Result<()> {
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match tx {
            Some(tx) if !*self.peer_closed.borrow() => tx
                .send(payload.to_vec())
                .map_err(|_| MemTransport::closed_err()),
            _ => Err(MemTransport::closed_err()),
        }
    }

    async fn recv(&self) -> io::Result<Vec<u8>> {
        let mut own_closed = self.closed_tx.subscribe();
        let mut peer_closed = self.peer_closed.clone();
        if *own_closed.borrow() {
            return Err(MemTransport::closed_err());
        }
        let mut rx = self.rx.lock().await;
        tokio::select! {
            biased;
            m = rx.recv() => m.ok_or_else(MemTransport::closed_err),
            _ = own_closed.wait_for(|c| *c) => Err(MemTransport::closed_err()),
            // Deliver what the peer sent before it closed, then fail.
            _ = peer_closed.wait_for(|c| *c) => rx.try_recv().map_err(|_| MemTransport::closed_err()),
        }
    }

    fn peer_public_key(&self) -> Option<Vec<u8>> {
        self.peer_key.clone()
    }

    fn batch_header(&self) -> bool {
        !self.nethernet_framing
    }

    fn minecraft_encryption(&self) -> bool {
        !self.nethernet_framing
    }

    async fn close(&self) {
        self.tx.lock().unwrap_or_else(|e| e.into_inner()).take();
        let _ = self.closed_tx.send(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mem_pair_delivers_in_order_and_closes() {
        let (a, b) = MemTransport::pair();
        a.send(b"one").await.unwrap();
        a.send(b"two").await.unwrap();
        assert_eq!(b.recv().await.unwrap(), b"one");
        assert_eq!(b.recv().await.unwrap(), b"two");
        b.send(b"back").await.unwrap();
        assert_eq!(a.recv().await.unwrap(), b"back");
        a.close().await;
        assert!(b.recv().await.is_err());
        assert!(a.recv().await.is_err());
        assert!(b.send(b"x").await.is_err());
    }

    #[tokio::test]
    async fn close_wakes_pending_recv() {
        let (a, b) = MemTransport::pair();
        let a = Arc::new(a);
        let a2 = a.clone();
        let h = tokio::spawn(async move { a2.recv().await });
        tokio::task::yield_now().await;
        b.close().await;
        assert!(h.await.unwrap().is_err());
    }
}
