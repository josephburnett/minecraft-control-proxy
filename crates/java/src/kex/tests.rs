//! Unit tests of the 779 key exchange against vectors printed by Mojang's own classes
//! (`tests/kexvectors/vectors.txt`, regenerate with `tests/kexvectors/run.sh`).

use super::*;
use crate::frame;
use std::collections::HashMap;

const VECTORS: &str = include_str!("../../tests/kexvectors/vectors.txt");
const CASES: usize = 4;

fn unhex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd hex length: {s}");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex digit"))
        .collect()
}

struct Vectors(HashMap<&'static str, &'static str>);

impl Vectors {
    fn load() -> Vectors {
        let map: HashMap<_, _> = VECTORS
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(|l| {
                let (k, v) = l.split_once('=').expect("name = value");
                (k.trim(), v.trim())
            })
            .collect();
        Vectors(map)
    }

    fn text(&self, case: usize, name: &str) -> &'static str {
        let key = format!("case{case}.{name}");
        self.0
            .get(key.as_str())
            .unwrap_or_else(|| panic!("missing vector {key}"))
    }

    fn bytes(&self, case: usize, name: &str) -> Vec<u8> {
        unhex(self.text(case, name))
    }

    fn array<const N: usize>(&self, case: usize, name: &str) -> [u8; N] {
        self.bytes(case, name).try_into().expect("vector length")
    }

    fn packet(&self, name: &str) -> Vec<u8> {
        unhex(self.0[format!("packets.{name}").as_str()])
    }
}

/// One case of the vector file, as inputs for both roles.
struct Case {
    name: String,
    params: Params,
    server: KeyPair,
    client: KeyPair,
}

fn case(v: &Vectors, index: usize) -> Case {
    Case {
        name: String::from_utf8(v.bytes(index, "name")).unwrap(),
        params: Params {
            protocol_version: v.text(index, "protocol").parse().unwrap(),
            salt: v.text(index, "salt").parse().unwrap(),
            authenticate: v.text(index, "authenticate").parse().unwrap(),
        },
        server: KeyPair::from_private(v.array(index, "server_private")),
        client: KeyPair::from_private(v.array(index, "client_private")),
    }
}

impl Case {
    fn server_exchange(&self) -> ServerExchange {
        ServerExchange::with_params(&self.server, self.params, SERVER_NAME, &self.name).unwrap()
    }

    /// Run both roles; returns the server's keys, the client's result and both packets.
    fn run(&self) -> (SessionKeys, ClientExchange, ClientboundKey) {
        let server = self.server_exchange();
        let request = server.request();
        let client = respond(
            &request,
            self.params.protocol_version,
            &self.name,
            &self.client,
        )
        .unwrap();
        let keys = server.finish(&client.reply).unwrap();
        (keys, client, request)
    }
}

#[test]
fn public_keys_match_java() {
    let v = Vectors::load();
    for i in 1..=CASES {
        let c = case(&v, i);
        assert_eq!(
            c.server.public().to_der().to_vec(),
            v.bytes(i, "server_public_der"),
            "case {i} server"
        );
        assert_eq!(
            c.client.public().to_der().to_vec(),
            v.bytes(i, "client_public_der"),
            "case {i} client"
        );
        assert_eq!(
            PublicKey::from_der(&v.bytes(i, "client_public_der")).unwrap(),
            c.client.public()
        );
    }
}

#[test]
fn derived_keys_match_java_for_both_roles() {
    let v = Vectors::load();
    for i in 1..=CASES {
        let c = case(&v, i);
        let (server_keys, client, _) = c.run();
        assert_eq!(
            client.should_authenticate, c.params.authenticate,
            "case {i}"
        );
        for (role, keys) in [("server", &server_keys), ("client", &client.keys)] {
            let what = format!("case {i} as {role}");
            assert_eq!(
                keys.server_to_client().key.to_vec(),
                v.bytes(i, "key_a_to_b"),
                "{what}"
            );
            assert_eq!(
                keys.client_to_server().key.to_vec(),
                v.bytes(i, "key_b_to_a"),
                "{what}"
            );
            assert_eq!(
                keys.server_to_client().iv.to_vec(),
                v.bytes(i, "iv_server_to_client"),
                "{what}"
            );
            assert_eq!(
                keys.client_to_server().iv.to_vec(),
                v.bytes(i, "iv_client_to_server"),
                "{what}"
            );
            assert_eq!(
                keys.signature().to_vec(),
                v.bytes(i, "integrity_digest"),
                "{what}"
            );
            assert_eq!(keys.session_digest(), v.text(i, "auth_digest"), "{what}");
            assert_eq!(
                keys.session_digest(),
                v.text(i, "client_auth_digest"),
                "{what}"
            );
        }
        assert_eq!(server_keys, client.keys);
    }
}

/// The auth and integrity HMAC keys are internal; check them through the HKDF directly.
#[test]
fn hkdf_keys_match_java() {
    let v = Vectors::load();
    for i in 1..=CASES {
        let c = case(&v, i);
        let shared = c.server.agree(&c.client.public()).unwrap();
        assert_eq!(shared, c.client.agree(&c.server.public()).unwrap());
        let mut salt = c.params.salt.to_be_bytes().to_vec();
        for word in STATIC_SALT {
            salt.extend_from_slice(&word.to_be_bytes());
        }
        let hk = Hkdf::<Sha256>::new(Some(&salt), &shared);
        let mut auth = [0u8; 32];
        hk.expand(
            format!("authenticate;a=server;b={}", c.name).as_bytes(),
            &mut auth,
        )
        .unwrap();
        let mut integrity = [0u8; 32];
        hk.expand(
            format!("verify;a=server;b={}", c.name).as_bytes(),
            &mut integrity,
        )
        .unwrap();
        assert_eq!(auth.to_vec(), v.bytes(i, "key_auth"), "case {i}");
        assert_eq!(integrity.to_vec(), v.bytes(i, "key_integrity"), "case {i}");
    }
}

#[test]
fn stream_ciphers_match_java() {
    let v = Vectors::load();
    for i in 1..=CASES {
        let c = case(&v, i);
        let (server_keys, client, _) = c.run();
        let plain = v.bytes(i, "plain");
        let mut server = server_keys.streams(Role::Server);
        let mut client = client.keys.streams(Role::Client);

        // Server to client, fed in uneven pieces to exercise the running state.
        let mut wire = plain.clone();
        let (head, tail) = wire.split_at_mut(7);
        server.outbound.apply(head);
        server.outbound.apply(tail);
        assert_eq!(wire, v.bytes(i, "cipher_server_to_client"), "case {i} s2c");
        client.inbound.apply(&mut wire);
        assert_eq!(wire, plain, "case {i} s2c decrypt");

        let mut wire = plain.clone();
        client.outbound.apply(&mut wire);
        assert_eq!(wire, v.bytes(i, "cipher_client_to_server"), "case {i} c2s");
        let (head, tail) = wire.split_at_mut(33);
        server.inbound.apply(head);
        server.inbound.apply(tail);
        assert_eq!(wire, plain, "case {i} c2s decrypt");
    }
}

#[test]
fn packets_match_java() {
    let v = Vectors::load();
    for i in 1..=CASES {
        let c = case(&v, i);
        let (_, client, request) = c.run();

        let mut body = vec![ids::clientbound::KEY as u8];
        body.extend(v.bytes(i, "packet_clientbound_key"));
        assert_eq!(request.encode(), body, "case {i} clientbound key");
        assert_eq!(ClientboundKey::decode(&body).unwrap(), request);
        assert_eq!(request.server_id, "server");

        let mut body = vec![ids::serverbound::KEY as u8];
        body.extend(v.bytes(i, "packet_serverbound_key"));
        assert_eq!(client.reply.encode(), body, "case {i} serverbound key");
        assert_eq!(ServerboundKey::decode(&body).unwrap(), client.reply);
    }

    let with_id = |id: i32, body: Vec<u8>| {
        let mut p = vec![id as u8];
        p.extend(body);
        p
    };
    let enc = with_id(
        ids::clientbound::APPLY_OPTIONS,
        v.packet("apply_options_encryption"),
    );
    let p = ApplyOptions {
        options: FLAG_ENCRYPTION,
    };
    assert_eq!(p.encode(), enc);
    assert_eq!(ApplyOptions::decode(&enc).unwrap(), p);
    assert!(p.encryption() && !p.compression());
    let both = with_id(
        ids::clientbound::APPLY_OPTIONS,
        v.packet("apply_options_both"),
    );
    let p = ApplyOptions::decode(&both).unwrap();
    assert!(p.encryption() && p.compression());
    assert_eq!(p.encode(), both);

    let applied = with_id(
        ids::serverbound::OPTIONS_APPLIED,
        v.packet("options_applied"),
    );
    assert_eq!(OptionsApplied.encode(), applied);
    assert_eq!(OptionsApplied::decode(&applied).unwrap(), OptionsApplied);

    let comp = with_id(
        ids::clientbound::SETUP_COMPRESSION,
        v.packet("setup_compression_256"),
    );
    let p = SetupCompression { threshold: 256 };
    assert_eq!(p.encode(), comp);
    assert_eq!(SetupCompression::decode(&comp).unwrap(), p);
}

#[test]
fn packet_decoding_rejects_malformed_input() {
    let v = Vectors::load();
    let (_, client, request) = case(&v, 1).run();

    let good = request.encode();
    assert!(matches!(
        ClientboundKey::decode(&good[..good.len() - 1]),
        Err(CodecError::Eof { .. })
    ));
    let mut trailing = good.clone();
    trailing.push(0);
    assert_eq!(
        ClientboundKey::decode(&trailing),
        Err(CodecError::TrailingBytes(1))
    );
    assert!(matches!(
        ServerboundKey::decode(&[0x02]),
        Err(CodecError::UnexpectedId {
            expected: 1,
            got: 2
        })
    ));
    // A key of another algorithm (here: Ed25519's OID) is refused.
    let mut der = request.server_key.to_der();
    der[8] = 0x70;
    assert!(PublicKey::from_der(&der).is_err());
    assert!(PublicKey::from_der(&der[..43]).is_err());
    // A server id over 20 characters is refused.
    let long = ClientboundKey {
        server_id: "x".repeat(21),
        ..request.clone()
    };
    assert!(matches!(
        ClientboundKey::decode(&long.encode()),
        Err(CodecError::TooLong { .. })
    ));
    // A short signature leaves the packet short.
    let reply = client.reply.encode();
    assert!(ServerboundKey::decode(&reply[..reply.len() - 1]).is_err());
}

#[test]
fn server_rejects_a_signature_over_different_inputs() {
    let v = Vectors::load();
    let c = case(&v, 1);
    let server = c.server_exchange();
    let request = server.request();
    let good = respond(&request, 779, &c.name, &c.client).unwrap();
    assert!(server.finish(&good.reply).is_ok());

    // Another player name, protocol version, salt, authenticate flag or server name.
    let other_name = respond(&request, 779, "Alex", &c.client).unwrap();
    assert_eq!(
        server.finish(&other_name.reply),
        Err(KexError::BadSignature)
    );
    let other_protocol = respond(&request, 778, &c.name, &c.client).unwrap();
    assert_eq!(
        server.finish(&other_protocol.reply),
        Err(KexError::BadSignature)
    );
    for tampered in [
        ClientboundKey {
            salt: request.salt + 1,
            ..request.clone()
        },
        ClientboundKey {
            should_authenticate: !request.should_authenticate,
            ..request.clone()
        },
        ClientboundKey {
            server_id: "proxy".into(),
            ..request.clone()
        },
        ClientboundKey {
            server_key: KeyPair::from_private([9; 32]).public(),
            ..request.clone()
        },
    ] {
        let reply = respond(&tampered, 779, &c.name, &c.client).unwrap().reply;
        assert_eq!(server.finish(&reply), Err(KexError::BadSignature));
    }

    // A flipped signature bit, and a signature of the wrong length.
    let mut flipped = good.reply.clone();
    flipped.signature[31] ^= 1;
    assert_eq!(server.finish(&flipped), Err(KexError::BadSignature));
    assert!(!good.keys.verify_signature(&good.reply.signature[..31]));
    assert!(good.keys.verify_signature(&good.reply.signature));
}

#[test]
fn small_order_keys_and_bad_names_are_refused() {
    let pair = KeyPair::from_private([5; 32]);
    let server = ServerExchange::new(&pair, 779, "Steve", true).unwrap();
    let zero = ServerboundKey {
        client_key: PublicKey([0; 32]),
        signature: [0; 32],
    };
    assert_eq!(server.finish(&zero), Err(KexError::WeakPublicKey));
    let request = ClientboundKey {
        server_key: PublicKey([0; 32]),
        ..server.request()
    };
    assert_eq!(
        respond(&request, 779, "Steve", &pair).unwrap_err(),
        KexError::WeakPublicKey
    );
    assert!(matches!(
        ServerExchange::new(&pair, 779, "seventeen_chars_x", true),
        Err(KexError::BadName(_))
    ));
    assert!(matches!(
        respond(&server.request(), 779, "seventeen_chars_x", &pair),
        Err(KexError::BadName(_))
    ));
    assert!(matches!(
        ServerExchange::with_params(&pair, *server.params(), &"s".repeat(21), "Steve"),
        Err(KexError::BadName(_))
    ));
}

#[test]
fn generated_exchanges_agree_and_differ_per_connection() {
    let server_pair = KeyPair::generate();
    let a = ServerExchange::new(&server_pair, 779, "Steve", true).unwrap();
    let b = ServerExchange::new(&server_pair, 779, "Steve", true).unwrap();
    assert_ne!(a.params().salt, b.params().salt);
    let client_a = respond(&a.request(), 779, "Steve", &KeyPair::generate()).unwrap();
    let client_b = respond(&b.request(), 779, "Steve", &KeyPair::generate()).unwrap();
    assert_eq!(a.finish(&client_a.reply).unwrap(), client_a.keys);
    assert_eq!(b.finish(&client_b.reply).unwrap(), client_b.keys);
    assert_ne!(client_a.keys, client_b.keys);
    assert_eq!(client_a.keys.session_digest().len(), 40);
    // A reply meant for another connection does not verify.
    assert_eq!(a.finish(&client_b.reply), Err(KexError::BadSignature));
    // Debug output carries no key material.
    let dbg = format!("{:?} {:?} {:?}", client_a.keys, server_pair, a);
    assert!(!dbg.contains(&hex(&client_a.keys.server_to_client().key)));
    assert!(!dbg.contains(client_a.keys.session_digest()));
}

/// Both roles through the whole documented sequence, over framed byte streams, with the
/// transport switches at the documented points.
#[test]
fn both_roles_through_the_documented_sequence() {
    struct End {
        role: Role,
        streams: Option<Streams>,
        threshold: Option<usize>,
        inbox: Vec<u8>,
    }
    impl End {
        fn send(&mut self, peer: &mut End, packet: &[u8]) {
            let mut wire = frame::encode_frame(packet, self.threshold);
            if let Some(s) = &mut self.streams {
                s.outbound.apply(&mut wire);
            }
            peer.receive(wire);
        }
        fn receive(&mut self, mut wire: Vec<u8>) {
            if let Some(s) = &mut self.streams {
                s.inbound.apply(&mut wire);
            }
            self.inbox.extend(wire);
        }
        fn next(&mut self) -> Vec<u8> {
            let mut packets = frame::decode_frames(&mut self.inbox, self.threshold).unwrap();
            assert_eq!(packets.len(), 1, "{:?} expected one packet", self.role);
            packets.remove(0)
        }
    }
    let mut server = End {
        role: Role::Server,
        streams: None,
        threshold: None,
        inbox: Vec::new(),
    };
    let mut client = End {
        role: Role::Client,
        streams: None,
        threshold: None,
        inbox: Vec::new(),
    };

    // Server: key request after hello.
    let exchange = ServerExchange::new(&KeyPair::generate(), 779, "Steve", true).unwrap();
    server.send(&mut client, &exchange.request().encode());

    // Client: answer (join would happen here), then wait for apply_options.
    let request = ClientboundKey::decode(&client.next()).unwrap();
    let answer = respond(&request, 779, "Steve", &KeyPair::generate()).unwrap();
    assert!(answer.should_authenticate);
    client.send(&mut server, &answer.reply.encode());

    // Server: verify (hasJoined would happen here), then apply_options in plaintext.
    let keys = exchange
        .finish(&ServerboundKey::decode(&server.next()).unwrap())
        .unwrap();
    assert_eq!(keys.session_digest(), answer.keys.session_digest());
    let apply = ApplyOptions {
        options: FLAG_ENCRYPTION,
    };
    server.send(&mut client, &apply.encode());

    // Client: options_applied in plaintext, then encrypt both ways.
    assert!(ApplyOptions::decode(&client.next()).unwrap().encryption());
    client.send(&mut server, &OptionsApplied.encode());
    client.streams = Some(answer.keys.streams(Role::Client));

    // Server: on options_applied (still plaintext), encrypt both ways.
    OptionsApplied::decode(&server.next()).unwrap();
    server.streams = Some(keys.streams(Role::Server));

    // Encrypted from here: setup_compression, then login_finished with the options byte.
    server.send(&mut client, &SetupCompression { threshold: 64 }.encode());
    let threshold = SetupCompression::decode(&client.next()).unwrap().threshold;
    assert_eq!(
        client.threshold, None,
        "setup_compression changes nothing yet"
    );
    let finished = [
        vec![ids::clientbound::LOGIN_FINISHED as u8],
        vec![0xaa; 40],
        vec![FLAG_COMPRESSION],
    ]
    .concat();
    server.send(&mut client, &finished);
    let got = client.next();
    assert_eq!(got, finished);
    assert_eq!(login_finished_options(&got), Some(FLAG_COMPRESSION));
    assert_eq!(
        login_finished_options(&with_login_finished_options(&got, 0)),
        Some(0)
    );
    assert_eq!(with_login_finished_options(&got, 0).len(), got.len());
    assert_eq!(login_finished_options(&[]), None);

    // Client: login_acknowledged uncompressed, then compress both ways; the server likewise
    // once it has read the acknowledgement.
    client.send(&mut server, &[ids::serverbound::LOGIN_ACKNOWLEDGED as u8]);
    client.threshold = frame::threshold_from_wire(threshold);
    assert_eq!(server.next(), [ids::serverbound::LOGIN_ACKNOWLEDGED as u8]);
    server.threshold = Some(64);

    let big = vec![7u8; 500];
    server.send(&mut client, &big);
    assert_eq!(client.next(), big);
    client.send(&mut server, &big);
    assert_eq!(server.next(), big);
    client.send(&mut server, &[1, 2, 3]);
    assert_eq!(server.next(), [1, 2, 3]);
}

#[test]
fn java_random_and_hash_code_known_answers() {
    // `new java.util.Random(42).nextInt()` and the two that follow.
    let mut r = JavaRandom::new(42);
    assert_eq!(r.next_int(), -1170105035);
    assert_eq!(r.next_int(), 234785527);
    assert_eq!(r.next_int(), -1360544799);
    // nextBytes takes the low byte of each int first and truncates the last int.
    let mut r = JavaRandom::new(42);
    let mut bytes = [0u8; 6];
    r.next_bytes(&mut bytes);
    assert_eq!(bytes[..4], (-1170105035i32).to_le_bytes());
    assert_eq!(bytes[4..], 234785527i32.to_le_bytes()[..2]);
    // Arrays.hashCode(new byte[0]) == 1, {1} == 32, {-1} == 30, {1, 2} == 31 * 32 + 2.
    assert_eq!(java_bytes_hash_code(&[]), 1);
    assert_eq!(java_bytes_hash_code(&[1]), 32);
    assert_eq!(java_bytes_hash_code(&[0xff]), 30);
    assert_eq!(java_bytes_hash_code(&[1, 2]), 994);
}

#[test]
fn base32hex_rfc4648_vectors() {
    assert_eq!(base32hex(b""), "");
    assert_eq!(base32hex(b"f"), "CO");
    assert_eq!(base32hex(b"fo"), "CPNG");
    assert_eq!(base32hex(b"foo"), "CPNMU");
    assert_eq!(base32hex(b"foob"), "CPNMUOG");
    assert_eq!(base32hex(b"fooba"), "CPNMUOJ1");
    assert_eq!(base32hex(b"foobar"), "CPNMUOJ1E8");
    assert_eq!(base32hex(&[0xff; 25]), "V".repeat(40));
}
