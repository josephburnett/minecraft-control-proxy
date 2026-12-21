//! Handshaking state.

use super::{Packet, ids::handshake::serverbound as sb};
use crate::codec::{Error, Reader, Result, Writer};

/// What the client wants after the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    Status,
    Login,
    /// Login after a `Transfer` packet from another server.
    Transfer,
}

impl Intent {
    pub fn id(self) -> i32 {
        match self {
            Intent::Status => 1,
            Intent::Login => 2,
            Intent::Transfer => 3,
        }
    }

    pub fn from_id(id: i32) -> Option<Intent> {
        match id {
            1 => Some(Intent::Status),
            2 => Some(Intent::Login),
            3 => Some(Intent::Transfer),
            _ => None,
        }
    }
}

/// C->S `intention` (Handshake).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Intention {
    pub protocol_version: i32,
    pub address: String,
    pub port: u16,
    pub intent: Intent,
}

impl Packet for Intention {
    const ID: i32 = sb::INTENTION;
    const SPACE: super::Space = sb::SPACE;

    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let protocol_version = r.varint()?;
        let address = r.string(255)?;
        let port = r.u16()?;
        let id = r.varint()?;
        let intent = Intent::from_id(id).ok_or_else(|| Error::Invalid(format!("intent {id}")))?;
        Ok(Intention {
            protocol_version,
            address,
            port,
            intent,
        })
    }

    fn encode_body(&self, w: &mut Writer) {
        w.varint(self.protocol_version)
            .string(&self.address)
            .u16(self.port)
            .varint(self.intent.id());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::test_util::round_trip;

    #[test]
    fn intention() {
        let p = Intention {
            protocol_version: 777,
            address: "localhost".into(),
            port: 25565,
            intent: Intent::Login,
        };
        let bytes = round_trip(&p);
        assert_eq!(
            bytes,
            [
                &[0x00, 0x89, 0x06, 0x09][..],
                b"localhost",
                &[0x63, 0xdd, 0x02]
            ]
            .concat()
        );
        round_trip(&Intention {
            intent: Intent::Transfer,
            ..p.clone()
        });
        let mut bad = p.encode();
        *bad.last_mut().unwrap() = 9;
        assert!(Intention::decode(&bad).is_err());
    }
}
