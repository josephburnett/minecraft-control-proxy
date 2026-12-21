//! Packet framing: VarInt length prefix, optional zlib compression, AES-128-CFB8 encryption.
//!
//! Layers, outermost first: encryption applies to the raw TCP byte stream (one cipher state per
//! direction; before protocol 779 key = IV = shared secret for both directions, from 779 on each
//! direction has its own key and IV, see [`crate::kex`]); framing splits the decrypted stream into
//! `VarInt length | body`; with compression enabled the body is `VarInt data length | payload`
//! where data length 0 means the payload is stored uncompressed (below the threshold).
//!
//! Buffer-level functions ([`encode_frame`], [`decode_frames`]) are independent of I/O.
//! [`Inbound`] and [`Outbound`] hold one leg's per-direction state; the relay decodes packets on
//! one leg's `Inbound` and re-frames the identical packet bytes with the other leg's `Outbound`.

use crate::codec::{Error, Result, VarIntPeek, Writer, peek_varint, varint_len};
use aes::Aes128;
use aes::cipher::{BlockCipherEncrypt, KeyInit};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use std::io::{Read, Write};

/// Largest frame (length prefix value) the protocol allows: a 3-byte VarInt.
pub const MAX_FRAME_LEN: usize = 2_097_151;

/// Upper bound on a decompressed packet. Vanilla's limit is 8 MiB for serverbound packets and
/// none for clientbound; this cap only guards against decompression bombs.
pub const MAX_UNCOMPRESSED_LEN: usize = 64 * 1024 * 1024;

/// AES-128-CFB8 stream state for one direction.
#[derive(Clone)]
pub struct StreamCipher {
    cipher: Aes128,
    register: [u8; 16],
    decrypt: bool,
}

impl std::fmt::Debug for StreamCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamCipher")
            .field("decrypt", &self.decrypt)
            .finish_non_exhaustive()
    }
}

impl StreamCipher {
    fn new(secret: &[u8; 16], decrypt: bool) -> StreamCipher {
        StreamCipher::with_iv(secret, secret, decrypt)
    }

    fn with_iv(key: &[u8; 16], iv: &[u8; 16], decrypt: bool) -> StreamCipher {
        StreamCipher {
            cipher: Aes128::new(&(*key).into()),
            register: *iv,
            decrypt,
        }
    }

    /// Cipher for bytes we send, with a key and a separate IV (protocol 779 and later).
    pub fn encryptor_with_iv(key: &[u8; 16], iv: &[u8; 16]) -> StreamCipher {
        StreamCipher::with_iv(key, iv, false)
    }

    /// Cipher for bytes we receive, with a key and a separate IV (protocol 779 and later).
    pub fn decryptor_with_iv(key: &[u8; 16], iv: &[u8; 16]) -> StreamCipher {
        StreamCipher::with_iv(key, iv, true)
    }

    /// Cipher for bytes we send.
    pub fn encryptor(secret: &[u8; 16]) -> StreamCipher {
        StreamCipher::new(secret, false)
    }

    /// Cipher for bytes we receive.
    pub fn decryptor(secret: &[u8; 16]) -> StreamCipher {
        StreamCipher::new(secret, true)
    }

    /// Encrypt or decrypt `data` in place, continuing the stream.
    pub fn apply(&mut self, data: &mut [u8]) {
        for byte in data {
            let mut block = aes::Block::from(self.register);
            self.cipher.encrypt_block(&mut block);
            let input = *byte;
            let output = input ^ block[0];
            *byte = output;
            let feedback = if self.decrypt { input } else { output };
            self.register.copy_within(1.., 0);
            self.register[15] = feedback;
        }
    }
}

/// Frame one packet (`VarInt id | fields`). `threshold` is the negotiated compression
/// threshold, `None` when compression is off.
pub fn encode_frame(packet: &[u8], threshold: Option<usize>) -> Vec<u8> {
    let mut out = Vec::with_capacity(packet.len() + 6);
    encode_frame_into(packet, threshold, &mut out);
    out
}

/// Like [`encode_frame`], appending to `out`.
pub fn encode_frame_into(packet: &[u8], threshold: Option<usize>, out: &mut Vec<u8>) {
    let mut w = Writer::from_vec(std::mem::take(out));
    match threshold {
        None => {
            w.length(packet.len());
            w.bytes(packet);
        }
        Some(t) if packet.len() < t => {
            w.length(packet.len() + 1);
            w.varint(0);
            w.bytes(packet);
        }
        Some(_) => {
            let mut enc =
                ZlibEncoder::new(Vec::with_capacity(packet.len() / 2), Compression::default());
            // Writing to a Vec cannot fail.
            let _ = enc.write_all(packet);
            let compressed = enc.finish().unwrap_or_default();
            w.length(varint_len(packet.len() as i32) + compressed.len());
            w.length(packet.len());
            w.bytes(&compressed);
        }
    }
    *out = w.buf;
}

/// Decode a frame body (the bytes after the length prefix) into the packet.
pub fn decode_frame_body(body: &[u8], threshold: Option<usize>) -> Result<Vec<u8>> {
    if threshold.is_none() {
        return Ok(body.to_vec());
    }
    let (data_len, n) = match peek_varint(body)? {
        VarIntPeek::Complete(v, n) => (v, n),
        VarIntPeek::Incomplete => return Err(Error::Compression("truncated data length".into())),
    };
    if data_len < 0 {
        return Err(Error::NegativeLength(data_len));
    }
    let payload = &body[n..];
    if data_len == 0 {
        return Ok(payload.to_vec());
    }
    let data_len = data_len as usize;
    if data_len > MAX_UNCOMPRESSED_LEN {
        return Err(Error::TooLong {
            what: "uncompressed packet",
            len: data_len,
            max: MAX_UNCOMPRESSED_LEN,
        });
    }
    let mut out = Vec::with_capacity(data_len);
    ZlibDecoder::new(payload)
        .take(data_len as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| Error::Compression(e.to_string()))?;
    if out.len() != data_len {
        return Err(Error::Compression(format!(
            "declared {data_len} bytes, inflated {}",
            out.len()
        )));
    }
    Ok(out)
}

/// Split off one complete frame body from the front of `buf[start..]`. Returns the body range
/// and the total length consumed, or `None` if incomplete.
fn next_frame(buf: &[u8]) -> Result<Option<(std::ops::Range<usize>, usize)>> {
    match peek_varint(buf)? {
        VarIntPeek::Incomplete => Ok(None),
        VarIntPeek::Complete(len, n) => {
            if len < 0 {
                return Err(Error::NegativeLength(len));
            }
            let len = len as usize;
            if len > MAX_FRAME_LEN {
                return Err(Error::TooLong {
                    what: "frame",
                    len,
                    max: MAX_FRAME_LEN,
                });
            }
            if buf.len() < n + len {
                return Ok(None);
            }
            Ok(Some((n..n + len, n + len)))
        }
    }
}

/// Decode every complete frame at the front of `buf` (already decrypted), removing them and
/// leaving any partial frame in place.
pub fn decode_frames(buf: &mut Vec<u8>, threshold: Option<usize>) -> Result<Vec<Vec<u8>>> {
    let mut packets = Vec::new();
    let mut pos = 0;
    while let Some((body, used)) = next_frame(&buf[pos..])? {
        packets.push(decode_frame_body(
            &buf[pos + body.start..pos + body.end],
            threshold,
        )?);
        pos += used;
    }
    buf.drain(..pos);
    Ok(packets)
}

/// Convert a `SetCompression` threshold to the framing parameter (negative disables).
pub fn threshold_from_wire(threshold: i32) -> Option<usize> {
    (threshold >= 0).then_some(threshold as usize)
}

/// Receiving side of one leg: decryption, deframing, decompression.
#[derive(Debug, Default)]
pub struct Inbound {
    /// Decrypted bytes not yet consumed.
    buf: Vec<u8>,
    pos: usize,
    threshold: Option<usize>,
    cipher: Option<StreamCipher>,
}

impl Inbound {
    pub fn new() -> Inbound {
        Inbound::default()
    }

    pub fn threshold(&self) -> Option<usize> {
        self.threshold
    }

    pub fn is_encrypted(&self) -> bool {
        self.cipher.is_some()
    }

    /// Apply a `SetCompression` threshold to all following frames.
    pub fn set_compression(&mut self, threshold: Option<usize>) {
        self.threshold = threshold;
    }

    /// Start decrypting. Bytes already buffered but not yet returned as packets were received
    /// after the packet that switched encryption on, so they are decrypted now; call this right
    /// after handling that packet and before asking for the next one.
    pub fn enable_encryption(&mut self, secret: &[u8; 16]) {
        self.set_cipher(StreamCipher::decryptor(secret));
    }

    /// [`enable_encryption`](Self::enable_encryption) with a separate key and IV (779+).
    pub fn enable_encryption_with_iv(&mut self, key: &[u8; 16], iv: &[u8; 16]) {
        self.set_cipher(StreamCipher::decryptor_with_iv(key, iv));
    }

    fn set_cipher(&mut self, mut cipher: StreamCipher) {
        cipher.apply(&mut self.buf[self.pos..]);
        self.cipher = Some(cipher);
    }

    /// Feed raw bytes from the socket.
    pub fn push(&mut self, raw: &[u8]) {
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        let start = self.buf.len();
        self.buf.extend_from_slice(raw);
        if let Some(c) = &mut self.cipher {
            c.apply(&mut self.buf[start..]);
        }
    }

    /// Next complete packet (`VarInt id | fields`), or `None` if more bytes are needed.
    pub fn next_packet(&mut self) -> Result<Option<Vec<u8>>> {
        let Some((body, used)) = next_frame(&self.buf[self.pos..])? else {
            if self.pos > 64 * 1024 {
                self.buf.drain(..self.pos);
                self.pos = 0;
            }
            return Ok(None);
        };
        let start = self.pos;
        self.pos += used;
        decode_frame_body(
            &self.buf[start + body.start..start + body.end],
            self.threshold,
        )
        .map(Some)
    }

    /// Read from `r` until a packet is available. `Ok(None)` on clean EOF between frames.
    pub async fn read_packet<R>(&mut self, r: &mut R) -> std::io::Result<Option<Vec<u8>>>
    where
        R: tokio::io::AsyncRead + Unpin,
    {
        use tokio::io::AsyncReadExt;
        let mut chunk = [0u8; 16 * 1024];
        loop {
            if let Some(p) = self.next_packet().map_err(to_io)? {
                return Ok(Some(p));
            }
            let n = r.read(&mut chunk).await?;
            if n == 0 {
                return if self.pos == self.buf.len() {
                    Ok(None)
                } else {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "connection closed mid-frame",
                    ))
                };
            }
            self.push(&chunk[..n]);
        }
    }
}

/// Sending side of one leg: compression, framing, encryption.
#[derive(Debug, Default)]
pub struct Outbound {
    threshold: Option<usize>,
    cipher: Option<StreamCipher>,
}

impl Outbound {
    pub fn new() -> Outbound {
        Outbound::default()
    }

    pub fn threshold(&self) -> Option<usize> {
        self.threshold
    }

    pub fn set_compression(&mut self, threshold: Option<usize>) {
        self.threshold = threshold;
    }

    /// Encrypt everything sent from now on.
    pub fn enable_encryption(&mut self, secret: &[u8; 16]) {
        self.cipher = Some(StreamCipher::encryptor(secret));
    }

    /// [`enable_encryption`](Self::enable_encryption) with a separate key and IV (779+).
    pub fn enable_encryption_with_iv(&mut self, key: &[u8; 16], iv: &[u8; 16]) {
        self.cipher = Some(StreamCipher::encryptor_with_iv(key, iv));
    }

    /// Frame (and compress/encrypt) one packet, appending the wire bytes to `out`.
    pub fn encode_into(&mut self, packet: &[u8], out: &mut Vec<u8>) {
        let start = out.len();
        encode_frame_into(packet, self.threshold, out);
        if let Some(c) = &mut self.cipher {
            c.apply(&mut out[start..]);
        }
    }

    pub fn encode(&mut self, packet: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(packet.len() + 8);
        self.encode_into(packet, &mut out);
        out
    }

    /// Encode and write one packet now (no buffering beyond the socket).
    pub async fn write_packet<W>(&mut self, w: &mut W, packet: &[u8]) -> std::io::Result<()>
    where
        W: tokio::io::AsyncWrite + Unpin,
    {
        use tokio::io::AsyncWriteExt;
        let bytes = self.encode(packet);
        w.write_all(&bytes).await?;
        w.flush().await
    }
}

fn to_io(e: Error) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, e)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn cfb8_nist_vector() {
        // NIST SP 800-38A F.3.7 CFB8-AES128.Encrypt.
        let key: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
        let iv: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let pt = hex("6bc1bee22e409f96e93d7e117393172aae2d");
        let ct = hex("3b79424c9c0dd436bace9e0ed4586a4f32b9");
        let mut enc = StreamCipher::encryptor_with_iv(&key, &iv);
        let mut data = pt.clone();
        enc.apply(&mut data);
        assert_eq!(data, ct);
        let mut dec = StreamCipher::decryptor_with_iv(&key, &iv);
        dec.apply(&mut data);
        assert_eq!(data, pt);
    }

    #[test]
    fn cfb8_streaming_matches_one_shot() {
        let secret = [7u8; 16];
        let msg: Vec<u8> = (0..300u32).map(|i| (i * 31) as u8).collect();
        let mut one = msg.clone();
        StreamCipher::encryptor(&secret).apply(&mut one);
        let mut parts = msg.clone();
        let mut enc = StreamCipher::encryptor(&secret);
        for chunk in parts.chunks_mut(7) {
            enc.apply(chunk);
        }
        assert_eq!(one, parts);
        let mut dec = StreamCipher::decryptor(&secret);
        for chunk in parts.chunks_mut(13) {
            dec.apply(chunk);
        }
        assert_eq!(parts, msg);
    }

    #[test]
    fn frame_uncompressed() {
        let pkt = [0x00, 0x01, 0x02];
        let f = encode_frame(&pkt, None);
        assert_eq!(f, vec![3, 0x00, 0x01, 0x02]);
        let mut buf = f.clone();
        buf.extend_from_slice(&f);
        buf.push(5); // partial next frame
        let out = decode_frames(&mut buf, None).unwrap();
        assert_eq!(out, vec![pkt.to_vec(), pkt.to_vec()]);
        assert_eq!(buf, vec![5]);
    }

    #[test]
    fn frame_compressed() {
        // Below threshold: data length 0.
        let small = [0x2d, 1, 2, 3];
        let f = encode_frame(&small, Some(256));
        assert_eq!(f, vec![5, 0, 0x2d, 1, 2, 3]);
        let mut buf = f;
        assert_eq!(
            decode_frames(&mut buf, Some(256)).unwrap(),
            vec![small.to_vec()]
        );
        // At or above threshold: zlib.
        let big: Vec<u8> = std::iter::repeat_n(0xabu8, 1000).collect();
        let f = encode_frame(&big, Some(256));
        assert!(f.len() < 100);
        let mut buf = f;
        assert_eq!(
            decode_frames(&mut buf, Some(256)).unwrap(),
            vec![big.clone()]
        );
        // Exactly the threshold is compressed.
        let edge = vec![1u8; 256];
        let f = encode_frame(&edge, Some(256));
        assert_ne!(f[1], 0);
        // Declared length mismatch is an error.
        let mut bad = encode_frame(&big, Some(256));
        bad[2] ^= 0x01; // perturb data length VarInt low byte
        assert!(decode_frames(&mut bad, Some(256)).is_err());
    }

    #[test]
    fn frame_limits() {
        // Length prefix above the 3-byte maximum.
        let mut buf = vec![0x80, 0x80, 0x80, 0x01];
        assert!(decode_frames(&mut buf, None).is_err());
        let mut buf = vec![0xff, 0xff, 0xff, 0xff, 0xff];
        assert!(decode_frames(&mut buf, None).is_err());
    }

    #[test]
    fn inbound_outbound_with_encryption_and_compression() {
        let secret = [0x42u8; 16];
        let mut out = Outbound::new();
        let mut inb = Inbound::new();
        // Plain packet, then encryption, then compression switched on mid-stream.
        let mut wire = out.encode(&[0x01, 0xaa]);
        out.enable_encryption(&secret);
        let p2: Vec<u8> = (0..500).map(|i| i as u8).collect();
        wire.extend(out.encode(&[0x03, 0x00])); // pretend SetCompression(0)
        out.set_compression(Some(0));
        wire.extend(out.encode(&p2));
        wire.extend(out.encode(&[0x05]));

        // Deliver in awkward chunks; enable features right after the triggering packets.
        let mut got = Vec::new();
        let mut chunks = wire.chunks(3);
        let mut stage = 0;
        loop {
            match inb.next_packet().unwrap() {
                Some(p) => {
                    got.push(p);
                    stage += 1;
                    if stage == 1 {
                        inb.enable_encryption(&secret);
                    } else if stage == 2 {
                        inb.set_compression(Some(0));
                    }
                }
                None => match chunks.next() {
                    Some(c) => inb.push(c),
                    None => break,
                },
            }
        }
        assert_eq!(
            got,
            vec![vec![0x01, 0xaa], vec![0x03, 0x00], p2, vec![0x05]]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn async_read_write() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let secret = [9u8; 16];
        let writer = tokio::spawn(async move {
            let mut out = Outbound::new();
            out.enable_encryption(&secret);
            out.set_compression(Some(16));
            for i in 0..20u8 {
                out.write_packet(&mut a, &vec![i; i as usize * 10 + 1])
                    .await
                    .unwrap();
            }
        });
        let mut inb = Inbound::new();
        inb.enable_encryption(&secret);
        inb.set_compression(Some(16));
        for i in 0..20u8 {
            let p = inb.read_packet(&mut b).await.unwrap().unwrap();
            assert_eq!(p, vec![i; i as usize * 10 + 1]);
        }
        writer.await.unwrap();
        assert!(inb.read_packet(&mut b).await.unwrap().is_none());
    }
}
