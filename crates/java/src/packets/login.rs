//! Login state.
//!
//! Sequence: C->S [`Hello`]; S->C [`EncryptionRequest`]; C->S [`Key`]; (both enable
//! encryption); S->C [`LoginCompression`] (optional); S->C [`LoginFinished`]; C->S
//! [`LoginAcknowledged`] (switches to configuration). Offline servers skip the encryption pair.

use super::{
    CookieKey, CookiePayload, GameProfile, Packet,
    ids::login::{clientbound as cb, serverbound as sb},
    marker_packet, wrapper_packet,
};
use crate::codec::{Reader, Result, Writer};
use uuid::Uuid;

/// C->S `hello` (Login Start).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub name: String,
    /// The client's profile UUID (unused by vanilla servers).
    pub uuid: Uuid,
}

impl Packet for Hello {
    const ID: i32 = sb::HELLO;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Hello {
            name: r.string(16)?,
            uuid: r.uuid()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.string(&self.name).uuid(&self.uuid);
    }
}

/// C->S `key` (Encryption Response): RSA-encrypted shared secret and verify token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub shared_secret: Vec<u8>,
    pub verify_token: Vec<u8>,
}

impl Packet for Key {
    const ID: i32 = sb::KEY;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Key {
            shared_secret: r.byte_array(1024)?.to_vec(),
            verify_token: r.byte_array(1024)?.to_vec(),
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.byte_array(&self.shared_secret)
            .byte_array(&self.verify_token);
    }
}

/// C->S `custom_query_answer` (Login Plugin Response).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomQueryAnswer {
    pub message_id: i32,
    /// `None` when the client did not understand the request (vanilla always).
    pub data: Option<Vec<u8>>,
}

impl Packet for CustomQueryAnswer {
    const ID: i32 = sb::CUSTOM_QUERY_ANSWER;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(CustomQueryAnswer {
            message_id: r.varint()?,
            data: r.option(|r| Ok(r.take_rest().to_vec()))?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.message_id).option(&self.data, |w, d| {
            w.bytes(d);
        });
    }
}

marker_packet!(
    /// C->S `login_acknowledged`: switches to configuration.
    LoginAcknowledged = sb::LOGIN_ACKNOWLEDGED
);

wrapper_packet!(
    /// C->S `cookie_response` (login).
    CookieResponse(CookiePayload) = sb::COOKIE_RESPONSE
);

/// S->C `login_disconnect`: reason as a JSON text component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginDisconnect {
    pub reason_json: String,
}

impl LoginDisconnect {
    /// Disconnect with a plain message.
    pub fn plain(message: &str) -> LoginDisconnect {
        LoginDisconnect {
            reason_json: serde_json::json!({ "text": message }).to_string(),
        }
    }

    pub fn reason(&self) -> String {
        crate::text::plain_from_json_str(&self.reason_json)
    }
}

impl Packet for LoginDisconnect {
    const ID: i32 = cb::LOGIN_DISCONNECT;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(LoginDisconnect {
            reason_json: r.string(262144)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.string(&self.reason_json);
    }
}

/// S->C `hello` (Encryption Request).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptionRequest {
    /// Empty from vanilla servers.
    pub server_id: String,
    /// DER SubjectPublicKeyInfo.
    pub public_key: Vec<u8>,
    pub verify_token: Vec<u8>,
    /// Whether the client should call the session server's `join`.
    pub should_authenticate: bool,
}

impl Packet for EncryptionRequest {
    const ID: i32 = cb::HELLO;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(EncryptionRequest {
            server_id: r.string(20)?,
            public_key: r.byte_array(1024)?.to_vec(),
            verify_token: r.byte_array(1024)?.to_vec(),
            should_authenticate: r.bool()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.string(&self.server_id)
            .byte_array(&self.public_key)
            .byte_array(&self.verify_token)
            .bool(self.should_authenticate);
    }
}

/// S->C `login_finished` (Login Success).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginFinished {
    pub profile: GameProfile,
    /// Added in 26.x: the server's session id for this login.
    pub session_id: Uuid,
}

impl Packet for LoginFinished {
    const ID: i32 = cb::LOGIN_FINISHED;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(LoginFinished {
            profile: GameProfile::read(r)?,
            session_id: r.uuid()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        self.profile.write(w);
        w.uuid(&self.session_id);
    }
}

/// S->C `login_compression` (Set Compression). Negative disables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginCompression {
    pub threshold: i32,
}

impl Packet for LoginCompression {
    const ID: i32 = cb::LOGIN_COMPRESSION;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(LoginCompression {
            threshold: r.varint()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.threshold);
    }
}

/// S->C `custom_query` (Login Plugin Request). The client must answer each one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomQuery {
    pub message_id: i32,
    pub channel: String,
    pub data: Vec<u8>,
}

impl Packet for CustomQuery {
    const ID: i32 = cb::CUSTOM_QUERY;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(CustomQuery {
            message_id: r.varint()?,
            channel: r.identifier()?,
            data: r.take_rest().to_vec(),
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.message_id)
            .identifier(&self.channel)
            .bytes(&self.data);
    }
}

wrapper_packet!(
    /// S->C `cookie_request` (login).
    CookieRequest(CookieKey) = cb::COOKIE_REQUEST
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::Property;
    use crate::packets::test_util::round_trip;

    #[test]
    fn round_trips() {
        let u = Uuid::from_u128(0x4566e69f_c907_48ee_8d71_d7ba5aa00d20);
        round_trip(&Hello {
            name: "Joe".into(),
            uuid: u,
        });
        round_trip(&Key {
            shared_secret: vec![1; 128],
            verify_token: vec![2; 128],
        });
        round_trip(&CustomQueryAnswer {
            message_id: 5,
            data: None,
        });
        round_trip(&CustomQueryAnswer {
            message_id: 5,
            data: Some(vec![1, 2]),
        });
        round_trip(&LoginAcknowledged);
        round_trip(&CookieResponse(CookiePayload {
            key: "minecraft:c".into(),
            payload: Some(vec![9]),
        }));
        round_trip(&LoginDisconnect::plain("bye"));
        round_trip(&EncryptionRequest {
            server_id: String::new(),
            public_key: vec![0x30; 162],
            verify_token: vec![1, 2, 3, 4],
            should_authenticate: true,
        });
        round_trip(&LoginFinished {
            profile: GameProfile {
                uuid: u,
                name: "Joe".into(),
                properties: vec![Property {
                    name: "textures".into(),
                    value: "e30=".into(),
                    signature: Some("sig".into()),
                }],
            },
            session_id: Uuid::from_u128(7),
        });
        round_trip(&LoginCompression { threshold: 256 });
        round_trip(&LoginCompression { threshold: -1 });
        round_trip(&CustomQuery {
            message_id: 1,
            channel: "velocity:player_info".into(),
            data: vec![1],
        });
        round_trip(&CookieRequest(CookieKey("minecraft:c".into())));
    }

    #[test]
    fn known_bytes() {
        assert_eq!(
            LoginCompression { threshold: 256 }.encode(),
            vec![0x03, 0x80, 0x02]
        );
        assert_eq!(LoginAcknowledged.encode(), vec![0x03]);
        assert_eq!(LoginDisconnect::plain("x").reason(), "x");
        let hello = Hello {
            name: "a".into(),
            uuid: Uuid::nil(),
        }
        .encode();
        assert_eq!(&hello[..3], &[0x00, 0x01, b'a']);
        assert_eq!(hello.len(), 3 + 16);
    }
}
