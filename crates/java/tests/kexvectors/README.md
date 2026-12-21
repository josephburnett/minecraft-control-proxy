# Key exchange test vectors (protocol 779)

`vectors.txt` is the output of `KexVectors.java`, which drives Mojang's own classes from the
Minecraft Java 26.4.1 server jar (`net.minecraft.util.crypto.SessionKeyExchange`, `SessionKeys`,
`StreamCryptoUtils` and the login packet codecs) with fixed inputs. The unit tests in
`crates/java/src/kex/tests.rs` require the Rust implementation to reproduce every value byte
for byte, as the server and as the client.

Each `caseN` holds one exchange:

| name | meaning |
| --- | --- |
| `name`, `protocol`, `salt`, `authenticate` | inputs (`name` is hex of the UTF-8 player name) |
| `server_private`, `client_private` | X25519 private scalars (from `SessionKeyExchange.createKeyPair` fed fixed bytes) |
| `server_public_der`, `client_public_der` | `PublicKey.getEncoded()` |
| `key_a_to_b`, `key_b_to_a` | AES keys: server to client, client to server |
| `key_auth`, `key_integrity` | HMAC keys behind the two digests |
| `auth_digest`, `client_auth_digest` | `computeKeysAuthenticationDigest()` on each side (the session server `serverId`) |
| `integrity_digest` | `computeIntegrityDigest()` (the client's signature) |
| `iv_server_to_client`, `iv_client_to_server` | `StreamCryptoUtils.IVGenerator(integrity).generatePair()` |
| `plain`, `cipher_server_to_client`, `cipher_client_to_server` | AES/CFB8 streams from `StreamCryptoUtils.getCipher` |
| `packet_clientbound_key`, `packet_serverbound_key` | packet bodies from the packets' `STREAM_CODEC` |

`packets.*` are the bodies of `apply_options`, `options_applied` and `setup_compression`.

## Regenerating

    crates/java/tests/kexvectors/run.sh <server-dir>

`<server-dir>` is an unpacked vanilla 26.4.1 server directory (it contains
`versions/26.4.1/server-26.4.1.jar` and `libraries/`); see the comment in `run.sh`. The output
is deterministic: rerunning must leave `vectors.txt` unchanged. When a later release changes
the exchange, point the script at that server and the failing unit tests show what moved.
