//! Login encryption: the server's RSA-1024 key and verify token, the client's encrypted shared
//! secret, and the session-server hash.
//!
//! Flow (see the wiki's "Protocol encryption"): the server sends its public key (DER
//! SubjectPublicKeyInfo) and a random verify token; the client picks a 16-byte shared secret,
//! encrypts it and the token with RSA PKCS#1 v1.5 under the server key, and both sides switch
//! to AES-128-CFB8 with the secret as key and IV. For online mode the client calls the session
//! server's `join` with [`server_hash`] and the server checks `hasJoined` with the same hash.

use rand_core::{OsRng, RngCore};
use rsa::pkcs8::{DecodePublicKey, EncodePublicKey};
use rsa::{Pkcs1v15Encrypt, RsaPrivateKey, RsaPublicKey};
use sha1::{Digest, Sha1};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CryptoError(pub String);

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "crypto: {}", self.0)
    }
}

impl std::error::Error for CryptoError {}

fn err(e: impl fmt::Display) -> CryptoError {
    CryptoError(e.to_string())
}

/// The server side of the key exchange (the proxy's client-facing leg).
pub struct ServerKey {
    private: RsaPrivateKey,
    public_der: Vec<u8>,
}

impl fmt::Debug for ServerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerKey")
            .field("public_der_len", &self.public_der.len())
            .finish_non_exhaustive()
    }
}

impl ServerKey {
    /// Generate an RSA-1024 keypair, as the vanilla server does at startup.
    pub fn generate() -> Result<ServerKey, CryptoError> {
        let private = RsaPrivateKey::new(&mut OsRng, 1024).map_err(err)?;
        let public_der = RsaPublicKey::from(&private)
            .to_public_key_der()
            .map_err(err)?
            .as_bytes()
            .to_vec();
        Ok(ServerKey {
            private,
            public_der,
        })
    }

    /// Public key as DER SubjectPublicKeyInfo (the `EncryptionRequest` public key field).
    pub fn public_der(&self) -> &[u8] {
        &self.public_der
    }

    /// Decrypt an `EncryptionResponse` field.
    pub fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        self.private
            .decrypt(Pkcs1v15Encrypt, ciphertext)
            .map_err(err)
    }

    /// Decrypt and check an `EncryptionResponse`: returns the 16-byte shared secret if the
    /// verify token matches.
    pub fn open_response(
        &self,
        encrypted_secret: &[u8],
        encrypted_token: &[u8],
        expected_token: &[u8],
    ) -> Result<[u8; 16], CryptoError> {
        let token = self.decrypt(encrypted_token)?;
        if token != expected_token {
            return Err(CryptoError("verify token mismatch".into()));
        }
        let secret = self.decrypt(encrypted_secret)?;
        secret
            .try_into()
            .map_err(|s: Vec<u8>| CryptoError(format!("shared secret is {} bytes", s.len())))
    }
}

/// Random 4-byte verify token (vanilla's length).
pub fn new_verify_token() -> [u8; 4] {
    let mut t = [0u8; 4];
    OsRng.fill_bytes(&mut t);
    t
}

/// Random 16-byte shared secret.
pub fn new_shared_secret() -> [u8; 16] {
    let mut s = [0u8; 16];
    OsRng.fill_bytes(&mut s);
    s
}

/// Encrypt `data` with the server's public key (DER SubjectPublicKeyInfo) using RSA PKCS#1
/// v1.5, as the client does for the shared secret and the verify token.
pub fn encrypt_for_server(public_der: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let key = RsaPublicKey::from_public_key_der(public_der).map_err(err)?;
    key.encrypt(&mut OsRng, Pkcs1v15Encrypt, data).map_err(err)
}

/// The client side of an `EncryptionResponse`: encrypted secret and encrypted token.
pub fn client_response(
    public_der: &[u8],
    shared_secret: &[u8; 16],
    verify_token: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), CryptoError> {
    Ok((
        encrypt_for_server(public_der, shared_secret)?,
        encrypt_for_server(public_der, verify_token)?,
    ))
}

/// Render a SHA-1 digest the way Java's `new BigInteger(digest).toString(16)` does: signed
/// two's complement, leading `-` for negative values, no leading zeros.
pub fn java_hex_digest(digest: &[u8]) -> String {
    let negative = digest.first().is_some_and(|b| b & 0x80 != 0);
    let mut bytes = digest.to_vec();
    if negative {
        // Two's complement negation.
        let mut carry = true;
        for b in bytes.iter_mut().rev() {
            *b = !*b;
            if carry {
                let (v, c) = b.overflowing_add(1);
                *b = v;
                carry = c;
            }
        }
    }
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let trimmed = hex.trim_start_matches('0');
    let body = if trimmed.is_empty() { "0" } else { trimmed };
    if negative {
        format!("-{body}")
    } else {
        body.to_owned()
    }
}

/// The session server hash: SHA-1 over server id (ASCII), shared secret and public key DER.
pub fn server_hash(server_id: &str, shared_secret: &[u8], public_der: &[u8]) -> String {
    let mut h = Sha1::new();
    h.update(server_id.as_bytes());
    h.update(shared_secret);
    h.update(public_der);
    java_hex_digest(&h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha1_java(s: &str) -> String {
        java_hex_digest(&Sha1::digest(s.as_bytes()))
    }

    #[test]
    fn java_hex_known_answers() {
        // Examples from the wiki's encryption page.
        assert_eq!(
            sha1_java("Notch"),
            "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
        );
        assert_eq!(
            sha1_java("jeb_"),
            "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"
        );
        assert_eq!(
            sha1_java("simon"),
            "88e16a1019277b15d58faf0541e11910eb756f6"
        );
        assert_eq!(server_hash("Notch", &[], &[]), sha1_java("Notch"));
        assert_eq!(java_hex_digest(&[0, 0]), "0");
        assert_eq!(java_hex_digest(&[0xff, 0xff]), "-1");
        assert_eq!(java_hex_digest(&[0x80, 0x00]), "-8000");
    }

    #[test]
    fn rsa_round_trip() {
        let key = ServerKey::generate().unwrap();
        // DER SPKI for RSA-1024 is 162 bytes.
        assert_eq!(key.public_der().len(), 162);
        let token = new_verify_token();
        let secret = new_shared_secret();
        let (enc_secret, enc_token) = client_response(key.public_der(), &secret, &token).unwrap();
        assert_eq!(enc_secret.len(), 128);
        assert_eq!(
            key.open_response(&enc_secret, &enc_token, &token).unwrap(),
            secret
        );
        assert!(
            key.open_response(&enc_secret, &enc_token, &[0, 0, 0, 0])
                .is_err()
        );
        assert!(key.decrypt(&[1, 2, 3]).is_err());
        assert!(encrypt_for_server(&[1, 2, 3], b"x").is_err());
    }
}
