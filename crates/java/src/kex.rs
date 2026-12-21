//! Login key exchange of Java 26.4 (protocol 779), which replaced the RSA handshake of
//! [`crate::crypto`] with X25519 + HKDF-SHA256.
//!
//! Everything here was read out of the 26.4.1 jars (`net.minecraft.util.crypto.*`,
//! `ServerLoginPacketListenerImpl`, the client's `ClientHandshakePacketListenerImpl`) and is
//! checked byte for byte against vectors produced by those classes (`tests/kexvectors/`).
//! The protocol note with the full packet flow and what was verified how is
//! `docs/JAVA-LOGIN-779.md`.
//!
//! # Flow
//!
//! ```text
//!  client                                            server
//!  hello(name, uuid)                          ->
//!                                             <-     key(salt, server_id, server_key, authenticate)
//!  [session server join, when asked to]
//!  key(client_key, signature)                 ->
//!                                                    [verify signature; session server hasJoined]
//!                                             <-     apply_options(ENCRYPTION)      plaintext
//!  options_applied                            ->                                    plaintext
//!  ======== both directions AES-128-CFB8 from the next byte on ========
//!                                             <-     setup_compression(threshold)   (optional)
//!                                             <-     login_finished(.., options)
//!  login_acknowledged                         ->                                    uncompressed
//!  ======== both directions compressed from the next packet on, when options has COMPRESSION ====
//! ```
//!
//! An offline-mode server sends no `key` and no `apply_options`: the connection stays
//! unencrypted and only the compression half above happens.
//!
//! # Driving it
//!
//! Client-facing leg (the proxy is the server):
//!
//! 1. After the client's `hello`, build a [`ServerExchange`] with the proxy's [`KeyPair`] and
//!    the name from `hello`, and send [`ServerExchange::request`].
//! 2. Read the client's [`ServerboundKey`] and call [`ServerExchange::finish`]: it checks the
//!    signature and returns the [`SessionKeys`].
//! 3. When authenticating, call the session server's `hasJoined` with the name from `hello` and
//!    [`SessionKeys::session_digest`] as `serverId`.
//! 4. Send [`ApplyOptions`] with [`FLAG_ENCRYPTION`] unencrypted, read [`OptionsApplied`]
//!    unencrypted, then install [`SessionKeys::streams`]`(Role::Server)` on both directions.
//!
//! Upstream leg (the proxy is the client):
//!
//! 1. On the server's [`ClientboundKey`], call [`respond`] with the name sent in `hello` and a
//!    fresh [`KeyPair`].
//! 2. If [`ClientboundKey::should_authenticate`], call the session server's `join` with
//!    [`SessionKeys::session_digest`] as `serverId` *before* sending the reply (the server
//!    starts `hasJoined` as soon as it has the reply).
//! 3. Send [`ClientExchange::reply`].
//! 4. On [`ApplyOptions`] with [`FLAG_ENCRYPTION`]: send [`OptionsApplied`] unencrypted, then
//!    install [`SessionKeys::streams`]`(Role::Client)` on both directions. The server sends
//!    nothing between `apply_options` and our `options_applied`, so nothing is in flight.
//! 5. [`SetupCompression`] only announces the threshold; remember it. Compression starts when
//!    `login_finished` carries [`FLAG_COMPRESSION`] in its trailing options byte
//!    ([`login_finished_options`]): send `login_acknowledged` uncompressed, then compress both
//!    directions.

use crate::codec::{Error as CodecError, Reader, Result as CodecResult, Writer};
use aes::Aes128;
use aes::cipher::{BlockCipherEncrypt, KeyInit as _};
use hkdf::Hkdf;
use hmac::{Hmac, Mac as _};
use rand_core::{OsRng, RngCore};
use sha2::Sha256;
use std::fmt;
use x25519_dalek::StaticSecret;

#[cfg(test)]
mod live;
#[cfg(test)]
mod tests;

/// First protocol version that uses this exchange (Java 26.4).
pub const FIRST_PROTOCOL: i32 = 779;

/// Login packet ids of protocol 779 that this module needs (from the 26.4.1 data generator's
/// `reports/packets.json`). Kept here so the module stands alone; `clientbound::KEY` and
/// `serverbound::KEY` reuse the ids of the old encryption request and response.
pub mod ids {
    pub mod clientbound {
        pub const KEY: i32 = 0x01;
        pub const LOGIN_FINISHED: i32 = 0x02;
        pub const SETUP_COMPRESSION: i32 = 0x03;
        pub const APPLY_OPTIONS: i32 = 0x06;
    }
    pub mod serverbound {
        pub const KEY: i32 = 0x01;
        pub const LOGIN_ACKNOWLEDGED: i32 = 0x03;
        pub const OPTIONS_APPLIED: i32 = 0x05;
    }
}

/// Options bit: encrypt the connection (`ConnectionOptionsPacket.FLAG_ENCRYPTION`).
pub const FLAG_ENCRYPTION: u8 = 1;
/// Options bit: compress the connection (`ConnectionOptionsPacket.FLAG_COMPRESSION`).
pub const FLAG_COMPRESSION: u8 = 2;

/// The name vanilla servers give themselves in the exchange and send as `server_id`.
pub const SERVER_NAME: &str = "server";
/// Longest `server_id` the `key` packet allows.
pub const MAX_SERVER_ID_LEN: usize = 20;
/// Longest player name (`hello`), which is the client's name in the exchange.
pub const MAX_NAME_LEN: usize = 16;

/// `SessionKeyExchange.SALT`: three big-endian longs appended to the per-connection salt.
const STATIC_SALT: [i64; 3] = [
    3195254534265565831,
    8302438179253405948,
    6794457759077931664,
];
/// `SessionKeys.DIGEST_SEPARATOR` (`+`).
const SEPARATOR: u8 = 43;
/// DER SubjectPublicKeyInfo header of an X25519 key (OID 1.3.101.110), followed by the 32 key
/// bytes.
const SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];
/// Length of an X25519 SubjectPublicKeyInfo.
pub const PUBLIC_KEY_DER_LEN: usize = 44;
/// The codec's limit for an encoded public key (`ByteBufCodecs.x590PublicKeyCodec`).
const MAX_PUBLIC_KEY_DER_LEN: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KexError {
    /// The peer's public key is a small-order point: the shared secret would be all zero
    /// (Java's XDH key agreement refuses these too).
    WeakPublicKey,
    /// The client's signature does not match the exchange (wrong name, protocol, salt or key,
    /// or tampering in transit).
    BadSignature,
    /// A name that cannot appear on the wire.
    BadName(String),
}

impl fmt::Display for KexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KexError::WeakPublicKey => write!(f, "key exchange: peer sent a small-order key"),
            KexError::BadSignature => write!(f, "key exchange: signature mismatch"),
            KexError::BadName(n) => write!(f, "key exchange: unusable name {n:?}"),
        }
    }
}

impl std::error::Error for KexError {}

/// Which end of the connection we are. The server is Mojang's side `A`, the client side `B`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Server,
    Client,
}

/// An X25519 public key as it travels: the raw 32 bytes of the u coordinate.
///
/// The bytes are kept exactly as received because both sides feed the DER encoding into the
/// digests.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublicKey(pub [u8; 32]);

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", hex(&self.0))
    }
}

impl PublicKey {
    /// DER SubjectPublicKeyInfo, what Java's `PublicKey.getEncoded()` returns.
    pub fn to_der(&self) -> [u8; PUBLIC_KEY_DER_LEN] {
        let mut der = [0u8; PUBLIC_KEY_DER_LEN];
        der[..SPKI_PREFIX.len()].copy_from_slice(&SPKI_PREFIX);
        der[SPKI_PREFIX.len()..].copy_from_slice(&self.0);
        der
    }

    /// Parse a DER SubjectPublicKeyInfo; only X25519 keys are accepted.
    pub fn from_der(der: &[u8]) -> CodecResult<PublicKey> {
        match der.strip_prefix(&SPKI_PREFIX).map(<[u8; 32]>::try_from) {
            Some(Ok(key)) => Ok(PublicKey(key)),
            _ => Err(CodecError::Invalid(format!(
                "not an X25519 public key ({} bytes of DER)",
                der.len()
            ))),
        }
    }

    fn read(r: &mut Reader<'_>) -> CodecResult<PublicKey> {
        PublicKey::from_der(r.byte_array(MAX_PUBLIC_KEY_DER_LEN)?)
    }

    fn write(&self, w: &mut Writer) {
        w.byte_array(&self.to_der());
    }
}

/// An X25519 key pair. A vanilla server keeps one for all connections; a client makes a fresh
/// one per login.
#[derive(Clone)]
pub struct KeyPair {
    secret: StaticSecret,
    public: PublicKey,
}

impl fmt::Debug for KeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyPair")
            .field("public", &self.public)
            .finish_non_exhaustive()
    }
}

impl KeyPair {
    /// A fresh random key pair.
    pub fn generate() -> KeyPair {
        let mut private = [0u8; 32];
        OsRng.fill_bytes(&mut private);
        KeyPair::from_private(private)
    }

    /// The key pair of a given private scalar (clamped as X25519 prescribes).
    pub fn from_private(private: [u8; 32]) -> KeyPair {
        let secret = StaticSecret::from(private);
        let public = PublicKey(x25519_dalek::PublicKey::from(&secret).to_bytes());
        KeyPair { secret, public }
    }

    pub fn public(&self) -> PublicKey {
        self.public
    }

    /// The X25519 shared secret with `peer`.
    fn agree(&self, peer: &PublicKey) -> Result<[u8; 32], KexError> {
        let shared = self
            .secret
            .diffie_hellman(&x25519_dalek::PublicKey::from(peer.0));
        if !shared.was_contributory() {
            return Err(KexError::WeakPublicKey);
        }
        Ok(shared.to_bytes())
    }
}

/// What both sides agree on besides the keys (`SessionCommonInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    /// The protocol version of the connection (779 for 26.4).
    pub protocol_version: i32,
    /// The server's per-connection salt from the `key` packet.
    pub salt: i64,
    /// `should_authenticate` from the `key` packet.
    pub authenticate: bool,
}

/// S->C `key`: the server's half of the exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientboundKey {
    pub salt: i64,
    /// The server's name in the exchange; vanilla sends [`SERVER_NAME`].
    pub server_id: String,
    pub server_key: PublicKey,
    /// Whether the client must `join` the session server (vanilla servers always set this; an
    /// offline-mode server does not send the packet at all).
    pub should_authenticate: bool,
}

/// C->S `key`: the client's public key and its signature over the whole exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerboundKey {
    pub client_key: PublicKey,
    /// [`SessionKeys::signature`] as the client computed it.
    pub signature: [u8; 32],
}

/// S->C `apply_options`: switch on the transport options in `options` ([`FLAG_ENCRYPTION`],
/// [`FLAG_COMPRESSION`]). Vanilla only ever sends [`FLAG_ENCRYPTION`] here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyOptions {
    pub options: u8,
}

impl ApplyOptions {
    pub fn encryption(&self) -> bool {
        self.options & FLAG_ENCRYPTION != 0
    }
    pub fn compression(&self) -> bool {
        self.options & FLAG_COMPRESSION != 0
    }
}

/// C->S `options_applied`: the client is ready for the options of [`ApplyOptions`]. No fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsApplied;

/// S->C `setup_compression`: the threshold that applies once `login_finished` switches
/// compression on. Unlike before 779 this packet does not itself change the framing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetupCompression {
    pub threshold: i32,
}

/// Whole-packet encode and decode shared by the packets of this module, shaped like
/// [`crate::packets::Packet`] but with the 779 ids fixed here.
pub trait KexPacket: Sized {
    const ID: i32;

    /// Decode the fields (after the id).
    fn decode_body(r: &mut Reader<'_>) -> CodecResult<Self>;

    /// Encode the fields (after the id).
    fn encode_body(&self, w: &mut Writer);

    /// Decode a whole packet buffer (`VarInt id | fields`), requiring every byte to be used.
    fn decode(packet: &[u8]) -> CodecResult<Self> {
        let mut r = Reader::new(packet);
        let id = r.varint()?;
        if id != Self::ID {
            return Err(CodecError::UnexpectedId {
                expected: Self::ID,
                got: id,
            });
        }
        let p = Self::decode_body(&mut r)?;
        r.finish()?;
        Ok(p)
    }

    /// Encode as a whole packet buffer (`VarInt id | fields`).
    fn encode(&self) -> Vec<u8> {
        let mut w = Writer::with_capacity(96);
        w.varint(Self::ID);
        self.encode_body(&mut w);
        w.into_inner()
    }
}

impl KexPacket for ClientboundKey {
    const ID: i32 = ids::clientbound::KEY;
    fn decode_body(r: &mut Reader<'_>) -> CodecResult<Self> {
        Ok(ClientboundKey {
            salt: r.i64()?,
            server_id: r.string(MAX_SERVER_ID_LEN)?,
            server_key: PublicKey::read(r)?,
            should_authenticate: r.bool()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.i64(self.salt).string(&self.server_id);
        self.server_key.write(w);
        w.bool(self.should_authenticate);
    }
}

impl KexPacket for ServerboundKey {
    const ID: i32 = ids::serverbound::KEY;
    fn decode_body(r: &mut Reader<'_>) -> CodecResult<Self> {
        let client_key = PublicKey::read(r)?;
        let mut signature = [0u8; 32];
        signature.copy_from_slice(r.bytes(32)?);
        Ok(ServerboundKey {
            client_key,
            signature,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        self.client_key.write(w);
        w.bytes(&self.signature);
    }
}

impl KexPacket for ApplyOptions {
    const ID: i32 = ids::clientbound::APPLY_OPTIONS;
    fn decode_body(r: &mut Reader<'_>) -> CodecResult<Self> {
        Ok(ApplyOptions { options: r.u8()? })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.u8(self.options);
    }
}

impl KexPacket for OptionsApplied {
    const ID: i32 = ids::serverbound::OPTIONS_APPLIED;
    fn decode_body(_: &mut Reader<'_>) -> CodecResult<Self> {
        Ok(OptionsApplied)
    }
    fn encode_body(&self, _: &mut Writer) {}
}

impl KexPacket for SetupCompression {
    const ID: i32 = ids::clientbound::SETUP_COMPRESSION;
    fn decode_body(r: &mut Reader<'_>) -> CodecResult<Self> {
        Ok(SetupCompression {
            threshold: r.varint()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.threshold);
    }
}

/// The options byte that ends a 779 `login_finished` packet (after the game profile and the
/// session id): [`FLAG_COMPRESSION`] when both sides start compressing after
/// `login_acknowledged`. `None` for an empty packet.
pub fn login_finished_options(packet: &[u8]) -> Option<u8> {
    packet.last().copied()
}

/// A copy of a 779 `login_finished` packet with its options byte replaced, for relaying the
/// packet to a leg whose compression differs from the leg it came from.
pub fn with_login_finished_options(packet: &[u8], options: u8) -> Vec<u8> {
    let mut out = packet.to_vec();
    if let Some(last) = out.last_mut() {
        *last = options;
    }
    out
}

/// Key and IV of one direction's AES-128-CFB8 stream.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StreamKey {
    pub key: [u8; 16],
    pub iv: [u8; 16],
}

impl fmt::Debug for StreamKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamKey").finish_non_exhaustive()
    }
}

/// AES-128-CFB8 stream state for one direction, with a separate key and IV (before 779 the
/// IV was the key; see [`crate::frame::StreamCipher`]).
#[derive(Clone)]
pub struct Cfb8 {
    cipher: Aes128,
    register: [u8; 16],
    decrypt: bool,
}

impl fmt::Debug for Cfb8 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cfb8")
            .field("decrypt", &self.decrypt)
            .finish_non_exhaustive()
    }
}

impl Cfb8 {
    fn new(stream: &StreamKey, decrypt: bool) -> Cfb8 {
        Cfb8 {
            cipher: Aes128::new(&stream.key.into()),
            register: stream.iv,
            decrypt,
        }
    }

    /// Cipher for bytes we send on `stream`.
    pub fn encryptor(stream: &StreamKey) -> Cfb8 {
        Cfb8::new(stream, false)
    }

    /// Cipher for bytes we receive on `stream`.
    pub fn decryptor(stream: &StreamKey) -> Cfb8 {
        Cfb8::new(stream, true)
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

/// Both directions of one end's encrypted connection.
#[derive(Debug, Clone)]
pub struct Streams {
    /// Decrypts what the peer sends.
    pub inbound: Cfb8,
    /// Encrypts what we send.
    pub outbound: Cfb8,
}

/// Everything derived from a finished exchange (`SessionKeys`). Both ends compute the same
/// value; the server additionally checks the client's [`SessionKeys::signature`].
#[derive(Clone, PartialEq, Eq)]
pub struct SessionKeys {
    server_to_client: StreamKey,
    client_to_server: StreamKey,
    signature: [u8; 32],
    session_digest: String,
}

impl fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionKeys").finish_non_exhaustive()
    }
}

/// The server's and the client's public half of the exchange (`PublicPeerInfo` A and B).
#[derive(Debug, Clone, Copy)]
struct Peers<'a> {
    server_name: &'a str,
    server_key: &'a PublicKey,
    client_name: &'a str,
    client_key: &'a PublicKey,
}

type HmacSha256 = Hmac<Sha256>;

fn hmac(key: &[u8; 32], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac =
        <HmacSha256 as hmac::KeyInit>::new_from_slice(key).expect("HMAC accepts any key length");
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

impl SessionKeys {
    /// Derive the session keys from the X25519 shared secret, as
    /// `SessionKeyExchange.createSessionKeys` does.
    fn derive(shared: &[u8; 32], params: &Params, peers: &Peers<'_>) -> SessionKeys {
        // HKDF-SHA256 extract: salt = connection salt (big-endian long) | static salt.
        let mut salt = Vec::with_capacity(32);
        salt.extend_from_slice(&params.salt.to_be_bytes());
        for word in STATIC_SALT {
            salt.extend_from_slice(&word.to_be_bytes());
        }
        let hk = Hkdf::<Sha256>::new(Some(&salt), shared);
        let connection = format!(
            "a={};b={};protocol={}",
            peers.server_name, peers.client_name, params.protocol_version
        );
        let auth = format!("a={};b={}", peers.server_name, peers.client_name);
        let expand = |info: String, out: &mut [u8]| {
            hk.expand(info.as_bytes(), out)
                .expect("16 and 32 bytes are valid HKDF-SHA256 output lengths");
        };
        let mut key_a_to_b = [0u8; 16];
        let mut key_b_to_a = [0u8; 16];
        let mut key_auth = [0u8; 32];
        let mut key_integrity = [0u8; 32];
        expand(format!("a_to_b;{connection}"), &mut key_a_to_b);
        expand(format!("b_to_a;{connection}"), &mut key_b_to_a);
        expand(format!("authenticate;{auth}"), &mut key_auth);
        expand(format!("verify;{auth}"), &mut key_integrity);

        let server_der = peers.server_key.to_der();
        let client_der = peers.client_key.to_der();

        // SessionKeys.computeIntegrityDigest: binds protocol, salt, the authenticate flag and
        // both names and keys.
        let signature = hmac(
            &key_integrity,
            &[
                &params.protocol_version.to_be_bytes(),
                &[SEPARATOR],
                &params.salt.to_be_bytes(),
                &[SEPARATOR],
                &[if params.authenticate { 1 } else { 2 }],
                &[SEPARATOR],
                peers.server_name.as_bytes(),
                &[SEPARATOR],
                &server_der,
                &[SEPARATOR],
                peers.client_name.as_bytes(),
                &[SEPARATOR],
                &client_der,
            ],
        );

        // SessionKeys.computeKeysAuthenticationDigest: 25 bytes of HMAC as base32hex.
        let digest = hmac(&key_auth, &[&server_der, &[SEPARATOR], &client_der]);
        let session_digest = base32hex(&digest[..25]);

        // StreamCryptoUtils.IVGenerator: java.util.Random seeded with the hash code of the
        // integrity digest; the first 16 bytes are the server-to-client IV.
        let mut random = JavaRandom::new(java_bytes_hash_code(&signature) as i64);
        let mut iv_server_to_client = [0u8; 16];
        let mut iv_client_to_server = [0u8; 16];
        random.next_bytes(&mut iv_server_to_client);
        random.next_bytes(&mut iv_client_to_server);

        SessionKeys {
            server_to_client: StreamKey {
                key: key_a_to_b,
                iv: iv_server_to_client,
            },
            client_to_server: StreamKey {
                key: key_b_to_a,
                iv: iv_client_to_server,
            },
            signature,
            session_digest,
        }
    }

    /// The client's signature over the exchange (an HMAC-SHA256), sent in [`ServerboundKey`].
    pub fn signature(&self) -> &[u8; 32] {
        &self.signature
    }

    /// Whether `signature` is the one this exchange produces (constant time).
    pub fn verify_signature(&self, signature: &[u8]) -> bool {
        signature.len() == self.signature.len()
            && self
                .signature
                .iter()
                .zip(signature)
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0
    }

    /// The `serverId` for the session server: the client passes it to `join`, the server to
    /// `hasJoined` (40 base32hex characters; it replaces the SHA-1 hash of the RSA handshake).
    pub fn session_digest(&self) -> &str {
        &self.session_digest
    }

    /// Key and IV of the server-to-client stream.
    pub fn server_to_client(&self) -> &StreamKey {
        &self.server_to_client
    }

    /// Key and IV of the client-to-server stream.
    pub fn client_to_server(&self) -> &StreamKey {
        &self.client_to_server
    }

    /// Fresh cipher states for `role`'s end of the connection. Install them when the options
    /// switch happens (see the module documentation), once per connection.
    pub fn streams(&self, role: Role) -> Streams {
        let (inbound, outbound) = match role {
            Role::Server => (&self.client_to_server, &self.server_to_client),
            Role::Client => (&self.server_to_client, &self.client_to_server),
        };
        Streams {
            inbound: Cfb8::decryptor(inbound),
            outbound: Cfb8::encryptor(outbound),
        }
    }
}

fn check_name(name: &str, max: usize) -> Result<(), KexError> {
    if name.encode_utf16().count() > max {
        return Err(KexError::BadName(name.to_owned()));
    }
    Ok(())
}

/// The server's side of one login (the proxy's client-facing leg).
#[derive(Debug, Clone)]
pub struct ServerExchange {
    key_pair: KeyPair,
    params: Params,
    server_id: String,
    client_name: String,
}

impl ServerExchange {
    /// Start an exchange with the client that sent `hello` with `client_name`, using a random
    /// salt and the vanilla server name. `authenticate` asks the client to `join` the session
    /// server.
    pub fn new(
        key_pair: &KeyPair,
        protocol_version: i32,
        client_name: &str,
        authenticate: bool,
    ) -> Result<ServerExchange, KexError> {
        let params = Params {
            protocol_version,
            salt: OsRng.next_u64() as i64,
            authenticate,
        };
        ServerExchange::with_params(key_pair, params, SERVER_NAME, client_name)
    }

    /// Start an exchange with every input chosen by the caller.
    pub fn with_params(
        key_pair: &KeyPair,
        params: Params,
        server_id: &str,
        client_name: &str,
    ) -> Result<ServerExchange, KexError> {
        check_name(server_id, MAX_SERVER_ID_LEN)?;
        check_name(client_name, MAX_NAME_LEN)?;
        Ok(ServerExchange {
            key_pair: key_pair.clone(),
            params,
            server_id: server_id.to_owned(),
            client_name: client_name.to_owned(),
        })
    }

    pub fn params(&self) -> &Params {
        &self.params
    }

    /// The `key` packet to send to the client.
    pub fn request(&self) -> ClientboundKey {
        ClientboundKey {
            salt: self.params.salt,
            server_id: self.server_id.clone(),
            server_key: self.key_pair.public(),
            should_authenticate: self.params.authenticate,
        }
    }

    /// Finish with the client's reply: derive the keys and check the client's signature.
    pub fn finish(&self, reply: &ServerboundKey) -> Result<SessionKeys, KexError> {
        let shared = self.key_pair.agree(&reply.client_key)?;
        let keys = SessionKeys::derive(
            &shared,
            &self.params,
            &Peers {
                server_name: &self.server_id,
                server_key: &self.key_pair.public(),
                client_name: &self.client_name,
                client_key: &reply.client_key,
            },
        );
        if !keys.verify_signature(&reply.signature) {
            return Err(KexError::BadSignature);
        }
        Ok(keys)
    }
}

/// The client's side of one login (the proxy's upstream leg), finished.
#[derive(Debug, Clone)]
pub struct ClientExchange {
    pub keys: SessionKeys,
    /// The `key` packet to send to the server, after the session server `join` when
    /// `should_authenticate`.
    pub reply: ServerboundKey,
    /// The server asked for a session server `join` with [`SessionKeys::session_digest`].
    pub should_authenticate: bool,
}

/// Answer the server's `key` packet as the client that sent `hello` with `client_name` on a
/// connection of `protocol_version`, using `key_pair` (a fresh one per login).
pub fn respond(
    request: &ClientboundKey,
    protocol_version: i32,
    client_name: &str,
    key_pair: &KeyPair,
) -> Result<ClientExchange, KexError> {
    check_name(client_name, MAX_NAME_LEN)?;
    let params = Params {
        protocol_version,
        salt: request.salt,
        authenticate: request.should_authenticate,
    };
    let shared = key_pair.agree(&request.server_key)?;
    let keys = SessionKeys::derive(
        &shared,
        &params,
        &Peers {
            server_name: &request.server_id,
            server_key: &request.server_key,
            client_name,
            client_key: &key_pair.public(),
        },
    );
    let reply = ServerboundKey {
        client_key: key_pair.public(),
        signature: *keys.signature(),
    };
    Ok(ClientExchange {
        keys,
        reply,
        should_authenticate: request.should_authenticate,
    })
}

/// `java.util.Arrays.hashCode(byte[])`: bytes are signed.
fn java_bytes_hash_code(bytes: &[u8]) -> i32 {
    bytes.iter().fold(1i32, |h, b| {
        h.wrapping_mul(31).wrapping_add(i32::from(*b as i8))
    })
}

/// `java.util.Random`: the 48-bit linear congruential generator.
struct JavaRandom {
    seed: u64,
}

impl JavaRandom {
    const MULTIPLIER: u64 = 0x5_DEEC_E66D;
    const MASK: u64 = (1 << 48) - 1;

    fn new(seed: i64) -> JavaRandom {
        JavaRandom {
            seed: (seed as u64 ^ Self::MULTIPLIER) & Self::MASK,
        }
    }

    fn next_int(&mut self) -> i32 {
        self.seed = (self.seed.wrapping_mul(Self::MULTIPLIER).wrapping_add(0xB)) & Self::MASK;
        (self.seed >> 16) as i32
    }

    /// `Random.nextBytes`: each `nextInt` yields four bytes, least significant first.
    fn next_bytes(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(4) {
            let word = self.next_int().to_le_bytes();
            chunk.copy_from_slice(&word[..chunk.len()]);
        }
    }
}

/// Base32 with the extended hex alphabet (RFC 4648 section 7), upper case. Padding is not
/// produced: the only input here is 25 bytes, a whole number of 5-byte groups.
fn base32hex(data: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let mut out = String::with_capacity(data.len().div_ceil(5) * 8);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for b in data {
        acc = (acc << 8) | u32::from(*b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
