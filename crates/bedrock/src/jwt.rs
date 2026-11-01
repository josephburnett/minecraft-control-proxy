//! Minimal compact JWS (JWT) support for the Bedrock login: ES384 signing and verification with
//! P-384 keys, and RS256 verification for service-issued tokens checked against a JWKS.
//!
//! This is private to the bedrock crate until `auth` exposes an equivalent `auth::jwt`; the two
//! should then be deduplicated.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use p384::ecdsa::signature::{Signer, Verifier};
use p384::ecdsa::{Signature, SigningKey, VerifyingKey};
use p384::pkcs8::{DecodePublicKey, EncodePublicKey};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "jwt: {}", self.0)
    }
}

impl std::error::Error for Error {}

fn err<T>(msg: impl Into<String>) -> Result<T, Error> {
    Err(Error(msg.into()))
}

/// A P-384 key pair used for a login session (also the ECDH key).
#[derive(Clone)]
pub struct KeyPair {
    pub signing: SigningKey,
}

impl std::fmt::Debug for KeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KeyPair({})", self.public_b64())
    }
}

impl KeyPair {
    /// Fresh random key from the OS RNG.
    pub fn generate() -> KeyPair {
        loop {
            let mut b = [0u8; 48];
            getrandom::fill(&mut b).expect("OS random number generator unavailable");
            if let Ok(k) = SigningKey::from_slice(&b) {
                return KeyPair { signing: k };
            }
        }
    }

    /// From a 48-byte big-endian scalar (tests and persisted keys).
    pub fn from_scalar(bytes: &[u8]) -> Result<KeyPair, Error> {
        SigningKey::from_slice(bytes)
            .map(|signing| KeyPair { signing })
            .map_err(|e| Error(format!("bad private key: {e}")))
    }

    pub fn verifying(&self) -> VerifyingKey {
        *self.signing.verifying_key()
    }

    /// X.509 SubjectPublicKeyInfo DER of the public key.
    pub fn public_der(&self) -> Vec<u8> {
        public_key_der(&self.verifying())
    }

    /// Standard base64 of the SPKI DER: the `x5u` / `identityPublicKey` / `cpk` form.
    pub fn public_b64(&self) -> String {
        STANDARD.encode(self.public_der())
    }

    pub fn secret_scalar(&self) -> Vec<u8> {
        self.signing.to_bytes().to_vec()
    }
}

pub fn public_key_der(key: &VerifyingKey) -> Vec<u8> {
    key.to_public_key_der()
        .map(|d| d.as_bytes().to_vec())
        .unwrap_or_default()
}

/// Parse a standard-base64 SPKI DER P-384 public key (as found in `x5u`, `cpk`, `identityPublicKey`).
pub fn parse_public_key_b64(b64: &str) -> Result<VerifyingKey, Error> {
    let der = STANDARD
        .decode(b64.trim())
        .map_err(|e| Error(format!("public key base64: {e}")))?;
    VerifyingKey::from_public_key_der(&der).map_err(|e| Error(format!("public key DER: {e}")))
}

pub fn b64url(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

/// Decode base64url, tolerating padding.
pub fn b64url_decode(s: &str) -> Result<Vec<u8>, Error> {
    URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .map_err(|e| Error(format!("base64url: {e}")))
}

/// A parsed but not yet verified compact JWS.
#[derive(Debug, Clone)]
pub struct Jws {
    pub header: Map<String, Value>,
    pub claims: Map<String, Value>,
    /// `base64url(header) "." base64url(payload)`, the signed bytes.
    pub signing_input: String,
    pub signature: Vec<u8>,
}

impl Jws {
    pub fn parse(token: &str) -> Result<Jws, Error> {
        let token = token.trim();
        let mut parts = token.split('.');
        let (Some(h), Some(p), Some(s), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return err("not a compact JWS");
        };
        let header: Map<String, Value> = serde_json::from_slice(&b64url_decode(h)?)
            .map_err(|e| Error(format!("header json: {e}")))?;
        let claims: Map<String, Value> = serde_json::from_slice(&b64url_decode(p)?)
            .map_err(|e| Error(format!("claims json: {e}")))?;
        Ok(Jws {
            header,
            claims,
            signing_input: format!("{h}.{p}"),
            signature: b64url_decode(s)?,
        })
    }

    pub fn alg(&self) -> &str {
        self.header.get("alg").and_then(Value::as_str).unwrap_or("")
    }

    pub fn kid(&self) -> Option<&str> {
        self.header.get("kid").and_then(Value::as_str)
    }

    /// The `x5u` header (base64 SPKI DER of the signer in Bedrock usage).
    pub fn x5u(&self) -> Option<&str> {
        self.header.get("x5u").and_then(Value::as_str)
    }

    pub fn claim_str(&self, name: &str) -> Option<&str> {
        self.claims.get(name).and_then(Value::as_str)
    }

    pub fn verify_es384(&self, key: &VerifyingKey) -> Result<(), Error> {
        if self.alg() != "ES384" {
            return err(format!("expected ES384, got {:?}", self.alg()));
        }
        let sig = Signature::from_slice(&self.signature)
            .map_err(|e| Error(format!("ES384 signature: {e}")))?;
        key.verify(self.signing_input.as_bytes(), &sig)
            .map_err(|_| Error("ES384 signature mismatch".into()))
    }

    /// Verify RS256 against an RSA public key given as big-endian modulus and exponent.
    pub fn verify_rs256(&self, n: &[u8], e: &[u8]) -> Result<(), Error> {
        if self.alg() != "RS256" {
            return err(format!("expected RS256, got {:?}", self.alg()));
        }
        rsa::verify_pkcs1v15_sha256(n, e, self.signing_input.as_bytes(), &self.signature)
    }

    /// Check `exp` / `nbf` against `now` (unix seconds) with `leeway` seconds of tolerance.
    pub fn check_time(&self, now: i64, leeway: i64) -> Result<(), Error> {
        if let Some(exp) = self.claims.get("exp").and_then(Value::as_f64)
            && (now - leeway) as f64 > exp
        {
            return err("token expired");
        }
        if let Some(nbf) = self.claims.get("nbf").and_then(Value::as_f64)
            && ((now + leeway) as f64) < nbf
        {
            return err("token not yet valid");
        }
        Ok(())
    }
}

/// Sign `claims` with ES384. The header is `{"alg":"ES384","x5u":<signer SPKI b64>}` plus
/// `extra_header` entries, matching what gophertunnel (go-jose) produces for Bedrock.
pub fn sign_es384(key: &KeyPair, claims: &Value, extra_header: &[(&str, Value)]) -> String {
    let mut header = Map::new();
    header.insert("alg".into(), Value::String("ES384".into()));
    for (k, v) in extra_header {
        header.insert((*k).to_string(), v.clone());
    }
    header.insert("x5u".into(), Value::String(key.public_b64()));
    let h = b64url(
        serde_json::to_string(&header)
            .unwrap_or_default()
            .as_bytes(),
    );
    let p = b64url(serde_json::to_string(claims).unwrap_or_default().as_bytes());
    let input = format!("{h}.{p}");
    let sig: Signature = key.signing.sign(input.as_bytes());
    format!("{input}.{}", b64url(&sig.to_bytes()))
}

/// Unix time now in seconds.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// RSASSA-PKCS1-v1_5 with SHA-256 verification on a tiny hand-rolled big integer. Only public-key
/// operations are needed (no secrets involved), so constant time is not a concern.
mod rsa {
    use super::{Error, err};
    use sha2::{Digest, Sha256};

    /// Little-endian u32 limbs.
    type Big = Vec<u32>;

    fn from_be(b: &[u8]) -> Big {
        let mut v = Vec::with_capacity(b.len() / 4 + 1);
        let mut i = b.len();
        while i > 0 {
            let start = i.saturating_sub(4);
            let mut limb = 0u32;
            for &byte in &b[start..i] {
                limb = (limb << 8) | byte as u32;
            }
            v.push(limb);
            i = start;
        }
        trim(&mut v);
        v
    }

    fn to_be(a: &Big, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for (i, limb) in a.iter().enumerate() {
            for j in 0..4 {
                let pos = i * 4 + j;
                if pos < len {
                    out[len - 1 - pos] = (limb >> (8 * j)) as u8;
                }
            }
        }
        out
    }

    fn trim(a: &mut Big) {
        while a.last() == Some(&0) {
            a.pop();
        }
    }

    fn cmp(a: &Big, b: &Big) -> std::cmp::Ordering {
        if a.len() != b.len() {
            return a.len().cmp(&b.len());
        }
        for i in (0..a.len()).rev() {
            if a[i] != b[i] {
                return a[i].cmp(&b[i]);
            }
        }
        std::cmp::Ordering::Equal
    }

    fn sub_assign(a: &mut Big, b: &Big) {
        let mut borrow = 0i64;
        for (i, limb) in a.iter_mut().enumerate() {
            let mut d = *limb as i64 - borrow - *b.get(i).unwrap_or(&0) as i64;
            borrow = 0;
            if d < 0 {
                d += 1 << 32;
                borrow = 1;
            }
            *limb = d as u32;
        }
        trim(a);
    }

    fn mul(a: &Big, b: &Big) -> Big {
        let mut r = vec![0u32; a.len() + b.len()];
        for (i, &x) in a.iter().enumerate() {
            let mut carry = 0u64;
            for (j, &y) in b.iter().enumerate() {
                let t = r[i + j] as u64 + x as u64 * y as u64 + carry;
                r[i + j] = t as u32;
                carry = t >> 32;
            }
            r[i + b.len()] = carry as u32;
        }
        trim(&mut r);
        r
    }

    /// a mod m by binary long division.
    fn rem(a: &Big, m: &Big) -> Big {
        let mut r: Big = Vec::new();
        for i in (0..a.len() * 32).rev() {
            // r = r*2 + bit
            let mut carry = (a[i / 32] >> (i % 32)) & 1;
            for limb in r.iter_mut() {
                let next = *limb >> 31;
                *limb = (*limb << 1) | carry;
                carry = next;
            }
            if carry != 0 {
                r.push(carry);
            }
            if cmp(&r, m) != std::cmp::Ordering::Less {
                sub_assign(&mut r, m);
            }
        }
        r
    }

    fn modpow(base: &Big, exp: &Big, m: &Big) -> Big {
        let mut result: Big = vec![1];
        let base = rem(base, m);
        for i in (0..exp.len() * 32).rev() {
            result = rem(&mul(&result, &result), m);
            if (exp[i / 32] >> (i % 32)) & 1 == 1 {
                result = rem(&mul(&result, &base), m);
            }
        }
        result
    }

    const SHA256_PREFIX: [u8; 19] = [
        0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01,
        0x05, 0x00, 0x04, 0x20,
    ];

    pub fn verify_pkcs1v15_sha256(n: &[u8], e: &[u8], msg: &[u8], sig: &[u8]) -> Result<(), Error> {
        let n_big = from_be(n);
        let k = n.iter().skip_while(|&&b| b == 0).count();
        if !(128..=1024).contains(&k) || sig.len() != k {
            return err("RS256 key or signature size invalid");
        }
        let s = from_be(sig);
        if cmp(&s, &n_big) != std::cmp::Ordering::Less {
            return err("RS256 signature out of range");
        }
        let em = to_be(&modpow(&s, &from_be(e), &n_big), k);
        let digest = Sha256::digest(msg);
        let t_len = SHA256_PREFIX.len() + digest.len();
        if k < t_len + 11 {
            return err("RS256 modulus too short");
        }
        let mut expected = vec![0u8, 1];
        expected.resize(k - t_len - 1, 0xff);
        expected.push(0);
        expected.extend_from_slice(&SHA256_PREFIX);
        expected.extend_from_slice(&digest);
        if em == expected {
            Ok(())
        } else {
            err("RS256 signature mismatch")
        }
    }

    #[cfg(test)]
    pub(super) fn modpow_be(b: &[u8], e: &[u8], m: &[u8]) -> Vec<u8> {
        to_be(&modpow(&from_be(b), &from_be(e), &from_be(m)), m.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn es384_sign_verify_and_tamper() {
        let k = KeyPair::generate();
        let tok = sign_es384(&k, &serde_json::json!({"salt": "abc"}), &[]);
        let jws = Jws::parse(&tok).unwrap();
        assert_eq!(jws.alg(), "ES384");
        let key = parse_public_key_b64(jws.x5u().unwrap()).unwrap();
        jws.verify_es384(&key).unwrap();
        assert_eq!(jws.claim_str("salt"), Some("abc"));
        let other = KeyPair::generate();
        assert!(jws.verify_es384(&other.verifying()).is_err());
        // Tamper with payload.
        let mut parts: Vec<&str> = tok.split('.').collect();
        let forged = b64url(br#"{"salt":"abd"}"#);
        parts[1] = &forged;
        let jws2 = Jws::parse(&parts.join(".")).unwrap();
        assert!(jws2.verify_es384(&key).is_err());
    }

    #[test]
    fn spki_round_trip() {
        let k = KeyPair::generate();
        let der = k.public_der();
        assert_eq!(der.len(), 120); // P-384 SPKI DER with uncompressed point
        assert_eq!(
            parse_public_key_b64(&k.public_b64()).unwrap(),
            k.verifying()
        );
    }

    #[test]
    fn modpow_small() {
        // 4^13 mod 497 = 445
        assert_eq!(rsa::modpow_be(&[4], &[13], &[0x01, 0xf1]), vec![0x01, 0xbd]);
    }

    /// RS256 vector: RFC 7515 appendix A.2 key and signature.
    #[test]
    fn rs256_rfc7515() {
        let n = b64url_decode("ofgWCuLjybRlzo0tZWJjNiuSfb4p4fAkd_wWJcyQoTbji9k0l8W26mPddxHmfHQp-Vaw-4qPCJrcS2mJPMEzP1Pt0Bm4d4QlL-yRT-SFd2lZS-pCgNMsD1W_YpRPEwOWvG6b32690r2jZ47soMZo9wGzjb_7OMg0LOL-bSf63kpaSHSXndS5z5rexMdbBYUsLA9e-KXBdQOS-UTo7WTBEMa2R2CapHg665xsmtdVMTBQY4uDZlxvb3qCo5ZwKh9kG4LT6_I5IhlJH7aGhyxXFvUK-DWNmoudF8NAco9_h9iaGNj8q2ethFkMLs91kzk2PAcDTW9gb54h4FRWyuXpoQ").unwrap();
        let e = b64url_decode("AQAB").unwrap();
        let tok = "eyJhbGciOiJSUzI1NiJ9.eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFtcGxlLmNvbS9pc19yb290Ijp0cnVlfQ.cC4hiUPoj9Eetdgtv3hF80EGrhuB__dzERat0XF9g2VtQgr9PJbu3XOiZj5RZmh7AAuHIm4Bh-0Qc_lF5YKt_O8W2Fp5jujGbds9uJdbF9CUAr7t1dnZcAcQjbKBYNX4BAynRFdiuB--f_nZLgrnbyTyWzO75vRK5h6xBArLIARNPvkSjtQBMHlb1L07Qe7K0GarZRmB_eSN9383LcOLn6_dO--xi12jzDwusC-eOkHWEsqtFZESc6BfI7noOPqvhJ1phCnvWh6IeYI2w9QOYEUipUTI8np6LbgGY9Fs98rqVt5AXLIhWkWywlVmtVrBp0igcN_IoypGlUPQGe77Rw";
        let jws = Jws::parse(tok).unwrap();
        jws.verify_rs256(&n, &e).unwrap();
        let mut bad = jws.clone();
        bad.signing_input.push('x');
        assert!(bad.verify_rs256(&n, &e).is_err());
    }
}
