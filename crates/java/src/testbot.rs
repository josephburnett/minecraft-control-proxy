//! Test support: a minimal game client that answers the server the way the vanilla client
//! does (login, configuration, keep-alives, teleports, chunk batches), so the proxy can be
//! exercised end to end without a real client. It speaks the version of the protocol it logs
//! in with.

use crate::crypto;
use crate::kex;
use crate::packets::config::{SelectKnownPacksClientbound, SelectKnownPacksServerbound};
use crate::packets::handshake::{Intent, Intention};
use crate::packets::login::{EncryptionRequest, Hello, Key, LoginCompression, LoginDisconnect};
use crate::packets::login::{LoginAcknowledged, LoginFinished};
use crate::packets::play::{AcceptTeleportation, MovePlayerPosRot, PlayerPosition};
use crate::packets::{ClientInfo, Direction, Packet, Space, ids, split_id};
use crate::session::{Leg, Phase, kex_decode};
use crate::version::{self, Version};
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
    /// The options byte of a 779 `login_finished`.
    pub login_finished_options: Option<u8>,
}

/// A serverbound packet with `v`'s wire id for internal id `id`.
fn raw(v: &Version, phase: Phase, id: i32, body: &[u8]) -> Vec<u8> {
    let wire = v
        .wire_id(Space::new(phase, Direction::Serverbound), id)
        .unwrap_or_else(|| panic!("serverbound {id:#x} not in {v:?}"));
    let mut w = crate::codec::Writer::new();
    w.varint(wire).bytes(body);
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
            login_finished_options: None,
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
        // An unbundled protocol still gets a handshake (to test refusals), with the newest ids.
        self.leg.version = version::by_protocol(protocol).unwrap_or(version::latest());
        let v = self.leg.version;
        self.leg
            .send_packet(&Intention {
                protocol_version: protocol,
                address: host.into(),
                port,
                intent: Intent::Login,
            })
            .await?;
        self.leg.phase = Phase::Login;
        self.leg
            .send_packet(&Hello {
                name: name.into(),
                uuid: Uuid::from_u128(0x1234),
            })
            .await?;
        // 779 (docs/JAVA-LOGIN-779.md): `setup_compression` only announces the threshold;
        // framing switches after `login_acknowledged` when `login_finished` says so. The keys
        // of the exchange wait for `apply_options`.
        let mut announced: Option<Option<usize>> = None;
        let mut keys: Option<kex::SessionKeys> = None;
        loop {
            let p = self.leg.recv("login").await?;
            let id = self.leg.internal_id(Direction::Clientbound, &p)?;
            use ids::login::clientbound as cb;
            match id {
                cb::LOGIN_DISCONNECT => {
                    let d = LoginDisconnect::decode_for(v, &p).unwrap();
                    return Err(Error::Protocol(format!("login disconnect: {}", d.reason())));
                }
                cb::HELLO => {
                    let req = EncryptionRequest::decode_for(v, &p).unwrap();
                    let secret = crypto::new_shared_secret();
                    let (s, t) =
                        crypto::client_response(&req.public_key, &secret, &req.verify_token)
                            .unwrap();
                    self.leg
                        .send_packet(&Key {
                            shared_secret: s,
                            verify_token: t,
                        })
                        .await?;
                    self.leg.inbound.enable_encryption(&secret);
                    self.leg.outbound.enable_encryption(&secret);
                }
                cb::LOGIN_COMPRESSION => {
                    let c = LoginCompression::decode_for(v, &p).unwrap();
                    let t = crate::frame::threshold_from_wire(c.threshold);
                    self.leg.inbound.set_compression(t);
                    self.leg.outbound.set_compression(t);
                }
                cb::KEY => {
                    // No session server join: the proxy's check is stubbed in tests, and
                    // offline servers never send this.
                    let req: kex::ClientboundKey = kex_decode(&p).unwrap();
                    let exchange =
                        kex::respond(&req, protocol, name, &kex::KeyPair::generate()).unwrap();
                    self.leg
                        .send_kex(
                            Direction::Serverbound,
                            ids::login::serverbound::KEY,
                            &exchange.reply,
                        )
                        .await?;
                    keys = Some(exchange.keys);
                }
                cb::APPLY_OPTIONS => {
                    let apply: kex::ApplyOptions = kex_decode(&p).unwrap();
                    self.leg
                        .send_kex(
                            Direction::Serverbound,
                            ids::login::serverbound::OPTIONS_APPLIED,
                            &kex::OptionsApplied,
                        )
                        .await?;
                    if apply.encryption() {
                        let keys = keys.as_ref().expect("apply_options after the key exchange");
                        self.leg.encrypt_with(keys, kex::Role::Client);
                    }
                    if apply.compression() {
                        self.leg
                            .compress_with(announced.expect("threshold announced"));
                    }
                }
                cb::SETUP_COMPRESSION => {
                    let c: kex::SetupCompression =
                        kex_decode(&p).map_err(|e| Error::Protocol(e.to_string()))?;
                    announced = Some(crate::frame::threshold_from_wire(c.threshold));
                }
                cb::CUSTOM_QUERY => {
                    // Vanilla answers every login plugin request with "not understood".
                    let q = crate::packets::login::CustomQuery::decode_for(v, &p).unwrap();
                    self.leg
                        .send_packet(&crate::packets::login::CustomQueryAnswer {
                            message_id: q.message_id,
                            data: None,
                        })
                        .await?;
                }
                cb::LOGIN_FINISHED => {
                    let f = LoginFinished::decode_for(v, &p).unwrap();
                    self.login_finished_raw = Some(p.clone());
                    self.leg.send_packet(&LoginAcknowledged).await?;
                    if v.since(kex::FIRST_PROTOCOL) {
                        let (_, options) =
                            crate::session::decode_login_finished_779(v, &p).unwrap();
                        self.login_finished_options = Some(options);
                        if options & kex::FLAG_COMPRESSION != 0 {
                            self.leg
                                .compress_with(announced.expect("threshold announced"));
                        }
                    }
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
                        .send_packet(&crate::packets::config::ClientInformation(info))
                        .await?;
                    self.profile = Some(f.clone());
                    return Ok(f);
                }
                other => {
                    let name = crate::packets::internal_name(
                        Space::new(Phase::Login, Direction::Clientbound),
                        other,
                    );
                    return Err(Error::Protocol(format!(
                        "unexpected login packet {other} ({name:?}) in {v:?}"
                    )));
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
        let v = self.leg.version;
        let (_, body) = split_id(&p).map_err(|e| Error::Protocol(e.to_string()))?;
        let id = self.leg.internal_id(Direction::Clientbound, &p)?;
        let raw = |id: i32, body: &[u8]| raw(v, phase, id, body);
        match phase {
            Phase::Configuration => {
                use ids::configuration::{clientbound as cb, serverbound as sb};
                match id {
                    cb::SELECT_KNOWN_PACKS => {
                        let k = SelectKnownPacksClientbound::decode_for(v, &p).unwrap();
                        self.leg
                            .send_packet(&SelectKnownPacksServerbound { packs: k.packs })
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
                        let t = PlayerPosition::decode_for(v, &p).unwrap();
                        let (pos, yaw, pitch) =
                            t.apply(self.position.unwrap_or_default(), self.yaw, self.pitch);
                        self.position = Some(pos);
                        self.yaw = yaw;
                        self.pitch = pitch;
                        self.leg
                            .send_packet(&AcceptTeleportation {
                                teleport_id: t.teleport_id,
                                position: pos,
                                yaw,
                                pitch,
                            })
                            .await?;
                        self.leg
                            .send_packet(&MovePlayerPosRot {
                                position: pos,
                                yaw,
                                pitch,
                                flags: 0,
                            })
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
