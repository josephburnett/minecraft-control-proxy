# Java login in protocol 779 (Minecraft 26.4)

26.4 replaced the RSA encryption handshake that Java Edition had used since 1.3 with an X25519
key exchange, and changed when encryption and compression switch on. This note describes the
login state packet by packet as implemented in `crates/java/src/kex.rs`, and says how each
statement was established.

Sources:

- **server jar**: bytecode of the 26.4.1 server (`ServerLoginPacketListenerImpl`,
  `net.minecraft.util.crypto.*`, `net.minecraft.network.protocol.login.*`, `Connection`,
  `ByteBufCodecs`), read with `javap -p -c -constants`. 26.4 jars are not obfuscated.
- **client jar**: bytecode of the 26.4.1 client (`ClientHandshakePacketListenerImpl`), read the
  same way.
- **vectors**: values printed by Mojang's classes with fixed inputs
  (`crates/java/tests/kexvectors/`), reproduced byte for byte by the unit tests.
- **live**: the ignored tests in `crates/java/src/kex/live.rs`, run against vanilla 26.4.1
  servers in docker (online and offline mode) on 2026-12-20.

## Packets

Login state ids from the 26.4.1 data generator (`reports/packets.json`). New or changed in 779:

| direction | id | name | fields |
| --- | --- | --- | --- |
| S->C | 0x01 | `key` | `long salt`, `string(20) server_id`, `byte array server_key`, `bool should_authenticate` |
| C->S | 0x01 | `key` | `byte array client_key`, 32 bytes `signature` (no length prefix) |
| S->C | 0x06 | `apply_options` | `byte options` |
| C->S | 0x05 | `options_applied` | none |
| S->C | 0x03 | `setup_compression` | `varint threshold` (unchanged on the wire, changed in meaning) |
| S->C | 0x02 | `login_finished` | game profile, `uuid session_id`, then new: `byte options` |

Options bits: `1` encryption, `2` compression.

Public keys are VarInt-length-prefixed DER SubjectPublicKeyInfo of an X25519 key: 44 bytes,
`30 2a 30 05 06 03 2b 65 6e 03 21 00` followed by the 32 key bytes. (server jar, vectors, live)

Unchanged: `hello` (C->S 0x00: name, uuid), `login_disconnect` (0x00), `custom_query` (0x04) and
its answer (0x02), `cookie_request` (0x05) and its response (0x04), `login_acknowledged`
(C->S 0x03).

## Online-mode server

```text
 client                                            server
 intention(779, host, port, login)          ->
 hello(name, uuid)                          ->
                                            <-     key(salt, "server", server_key, true)
 [POST session server /join, serverId = digest]
 key(client_key, signature)                 ->
                                                   [check signature]
                                                   [GET session server /hasJoined, serverId = digest]
                                            <-     apply_options(1)               plaintext
 options_applied                            ->                                    plaintext
 ---------------- AES-128-CFB8 in both directions from here ----------------
                                            <-     setup_compression(256)
                                            <-     login_finished(profile, session_id, 2)
 login_acknowledged                         ->                                    not compressed
 ---------------- zlib framing in both directions from here ----------------
                                            <-     configuration state begins
```

Step by step:

1. **`key` from the server.** Sent right after `hello`. The salt is random per connection, the
   server id is the constant `"server"`, the key is an X25519 key the server holds in a
   factory and may rotate between logins (`ServerSideFactory`), and `should_authenticate` is
   always true. (server jar, live)
2. **The client derives the session keys** (next section) from its own fresh key pair, the
   name of its own account, its protocol version, and the salt, server id, key and flag from
   the packet. If `should_authenticate` it calls the session server's `join` with
   `serverId` = the session digest and only then sends its `key`; a failed join disconnects
   (except on LAN servers). With the flag clear it skips the join and sends `key`
   immediately. (client jar; the join-then-key order with the digest as `serverId` also live)
3. **`key` from the client** carries the client's public key and the signature. The server
   derives the same keys using the name from `hello` as the client's name and compares the
   signature in constant time; on mismatch it logs "Signature mismatch, potential tampering
   detected!" and drops the connection. It then calls `hasJoined(name, digest)` on a separate
   thread. (server jar; acceptance live)
4. **`apply_options(1)`** is sent unencrypted once `hasJoined` succeeded. The client installs
   its inbound cipher, sends `options_applied` unencrypted, then installs its outbound cipher.
   The server installs both ciphers when it has read `options_applied`. So both of these
   packets are plaintext and every byte after them is encrypted. The server sends nothing
   between the two. (server jar, client jar, live)
5. **`setup_compression(threshold)`** now only announces the threshold: the client stores it.
   Sent when the server has compression configured (`network-compression-threshold`, 256 by
   default). (server jar, client jar, live)
6. **`login_finished`** ends with the options byte: `2` when compression was announced, else
   `0`. The client switches its inbound side to compressed framing, sends
   `login_acknowledged` in uncompressed framing, then switches its outbound side. The server
   switches both sides when it has read `login_acknowledged`. So `login_finished` and
   `login_acknowledged` are the last uncompressed frames in their directions. (server jar,
   client jar, live)

The client applies whatever bits either packet carries (`apply_options` could carry
compression, `login_finished` encryption); a vanilla server only sends the combination above.
(client jar)

## Offline-mode server

No `key`, no `apply_options`, no encryption at all: after `hello` the server sends
`setup_compression(256)` and `login_finished(.., 2)` and compression starts after
`login_acknowledged` exactly as above. The profile has the offline UUID and no properties.
(server jar: `handleHello` goes straight to verification when `usesAuthentication()` is
false; live)

There is no encrypted-but-unauthenticated mode on the server: `should_authenticate` is the
compile-time constant `true` wherever the server sends `key`. The client does implement the
`false` case (key exchange and encryption without a session server join). (server jar, client
jar)

## Key derivation

The server is side A with name `server_id` (`"server"`), the client side B with the player
name. All of this is `SessionKeyExchange.createSessionKeys` and `SessionKeys`; every value is
covered by the vectors.

1. `shared` = X25519(own private key, peer public key). Java refuses a small-order peer key
   (all-zero result); so does `kex.rs`.
2. HKDF-SHA256 extract with IKM = `shared` and salt = the 8-byte big-endian connection salt
   followed by 24 constant bytes: the big-endian longs 3195254534265565831,
   8302438179253405948, 6794457759077931664.
3. HKDF expand, with the info strings as UTF-8:

   | key | length | info |
   | --- | --- | --- |
   | server-to-client AES key | 16 | `a_to_b;a=<server>;b=<client>;protocol=<version>` |
   | client-to-server AES key | 16 | `b_to_a;a=<server>;b=<client>;protocol=<version>` |
   | authentication HMAC key | 32 | `authenticate;a=<server>;b=<client>` |
   | integrity HMAC key | 32 | `verify;a=<server>;b=<client>` |

   `<version>` is the decimal protocol version (`779`).
4. **Signature** (`computeIntegrityDigest`) = HMAC-SHA256 with the integrity key over, with
   `+` (0x2b) between the parts: protocol version (4 bytes big-endian), salt (8 bytes
   big-endian), one byte `1` if authenticating else `2`, server name, server key DER, client
   name, client key DER.
5. **Session digest** (`computeKeysAuthenticationDigest`) = base32 with the extended hex
   alphabet (`0-9A-V`) of the first 25 bytes of HMAC-SHA256 with the authentication key over
   server key DER, `+`, client key DER. Always 40 characters. It replaces the signed-hex SHA-1
   `serverId` of the old handshake in both `join` and `hasJoined`.
6. **IVs** (`StreamCryptoUtils.IVGenerator`): a `java.util.Random` seeded with
   `Arrays.hashCode(signature)` produces 16 bytes for the server-to-client IV, then 16 for the
   client-to-server IV. The IVs are therefore public (a function of the signature, which
   travels in the clear); secrecy rests on the keys.
7. Each direction is AES-128 in CFB8 mode with its own key and IV. Before 779 one shared
   secret was the key and the IV of both directions.

## Paper with ViaVersion (observed)

A Paper 26.3 server with ViaVersion answers a 779 client with the same exchange but switches
compression on differently (live, 2026-12-20, logged in through the proxy):

```text
 hello                                      ->
                                            <-     key
 key                                        ->
                                            <-     apply_options          (encryption)
 options_applied                            ->
                                            <-     setup_compression(256)
                                            <-     apply_options          (compression bit set)
 options_applied                            ->                            last uncompressed frame
                                            <-     login_finished         already compressed framing
 login_acknowledged                         ->
```

So `apply_options` with the compression bit does occur in practice. The proxy answers it like the
vanilla client: `options_applied` in the old framing, then both directions compressed with the
announced threshold.

## How the proxy logs in (`crates/java/src/session.rs`)

Both legs speak the protocol of the client's handshake. Verified by unit tests with in-memory
legs (`session::tests::*779*`, `proxy::tests::session_779_through_the_listener`) and live
(`live_tests`, see Reproducing).

**Upstream leg** (the proxy is the client):

- `key`: `kex::respond` with the name the proxy sent in its own `hello` (the account's, or the
  client's when the proxy is configured `offline`), session server `join` with the digest when
  `should_authenticate`, then the proxy's `key`.
- `apply_options`: `options_applied` is sent in the current framing, then the options are
  applied: encryption with the keys of the exchange, compression with the announced threshold.
- `setup_compression`: the threshold is remembered.
- `login_finished`: must end in exactly one options byte. With the compression bit, the upstream
  leg compresses both directions after the client's `login_acknowledged` has been forwarded
  (uncompressed). The encryption bit without a preceding exchange is refused.
- A server that sends none of this (offline mode) gets none of it: `setup_compression`,
  `login_finished`, as described above.

**Client leg** (the proxy is the server):

- `online_mode: true`: `key` with a fresh X25519 key pair per login, the vanilla server name and
  `should_authenticate = true`; the client's signature is checked (`ServerExchange::finish`);
  `hasJoined(name from hello, session digest)`; `apply_options(1)` and `options_applied` in
  plaintext; then the client leg is encrypted. A refusal before `apply_options` (bad signature,
  session server says no) is a plaintext `login_disconnect`; later ones (allow list, upstream
  failures) go through the encrypted leg.
- `online_mode: false`: no exchange and no encryption, like a vanilla offline server.
- The client leg is never compressed. The proxy sends the client no `setup_compression`, and
  relays `login_finished` with its options byte set to `0` (`kex::with_login_finished_options`):
  encryption, if any, was already switched on by the proxy's own `apply_options`, and
  compression stays off. This is the only packet of the session the proxy alters. Vanilla
  servers send options `0` themselves when `network-compression-threshold` is negative
  (server jar), so the client handles it. The alternative, compressing the client leg whenever
  the server compresses, would keep the byte but add a zlib pass per packet for the whole
  session on what is normally a loopback connection.
- `custom_query` / `cookie_request` and their answers are relayed raw in both directions.

**Not verified:** the client-facing leg against the real 26.4.1 game client. Its packets are
checked against the test bot (which uses the same `kex` module, itself verified against
Mojang's classes and a vanilla server in the client role) and, for the server role, against the
vectors from Mojang's classes (`derived_keys_match_java_for_both_roles` and `packets_match_java`
in `kex/tests.rs`). Run the proxy with log level
`debug` for the first real connection: every login packet of both legs is logged by name and
size (`login: client 127.0.0.1:5555 -> proxy: minecraft:key (78 bytes)`), never contents.

## Reproducing

Vectors: `crates/java/tests/kexvectors/README.md`.

Live tests, with vanilla servers from the `itzg/minecraft-server:java25` image (`EULA=TRUE`,
`TYPE=VANILLA`, `VERSION=26.4.1`, `ONLINE_MODE` true or false, container port 25565 published
on 127.0.0.1:25580):

    MCBRIDGE_JAVA_KEX_ONLINE=127.0.0.1:25580 cargo test -p mcbridge-java kex::live -- --ignored --nocapture
    MCBRIDGE_JAVA_KEX_OFFLINE=127.0.0.1:25580 cargo test -p mcbridge-java kex::live -- --ignored --nocapture

The whole proxy against an online-mode server, read-only (test bot -> proxy -> server, the
proxy signed in as the cached account, a few seconds in play, no chat and no commands):

    MCBRIDGE_JAVA_ONLINE=127.0.0.1:25580 cargo test -p mcbridge-java live_online_upstream -- --ignored --nocapture

`MCBRIDGE_JAVA_ONLINE_CLIENT=offline` runs the client leg without the exchange (default: with
it, the session server check of the bot stubbed), `MCBRIDGE_JAVA_PROTOCOL` picks the bot's
protocol (default 779), `MCBRIDGE_TEST_LOG=debug` prints the login trace.

The online tests sign in with the cached Java account in `.auth` (`make auth`) and use it for
one session server `join` each. Observed on 2026-12-20: `key` with server id `server` and
authentication requested, `apply_options` `0x01`, `setup_compression` 256, `login_finished`
with the account's profile (one property) and options `0x02`, then three configuration packets
decoded through encryption and compression. Offline: the same from `setup_compression` on,
with no `key` and no encryption.
