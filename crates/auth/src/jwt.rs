//! JWT helpers: base64url, claim decoding without verification, and JWS compact ES256/ES384
//! signing and verification. The bedrock crate reuses these for the Login packet JWTs.
//!
//! Signatures use the JWS encoding (raw big-endian `r || s`, 64 bytes for ES256, 96 for ES384),
//! not DER. Headers are serialized with sorted keys (`{"alg":..,"x5u":..}`), which is also what
//! go-jose produces for the vanilla-equivalent tokens gophertunnel builds.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use p256::ecdsa::signature::{Signer as _, Verifier as _};
use p384::pkcs8::{DecodePublicKey as _, EncodePublicKey as _};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Error;

/// URL-safe base64 without padding (RFC 7515 `BASE64URL`).
pub fn b64url_encode(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

/// Decode URL-safe base64, tolerating trailing `=` padding.
pub fn b64url_decode(s: &str) -> Result<Vec<u8>, Error> {
    URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .map_err(|e| Error::Protocol(format!("base64url: {e}")))
}

/// Standard base64 with padding (used for `x5u`, `cpk` and `identityPublicKey` values).
pub fn b64_encode(data: &[u8]) -> String {
    STANDARD.encode(data)
}

pub fn b64_decode(s: &str) -> Result<Vec<u8>, Error> {
    STANDARD
        .decode(s.trim())
        .map_err(|e| Error::Protocol(format!("base64: {e}")))
}

fn split(token: &str) -> Result<(&str, &str, &str), Error> {
    let token = token.trim();
    let mut it = token.split('.');
    match (it.next(), it.next(), it.next(), it.next()) {
        (Some(h), Some(p), Some(s), None) if !h.is_empty() && !p.is_empty() => Ok((h, p, s)),
        _ => Err(Error::Protocol(
            "malformed JWT (expected three parts)".into(),
        )),
    }
}

/// Decoded JOSE header of a compact JWS, unverified.
pub fn decode_header(token: &str) -> Result<serde_json::Value, Error> {
    let (h, _, _) = split(token)?;
    serde_json::from_slice(&b64url_decode(h)?)
        .map_err(|e| Error::Protocol(format!("JWT header: {e}")))
}

/// Claims of a compact JWS **without verifying the signature**. Use only to read data from a
/// token that a trusted service handed to us over TLS (identity, expiry).
pub fn decode_claims<T: DeserializeOwned>(token: &str) -> Result<T, Error> {
    let (_, p, _) = split(token)?;
    serde_json::from_slice(&b64url_decode(p)?)
        .map_err(|e| Error::Protocol(format!("JWT claims: {e}")))
}

fn signing_input(
    alg: &str,
    extra_header: &serde_json::Value,
    claims: &impl Serialize,
) -> Result<String, Error> {
    let mut header = match extra_header {
        serde_json::Value::Object(m) => m.clone(),
        serde_json::Value::Null => serde_json::Map::new(),
        _ => return Err(Error::Protocol("JWT header must be an object".into())),
    };
    header.insert("alg".into(), serde_json::Value::String(alg.into()));
    let header = serde_json::to_vec(&header).map_err(|e| Error::Protocol(e.to_string()))?;
    let claims = serde_json::to_vec(claims).map_err(|e| Error::Protocol(e.to_string()))?;
    Ok(format!(
        "{}.{}",
        b64url_encode(&header),
        b64url_encode(&claims)
    ))
}

/// Sign `claims` as an ES384 JWS. `extra_header` (an object or `null`) is merged into the
/// header; `alg` is always set to `ES384`.
pub fn sign_es384(
    extra_header: &serde_json::Value,
    claims: &impl Serialize,
    key: &p384::ecdsa::SigningKey,
) -> Result<String, Error> {
    let input = signing_input("ES384", extra_header, claims)?;
    let sig: p384::ecdsa::Signature = key.sign(input.as_bytes());
    Ok(format!("{input}.{}", b64url_encode(&sig.to_bytes())))
}

/// Sign `claims` as an ES256 JWS.
pub fn sign_es256(
    extra_header: &serde_json::Value,
    claims: &impl Serialize,
    key: &p256::ecdsa::SigningKey,
) -> Result<String, Error> {
    let input = signing_input("ES256", extra_header, claims)?;
    let sig: p256::ecdsa::Signature = key.sign(input.as_bytes());
    Ok(format!("{input}.{}", b64url_encode(&sig.to_bytes())))
}

fn check_alg(token: &str, want: &str) -> Result<(), Error> {
    let alg = decode_header(token)?
        .get("alg")
        .and_then(|a| a.as_str())
        .map(str::to_owned)
        .unwrap_or_default();
    if alg != want {
        return Err(Error::Protocol(format!("JWT alg {alg:?}, expected {want}")));
    }
    Ok(())
}

/// Verify an ES384 JWS and return its claims.
pub fn verify_es384(
    token: &str,
    key: &p384::ecdsa::VerifyingKey,
) -> Result<serde_json::Value, Error> {
    check_alg(token, "ES384")?;
    let (h, p, s) = split(token)?;
    let sig = p384::ecdsa::Signature::from_slice(&b64url_decode(s)?)
        .map_err(|_| Error::Protocol("ES384 signature encoding".into()))?;
    key.verify(format!("{h}.{p}").as_bytes(), &sig)
        .map_err(|_| Error::Denied("ES384 signature does not verify".into()))?;
    decode_claims(token)
}

/// Verify an ES256 JWS and return its claims.
pub fn verify_es256(
    token: &str,
    key: &p256::ecdsa::VerifyingKey,
) -> Result<serde_json::Value, Error> {
    check_alg(token, "ES256")?;
    let (h, p, s) = split(token)?;
    let sig = p256::ecdsa::Signature::from_slice(&b64url_decode(s)?)
        .map_err(|_| Error::Protocol("ES256 signature encoding".into()))?;
    key.verify(format!("{h}.{p}").as_bytes(), &sig)
        .map_err(|_| Error::Denied("ES256 signature does not verify".into()))?;
    decode_claims(token)
}

/// SubjectPublicKeyInfo DER of a P-384 key (what Bedrock calls the identity public key).
pub fn p384_spki_der(key: &p384::ecdsa::VerifyingKey) -> Vec<u8> {
    key.to_public_key_der()
        .map(|d| d.as_bytes().to_vec())
        .expect("P-384 SPKI encoding cannot fail")
}

/// Standard-base64 SPKI DER: the `x5u` header, `identityPublicKey` and `cpk` format.
pub fn p384_x5u(key: &p384::ecdsa::VerifyingKey) -> String {
    b64_encode(&p384_spki_der(key))
}

/// Parse a P-384 public key given as SPKI DER or as a SEC1 point (uncompressed or compressed).
pub fn parse_p384_public_key(bytes: &[u8]) -> Result<p384::ecdsa::VerifyingKey, Error> {
    if let Ok(k) = p384::ecdsa::VerifyingKey::from_public_key_der(bytes) {
        return Ok(k);
    }
    p384::ecdsa::VerifyingKey::from_sec1_bytes(bytes)
        .map_err(|_| Error::Protocol("not a P-384 public key (SPKI DER or SEC1)".into()))
}

/// Parse an `x5u`/`cpk` value (standard base64 SPKI DER).
pub fn parse_x5u(value: &str) -> Result<p384::ecdsa::VerifyingKey, Error> {
    parse_p384_public_key(&b64_decode(value)?)
}

/// Generate a fresh P-384 signing key from the OS RNG.
pub fn generate_p384() -> Result<p384::ecdsa::SigningKey, Error> {
    loop {
        let mut b = [0u8; 48];
        getrandom::fill(&mut b).map_err(|e| Error::Io(format!("rng: {e}")))?;
        if let Ok(k) = p384::ecdsa::SigningKey::from_slice(&b) {
            return Ok(k);
        }
    }
}

/// Generate a fresh P-256 signing key from the OS RNG.
pub fn generate_p256() -> Result<p256::ecdsa::SigningKey, Error> {
    loop {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).map_err(|e| Error::Io(format!("rng: {e}")))?;
        if let Ok(k) = p256::ecdsa::SigningKey::from_slice(&b) {
            return Ok(k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn base64url_roundtrip() {
        let data = [0xfbu8, 0xff, 0x00, 0x10];
        assert_eq!(b64url_encode(&data), "-_8AEA");
        assert_eq!(b64url_decode("-_8AEA").unwrap(), data);
        assert_eq!(b64url_decode("-_8AEA==").unwrap(), data);
        assert!(b64url_decode("***").is_err());
    }

    #[test]
    fn es384_sign_verify_roundtrip() {
        let key = generate_p384().unwrap();
        let x5u = p384_x5u(key.verifying_key());
        let claims =
            json!({"identityPublicKey": x5u, "certificateAuthority": true, "nbf": 1, "exp": 2});
        let token = sign_es384(&json!({"x5u": x5u}), &claims, &key).unwrap();

        let header = decode_header(&token).unwrap();
        assert_eq!(header, json!({"alg": "ES384", "x5u": x5u}));
        // Header JSON is emitted with sorted keys, like go-jose.
        let raw =
            String::from_utf8(b64url_decode(token.split('.').next().unwrap()).unwrap()).unwrap();
        assert!(raw.starts_with("{\"alg\":\"ES384\",\"x5u\":"));
        let sig = b64url_decode(token.split('.').nth(2).unwrap()).unwrap();
        assert_eq!(sig.len(), 96);

        // Verify with the RustCrypto verifier recovered from the x5u header.
        let vk = parse_x5u(header["x5u"].as_str().unwrap()).unwrap();
        assert_eq!(verify_es384(&token, &vk).unwrap(), claims);
        let raw_sig = p384::ecdsa::Signature::from_slice(&sig).unwrap();
        let (h, p) = (
            token.split('.').next().unwrap(),
            token.split('.').nth(1).unwrap(),
        );
        assert!(vk.verify(format!("{h}.{p}").as_bytes(), &raw_sig).is_ok());

        // Tampering breaks it.
        let other = generate_p384().unwrap();
        assert!(verify_es384(&token, other.verifying_key()).is_err());
        let mut parts: Vec<&str> = token.split('.').collect();
        let forged = b64url_encode(br#"{"identityPublicKey":"x"}"#);
        parts[1] = &forged;
        assert!(verify_es384(&parts.join("."), &vk).is_err());
        // Wrong algorithm is rejected before verification.
        let p256key = generate_p256().unwrap();
        let es256 = sign_es256(&serde_json::Value::Null, &claims, &p256key).unwrap();
        assert!(verify_es384(&es256, &vk).is_err());
    }

    #[test]
    fn es256_sign_verify_roundtrip() {
        let key = generate_p256().unwrap();
        let token = sign_es256(&json!({"typ": "JWT"}), &json!({"sub": "me"}), &key).unwrap();
        assert_eq!(decode_header(&token).unwrap()["alg"], "ES256");
        assert_eq!(
            verify_es256(&token, key.verifying_key()).unwrap()["sub"],
            "me"
        );
        assert_eq!(
            b64url_decode(token.split('.').nth(2).unwrap())
                .unwrap()
                .len(),
            64
        );
    }

    #[test]
    fn public_key_formats() {
        let key = generate_p384().unwrap();
        let vk = key.verifying_key();
        let der = p384_spki_der(vk);
        assert_eq!(der.len(), 120);
        assert_eq!(&parse_p384_public_key(&der).unwrap(), vk);
        let sec1 = vk.to_sec1_bytes();
        assert_eq!(sec1.len(), 97);
        assert_eq!(&parse_p384_public_key(&sec1).unwrap(), vk);
        assert!(parse_p384_public_key(b"nope").is_err());
    }

    #[test]
    fn decode_claims_without_verification() {
        #[derive(serde::Deserialize)]
        struct C {
            xid: String,
        }
        let t = format!(
            "{}.{}.sig",
            b64url_encode(br#"{"alg":"RS256"}"#),
            b64url_encode(br#"{"xid":"2535"}"#)
        );
        assert_eq!(decode_claims::<C>(&t).unwrap().xid, "2535");
        assert!(decode_claims::<C>("a.b").is_err());
    }
}
