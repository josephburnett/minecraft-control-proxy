//! Helpers shared by the session layer tests.

use crate::batch::Compression;
use crate::jwt::KeyPair;
use crate::login::{self, IdentityData};
use crate::packets::{self, Packet};
use crate::session::{ClientLogin, Leg};
use crate::transport::MemTransport;
use serde_json::json;
use std::sync::Arc;

pub const UUID_A: &str = "0b3b6e2e-9a7c-4a8e-9a37-0d3a5c1f8e11";

pub fn identity(name: &str) -> IdentityData {
    IdentityData {
        xuid: String::new(),
        identity: UUID_A.into(),
        display_name: name.into(),
        ..Default::default()
    }
}

pub fn client_data(name: &str) -> serde_json::Map<String, serde_json::Value> {
    json!({
        "GameVersion": "1.26.60", "DeviceOS": 7, "ServerAddress": "127.0.0.1:19132",
        "ThirdPartyName": name, "PlayFabId": "", "SkinId": "skin", "LanguageCode": "en_US",
        "DeviceModel": "Test Device", "ClientRandomId": 42
    })
    .as_object()
    .unwrap()
    .clone()
}

/// A game client's offline (self-signed legacy) login, as `dial_upstream` input.
pub fn game_client(name: &str) -> (KeyPair, ClientLogin) {
    let key = KeyPair::generate();
    let id = identity(name);
    let bytes = login::encode_offline_request(&key, &id, &client_data(name), true);
    let parsed = login::parse_request(&bytes).unwrap();
    (
        key,
        ClientLogin {
            parsed,
            protocol: crate::protocol::PROTOCOL_VERSION,
            identity: id,
            verified: false,
        },
    )
}

pub fn offline_auth(name: &str) -> login::UpstreamAuth {
    login::UpstreamAuth::Offline {
        identity: identity(name),
        legacy: true,
    }
}

/// A pair of logged-in legs over memory, compression none both ways, no encryption (relay and
/// action tests do not need the handshake).
pub fn plain_legs() -> (
    Leg<MemTransport>,
    Arc<MemTransport>,
    Leg<MemTransport>,
    Arc<MemTransport>,
) {
    let (c_proxy, c_peer) = MemTransport::pair();
    let (u_proxy, u_peer) = MemTransport::pair();
    let mut c = Leg::new(Arc::new(c_proxy), "client");
    let mut u = Leg::new(Arc::new(u_proxy), "upstream");
    for l in [&mut c, &mut u] {
        l.enc.enable_compression(Compression::None, 0);
        l.dec.enable_compression(0);
    }
    (c, Arc::new(c_peer), u, Arc::new(u_peer))
}

/// A peer-side leg on a plain transport (compression none, no encryption).
pub fn plain_peer(t: Arc<MemTransport>, name: &'static str) -> Leg<MemTransport> {
    let mut l = Leg::new(t, name);
    l.enc.enable_compression(Compression::None, 0);
    l.dec.enable_compression(0);
    l
}

pub fn pk<P: Packet>(p: &P) -> Vec<u8> {
    packets::encode_packet(p)
}

/// A version 9 serialized sub chunk filled with one runtime id.
pub fn uniform_sub_chunk(y: i8, runtime_id: u32) -> Vec<u8> {
    let mut w = crate::codec::Writer::new();
    w.u8(9);
    w.u8(1);
    w.i8(y);
    w.u8(1); // bits 0, runtime palette
    w.vari32(runtime_id as i32);
    w.into_inner()
}

pub fn air_rid() -> u32 {
    crate::chunk::block_state_hash(&mccore::BlockState::air())
}

pub fn stone_rid() -> u32 {
    crate::chunk::block_state_hash(&mccore::BlockState::new("minecraft:stone"))
}

/// A structurally valid skin as written by gophertunnel's Skin.Marshal.
pub fn skin_bytes() -> Vec<u8> {
    let mut w = crate::codec::Writer::new();
    w.string("skin-id");
    w.bytes(b"{\"geometry\":{\"default\":\"geometry.humanoid.custom\"}}");
    w.u32(2);
    w.u32(1);
    w.bytes(&[0xffu8; 8]);
    w.varu32(1); // one animation
    w.u32(1);
    w.u32(1);
    w.bytes(&[1, 2, 3, 4]);
    w.varu32(1);
    w.f32(2.0);
    w.varu32(0);
    w.u32(0);
    w.u32(0);
    w.bytes(&[]); // cape
    w.bytes(b"{}");
    w.bytes(b"1.14.0");
    w.bytes(b"");
    w.string("cape");
    w.string("full-id");
    w.u8(1);
    w.i32_be(0x11223344);
    w.varu32(1); // persona piece
    w.string("piece");
    w.u32(2);
    w.uuid(&uuid::Uuid::nil());
    w.bool(true);
    w.string("product");
    w.varu32(1); // tint
    w.string("persona_eyes");
    w.raw(&[7u8; 16]);
    w.raw(&[1, 0, 0, 1, 0]);
    w.string("true");
    w.string("hash");
    w.into_inner()
}
