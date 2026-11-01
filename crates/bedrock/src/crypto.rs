//! Bedrock packet encryption.
//!
//! Ported from gophertunnel `minecraft/conn.go` (`enableEncryption`, `encryptionKey`,
//! `handleServerToClientHandshake`) and `minecraft/protocol/packet/encryption.go`:
//!
//! - Key agreement: ECDH on P-384 between the local key and the peer's public key (SPKI DER, base64,
//!   from the peer's JWT `x5u` header or login `cpk`/`identityPublicKey`). The shared secret is the
//!   48-byte big-endian x coordinate. Key = SHA-256(salt || shared secret).
//! - Cipher: AES-256-CTR (128-bit big-endian counter, as Go's `cipher.NewCTR`) with
//!   IV = key[0..12] ++ [0, 0, 0, 2]. One continuous keystream per direction.
//! - Each batch (everything after the `0xFE` byte) gets an 8-byte trailer before encryption:
//!   SHA-256(LE u64 counter || plaintext || key)[0..8]. Send and receive counters are separate and
//!   start at 0.
//! - The server announces the salt in `ServerToClientHandshake`: an ES384 JWT whose header `x5u` is
//!   the server's public key and whose claim `salt` is base64 (gophertunnel writes it unpadded with
//!   the standard alphabet and accepts padded input).

use crate::jwt::{self, Jws, KeyPair};
use aes::Aes256;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use ctr::cipher::{KeyIvInit, StreamCipher};
use p384::ecdsa::VerifyingKey;
use sha2::{Digest, Sha256};

type Ctr = ctr::Ctr128BE<Aes256>;

pub use crate::jwt::Error;

/// Derive the 32-byte session key: SHA-256(salt || ECDH x coordinate).
pub fn derive_key(local: &KeyPair, peer: &VerifyingKey, salt: &[u8]) -> [u8; 32] {
    let shared = p384::ecdh::diffie_hellman(local.signing.as_nonzero_scalar(), peer.as_affine());
    let mut h = Sha256::new();
    h.update(salt);
    h.update(shared.raw_secret_bytes());
    h.finalize().into()
}

/// 16 random bytes for the handshake salt.
pub fn random_salt() -> [u8; 16] {
    let mut s = [0u8; 16];
    getrandom::fill(&mut s).expect("OS random number generator unavailable");
    s
}

fn new_ctr(key: &[u8; 32]) -> Ctr {
    let mut iv = [0u8; 16];
    iv[..12].copy_from_slice(&key[..12]);
    iv[15] = 2;
    Ctr::new(key.into(), &iv.into())
}

fn checksum(counter: u64, data: &[u8], key: &[u8; 32]) -> [u8; 8] {
    let mut h = Sha256::new();
    h.update(counter.to_le_bytes());
    h.update(data);
    h.update(key);
    let d = h.finalize();
    let mut out = [0u8; 8];
    out.copy_from_slice(&d[..8]);
    out
}

/// Outgoing half of a session's encryption.
pub struct Encryptor {
    key: [u8; 32],
    stream: Ctr,
    counter: u64,
}

/// Incoming half of a session's encryption.
pub struct Decryptor {
    key: [u8; 32],
    stream: Ctr,
    counter: u64,
}

/// Build both directions for a session key. Each relay task owns one half.
pub fn session_ciphers(key: [u8; 32]) -> (Encryptor, Decryptor) {
    (
        Encryptor {
            key,
            stream: new_ctr(&key),
            counter: 0,
        },
        Decryptor {
            key,
            stream: new_ctr(&key),
            counter: 0,
        },
    )
}

impl Encryptor {
    /// Encrypt a batch body in place: `body` is everything after the `0xFE` header byte. The
    /// 8-byte trailer is appended, then the whole thing is XORed with the keystream.
    pub fn encrypt(&mut self, body: &mut Vec<u8>) {
        let sum = checksum(self.counter, body, &self.key);
        self.counter = self.counter.wrapping_add(1);
        body.extend_from_slice(&sum);
        self.stream.apply_keystream(body);
    }

    pub fn counter(&self) -> u64 {
        self.counter
    }
}

impl Decryptor {
    /// Decrypt a batch body in place (everything after `0xFE`) and verify its trailer. Returns the
    /// plaintext length (the body without the trailer). The counter advances even on failure,
    /// matching gophertunnel; a failure should end the session.
    pub fn decrypt(&mut self, body: &mut [u8]) -> Result<usize, Error> {
        self.stream.apply_keystream(body);
        let counter = self.counter;
        self.counter = self.counter.wrapping_add(1);
        if body.len() < 8 {
            return Err(Error(format!(
                "encrypted batch must be at least 8 bytes, got {}",
                body.len()
            )));
        }
        let n = body.len() - 8;
        let ours = checksum(counter, &body[..n], &self.key);
        if ours != body[n..] {
            return Err(Error(format!("invalid checksum of batch {counter}")));
        }
        Ok(n)
    }

    pub fn counter(&self) -> u64 {
        self.counter
    }
}

/// Build the `ServerToClientHandshake` JWT for `salt`, signed by `key` (listener side).
pub fn server_handshake_jwt(key: &KeyPair, salt: &[u8]) -> String {
    jwt::sign_es384(
        key,
        &serde_json::json!({ "salt": STANDARD_NO_PAD.encode(salt) }),
        &[],
    )
}

/// Parse and verify a `ServerToClientHandshake` JWT (dialer side). Returns the server's public
/// key and the salt.
pub fn parse_server_handshake(token: &str) -> Result<(VerifyingKey, Vec<u8>), Error> {
    let jws = Jws::parse(token)?;
    let x5u = jws
        .x5u()
        .ok_or_else(|| Error("handshake JWT has no x5u".into()))?;
    let key = jwt::parse_public_key_b64(x5u)?;
    jws.verify_es384(&key)?;
    let salt = jws
        .claim_str("salt")
        .ok_or_else(|| Error("handshake JWT has no salt".into()))?
        .trim_end_matches('=');
    // Standard alphabet per gophertunnel; accept URL-safe too since it is unambiguous.
    let salt = STANDARD_NO_PAD
        .decode(salt)
        .or_else(|_| URL_SAFE_NO_PAD.decode(salt))
        .map_err(|e| Error(format!("salt base64: {e}")))?;
    Ok((key, salt))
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

    // Vectors printed by a throwaway Go program using crypto/ecdh and gophertunnel v1.63.0's
    // packet.Encoder (private scalars 0x11.. and 0x22.., salt "0123456789abcdef").
    const PUB_B: &str = "3076301006072a8648ce3d020106052b81040022036200044f2bda7fd2105f8467e21f45223ad58863ffa4c084832d9f6c64ffc47fdd519727ab53cb71f9c40de24b64acde61f02fc7dce130b612fa5dbcac94573a2354fd005d8e9caefdc5fde48304474708bbd82f77e1fd2c630bea236f6f8dccc1678e";
    const KEY: &str = "df8434824f185bb19521e33092c818b5043c8917d35b601af749db7cae02bd25";
    // Batch of ["hello", "world!"] with compression enabled but below threshold (0xFF), encrypted.
    const BATCH1: &str = "fe35e908107014a33a3d461167dd6f7764ecf3b399c1e1";
    // Second batch on the same stream: [[0x09, 0x01, 0x02]].
    const BATCH2: &str = "feaab9f1ec4d51e9c58d76ebab70";

    #[test]
    fn key_derivation_matches_go() {
        let a = KeyPair::from_scalar(&[0x11; 48]).unwrap();
        let b = KeyPair::from_scalar(&[0x22; 48]).unwrap();
        assert_eq!(b.public_der(), hex(PUB_B));
        let k = derive_key(&a, &b.verifying(), b"0123456789abcdef");
        assert_eq!(k.to_vec(), hex(KEY));
        // Symmetric.
        assert_eq!(derive_key(&b, &a.verifying(), b"0123456789abcdef"), k);
    }

    #[test]
    fn encrypt_matches_go_stream() {
        let key: [u8; 32] = hex(KEY).try_into().unwrap();
        let (mut enc, mut dec) = session_ciphers(key);
        let mut body = vec![0xff, 5, b'h', b'e', b'l', b'l', b'o', 6];
        body.extend_from_slice(b"world!");
        enc.encrypt(&mut body);
        assert_eq!(body, hex(BATCH1)[1..]);
        let mut body2 = vec![0xff, 3, 0x09, 0x01, 0x02];
        enc.encrypt(&mut body2);
        assert_eq!(body2, hex(BATCH2)[1..]);

        let mut c1 = hex(BATCH1)[1..].to_vec();
        let n = dec.decrypt(&mut c1).unwrap();
        assert_eq!(
            &c1[..n],
            &[
                0xff, 5, b'h', b'e', b'l', b'l', b'o', 6, b'w', b'o', b'r', b'l', b'd', b'!'
            ]
        );
        let mut c2 = hex(BATCH2)[1..].to_vec();
        let n = dec.decrypt(&mut c2).unwrap();
        assert_eq!(&c2[..n], &[0xff, 3, 0x09, 0x01, 0x02]);
    }

    #[test]
    fn round_trip_and_tamper() {
        let key = [7u8; 32];
        let (mut enc, mut dec) = session_ciphers(key);
        for i in 0..5u8 {
            let plain = vec![i; 100 + i as usize];
            let mut b = plain.clone();
            enc.encrypt(&mut b);
            let n = dec.decrypt(&mut b).unwrap();
            assert_eq!(&b[..n], &plain[..]);
        }
        let mut b = vec![1, 2, 3];
        enc.encrypt(&mut b);
        b[1] ^= 0x40;
        assert!(dec.decrypt(&mut b).is_err());
        // Too short.
        let (_, mut dec2) = session_ciphers(key);
        assert!(dec2.decrypt(&mut [1, 2, 3]).is_err());
        // Out of order (replay with wrong counter) fails.
        let (mut e3, mut d3) = session_ciphers(key);
        let mut a = vec![1];
        let mut b2 = vec![2];
        e3.encrypt(&mut a);
        e3.encrypt(&mut b2);
        assert!(d3.decrypt(&mut b2).is_err());
    }

    #[test]
    fn handshake_jwt_round_trip() {
        let server = KeyPair::generate();
        let client = KeyPair::generate();
        let salt = random_salt();
        let token = server_handshake_jwt(&server, &salt);
        let (server_pub, got_salt) = parse_server_handshake(&token).unwrap();
        assert_eq!(got_salt, salt);
        assert_eq!(server_pub, server.verifying());
        assert_eq!(
            derive_key(&client, &server_pub, &got_salt),
            derive_key(&server, &client.verifying(), &salt)
        );
        assert!(parse_server_handshake("a.b.c").is_err());
    }
}
