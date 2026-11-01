//! Test support: a minimal game client that answers the server the way the vanilla client
//! does (login, configuration, keep-alives, teleports, chunk batches), so the proxy can be
//! exercised end to end without a real client.

use crate::crypto;
use crate::packets::config::{SelectKnownPacksClientbound, SelectKnownPacksServerbound};
use crate::packets::handshake::{Intent, Intention};
use crate::packets::login::{EncryptionRequest, Hello, Key, LoginCompression, LoginDisconnect};
use crate::packets::login::{LoginAcknowledged, LoginFinished};
use crate::packets::play::{AcceptTeleportation, MovePlayerPosRot, PlayerPosition};
use crate::packets::{ClientInfo, Packet, ids, split_id};
use crate::session::{Leg, Phase};
use mccore::{Error, Vec3};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use uuid::Uuid;

pub struct Bot<R, W> {
    pub leg: Leg<R, W>,
    pub profile: Option<LoginFinished>,
    pub position: Option<Vec3>,
    pub yaw: f32,
    pub pitch: f32,
    pub chunks: usize,
    pub loaded_sent: bool,
    /// The raw `LoginFinished` packet as received.
    pub login_finished_raw: Option<Vec<u8>>,
}

fn raw(id: i32, body: &[u8]) -> Vec<u8> {
    let mut w = crate::codec::Writer::new();
    w.varint(id).bytes(body);
    w.into_inner()
}

impl<R, W> Bot<R, W>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    pub fn new(leg: Leg<R, W>) -> Bot<R, W> {
        Bot {
            leg,
            profile: None,
            position: None,
            yaw: 0.0,
            pitch: 0.0,
            chunks: 0,
            loaded_sent: false,
            login_finished_raw: None,
        }
    }

    /// Handshake + login as `name` (no session server join); ends in configuration.
    pub async fn login(
        &mut self,
        name: &str,
        host: &str,
        port: u16,
        protocol: i32,
    ) -> Result<LoginFinished, Error> {
        self.leg
            .send(
                &Intention {
                    protocol_version: protocol,
                    address: host.into(),
                    port,
                    intent: Intent::Login,
                }
                .encode(),
            )
            .await?;
        self.leg.phase = Phase::Login;
        self.leg
            .send(
                &Hello {
                    name: name.into(),
                    uuid: Uuid::from_u128(0x1234),
                }
                .encode(),
            )
            .await?;
        loop {
            let p = self.leg.recv("login").await?;
            let (id, _) = split_id(&p).map_err(|e| Error::Protocol(e.to_string()))?;
            use ids::login::clientbound as cb;
            match id {
                cb::LOGIN_DISCONNECT => {
                    let d = LoginDisconnect::decode(&p).unwrap();
                    return Err(Error::Protocol(format!("login disconnect: {}", d.reason())));
                }
                cb::HELLO => {
                    let req = EncryptionRequest::decode(&p).unwrap();
                    let secret = crypto::new_shared_secret();
                    let (s, t) =
                        crypto::client_response(&req.public_key, &secret, &req.verify_token)
                            .unwrap();
                    self.leg
                        .send(
                            &Key {
                                shared_secret: s,
                                verify_token: t,
                            }
                            .encode(),
                        )
                        .await?;
                    self.leg.inbound.enable_encryption(&secret);
                    self.leg.outbound.enable_encryption(&secret);
                }
                cb::LOGIN_COMPRESSION => {
                    let c = LoginCompression::decode(&p).unwrap();
                    let t = crate::frame::threshold_from_wire(c.threshold);
                    self.leg.inbound.set_compression(t);
                    self.leg.outbound.set_compression(t);
                }
                cb::CUSTOM_QUERY => {
                    // Vanilla answers every login plugin request with "not understood".
                    let q = crate::packets::login::CustomQuery::decode(&p).unwrap();
                    self.leg
                        .send(
                            &crate::packets::login::CustomQueryAnswer {
                                message_id: q.message_id,
                                data: None,
                            }
                            .encode(),
                        )
                        .await?;
                }
                cb::LOGIN_FINISHED => {
                    let f = LoginFinished::decode(&p).unwrap();
                    self.login_finished_raw = Some(p.clone());
                    self.leg.send(&LoginAcknowledged.encode()).await?;
                    self.leg.phase = Phase::Configuration;
                    // What the vanilla client sends first in configuration.
                    let info = ClientInfo {
                        locale: "en_us".into(),
                        view_distance: 4,
                        chat_mode: 0,
                        chat_colors: true,
                        skin_parts: 0x7f,
                        main_hand: 1,
                        text_filtering: false,
                        allow_server_listings: true,
                        particle_status: 0,
                    };
                    self.leg
                        .send(&crate::packets::config::ClientInformation(info).encode())
                        .await?;
                    self.profile = Some(f.clone());
                    return Ok(f);
                }
                other => {
                    return Err(Error::Protocol(format!("unexpected login packet {other}")));
                }
            }
        }
    }

    /// Read one packet and answer it as the vanilla client would. Returns the phase the
    /// packet arrived in and the packet.
    pub async fn next(&mut self) -> Result<(Phase, Vec<u8>), Error> {
        let p = match tokio::time::timeout(
            Duration::from_secs(30),
            self.leg.inbound.read_packet(&mut self.leg.reader),
        )
        .await
        {
            Err(_) => return Err(Error::Timeout),
            Ok(Err(e)) => return Err(Error::Io(e.to_string())),
            Ok(Ok(None)) => return Err(Error::Io("closed".into())),
            Ok(Ok(Some(p))) => p,
        };
        let phase = self.leg.phase;
        let (id, body) = split_id(&p).map_err(|e| Error::Protocol(e.to_string()))?;
        match phase {
            Phase::Configuration => {
                use ids::configuration::{clientbound as cb, serverbound as sb};
                match id {
                    cb::SELECT_KNOWN_PACKS => {
                        let k = SelectKnownPacksClientbound::decode(&p).unwrap();
                        self.leg
                            .send(&SelectKnownPacksServerbound { packs: k.packs }.encode())
                            .await?;
                    }
                    cb::KEEP_ALIVE => self.leg.send(&raw(sb::KEEP_ALIVE, body)).await?,
                    cb::PING => self.leg.send(&raw(sb::PONG, body)).await?,
                    cb::CODE_OF_CONDUCT => {
                        self.leg.send(&raw(sb::ACCEPT_CODE_OF_CONDUCT, &[])).await?
                    }
                    cb::FINISH_CONFIGURATION => {
                        self.leg.send(&raw(sb::FINISH_CONFIGURATION, &[])).await?;
                        self.leg.phase = Phase::Play;
                    }
                    cb::DISCONNECT => return Err(Error::Protocol("config disconnect".into())),
                    _ => {}
                }
            }
            Phase::Play => {
                use ids::play::{clientbound as cb, serverbound as sb};
                match id {
                    cb::KEEP_ALIVE => self.leg.send(&raw(sb::KEEP_ALIVE, body)).await?,
                    cb::PING => self.leg.send(&raw(sb::PONG, body)).await?,
                    cb::PLAYER_POSITION => {
                        let t = PlayerPosition::decode(&p).unwrap();
                        let (pos, yaw, pitch) =
                            t.apply(self.position.unwrap_or_default(), self.yaw, self.pitch);
                        self.position = Some(pos);
                        self.yaw = yaw;
                        self.pitch = pitch;
                        self.leg
                            .send(
                                &AcceptTeleportation {
                                    teleport_id: t.teleport_id,
                                    position: pos,
                                    yaw,
                                    pitch,
                                }
                                .encode(),
                            )
                            .await?;
                        self.leg
                            .send(
                                &MovePlayerPosRot {
                                    position: pos,
                                    yaw,
                                    pitch,
                                    flags: 0,
                                }
                                .encode(),
                            )
                            .await?;
                        if !self.loaded_sent {
                            self.loaded_sent = true;
                            self.leg.send(&raw(sb::PLAYER_LOADED, &[])).await?;
                        }
                    }
                    cb::LEVEL_CHUNK_WITH_LIGHT => self.chunks += 1,
                    cb::CHUNK_BATCH_FINISHED => {
                        self.leg
                            .send(&raw(sb::CHUNK_BATCH_RECEIVED, &20.0f32.to_be_bytes()))
                            .await?
                    }
                    cb::START_CONFIGURATION => {
                        self.leg
                            .send(&raw(sb::CONFIGURATION_ACKNOWLEDGED, &[]))
                            .await?;
                        self.leg.phase = Phase::Configuration;
                    }
                    cb::DISCONNECT => return Err(Error::Protocol("play disconnect".into())),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok((phase, p))
    }

    /// Keep answering until the connection ends.
    pub async fn run(mut self) -> Error {
        loop {
            if let Err(e) = self.next().await {
                return e;
            }
        }
    }
}
