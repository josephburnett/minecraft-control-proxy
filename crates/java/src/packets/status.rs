//! Status state (server list ping) and the status JSON.

use super::{
    Packet,
    ids::status::{clientbound as cb, serverbound as sb},
    marker_packet,
};
use crate::codec::{Reader, Result, Writer};
use serde::{Deserialize, Serialize};

marker_packet!(
    /// C->S `status_request`.
    StatusRequest = sb::STATUS_REQUEST
);

/// C->S `ping_request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PingRequest {
    pub timestamp: i64,
}

impl Packet for PingRequest {
    const ID: i32 = sb::PING_REQUEST;
    const SPACE: super::Space = sb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PingRequest {
            timestamp: r.i64()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.i64(self.timestamp);
    }
}

/// S->C `status_response`: the status JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusResponse {
    pub json: String,
}

impl StatusResponse {
    pub fn status(&self) -> serde_json::Result<ServerStatus> {
        serde_json::from_str(&self.json)
    }
}

impl Packet for StatusResponse {
    const ID: i32 = cb::STATUS_RESPONSE;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(StatusResponse {
            json: r.string(32767)?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.string(&self.json);
    }
}

/// S->C `pong_response` (status).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PongResponse {
    pub timestamp: i64,
}

impl Packet for PongResponse {
    const ID: i32 = cb::PONG_RESPONSE;
    const SPACE: super::Space = cb::SPACE;
    fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PongResponse {
            timestamp: r.i64()?,
        })
    }
    fn encode_body(&self, w: &mut Writer) {
        w.i64(self.timestamp);
    }
}

/// The status JSON (`version`, `players`, `description`, ...).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerStatus {
    pub version: StatusVersion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub players: Option<StatusPlayers>,
    /// Text component (JSON).
    #[serde(default)]
    pub description: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favicon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enforces_secure_chat: Option<bool>,
}

impl ServerStatus {
    /// Message of the day as plain text.
    pub fn description_plain(&self) -> String {
        crate::text::plain_from_json(&self.description)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusVersion {
    pub name: String,
    pub protocol: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusPlayers {
    pub max: i64,
    pub online: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sample: Vec<StatusPlayer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusPlayer {
    pub name: String,
    pub id: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::test_util::round_trip;

    #[test]
    fn packets_round_trip() {
        round_trip(&StatusRequest);
        round_trip(&PingRequest {
            timestamp: 123456789,
        });
        round_trip(&PongResponse { timestamp: -1 });
        round_trip(&StatusResponse {
            json: r#"{"version":{"name":"26.3","protocol":777}}"#.into(),
        });
    }

    #[test]
    fn status_json() {
        let json = r#"{"version":{"name":"26.3","protocol":777},
            "players":{"max":20,"online":1,"sample":[{"name":"Joe","id":"4566e69f-c907-48ee-8d71-d7ba5aa00d20"}]},
            "description":{"text":"A ","extra":[{"text":"Minecraft","color":"gold"}," Server"]},
            "enforcesSecureChat":true}"#;
        let s = StatusResponse { json: json.into() }.status().unwrap();
        assert_eq!(s.version.protocol, 777);
        assert_eq!(s.players.as_ref().unwrap().sample[0].name, "Joe");
        assert_eq!(s.description_plain(), "A Minecraft Server");
        assert_eq!(s.enforces_secure_chat, Some(true));
        let s2: ServerStatus = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(s, s2);
        // Legacy string description.
        let s: ServerStatus =
            serde_json::from_str(r#"{"version":{"name":"x","protocol":1},"description":"§aHi"}"#)
                .unwrap();
        assert_eq!(s.description_plain(), "Hi");
    }
}
