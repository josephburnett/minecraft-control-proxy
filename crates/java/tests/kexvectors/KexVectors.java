// Test-vector generator for crates/java/src/kex.rs.
//
// Runs Mojang's own login key exchange classes from the 26.4.1 server jar with fixed inputs and
// prints everything the Rust implementation must reproduce byte for byte. See README.md in this
// directory for how to run it. Output format: `name = value` lines, `#` comments.

import io.netty.buffer.ByteBuf;
import io.netty.buffer.ByteBufUtil;
import io.netty.buffer.Unpooled;
import java.nio.charset.StandardCharsets;
import java.security.KeyPair;
import java.security.SecureRandom;
import java.security.interfaces.XECPrivateKey;
import java.util.HexFormat;
import javax.crypto.Cipher;
import net.minecraft.network.protocol.login.ClientboundApplyOptionsPacket;
import net.minecraft.network.protocol.login.ClientboundKeyPacket;
import net.minecraft.network.protocol.login.ClientboundSetupCompressionPacket;
import net.minecraft.network.protocol.login.ServerboundKeyPacket;
import net.minecraft.network.protocol.login.ServerboundOptionsAppliedPacket;
import net.minecraft.util.crypto.PublicPeerInfo;
import net.minecraft.util.crypto.SessionCommonInfo;
import net.minecraft.util.crypto.SessionKeyExchange;
import net.minecraft.util.crypto.SessionKeys;
import net.minecraft.util.crypto.StreamCryptoUtils;

public class KexVectors {
    static final HexFormat HEX = HexFormat.of();

    /** A SecureRandom that hands out one repeated byte, so key generation is reproducible. */
    static final class Fixed extends SecureRandom {
        private final byte seed;
        private int n;

        Fixed(int seed) {
            this.seed = (byte) seed;
        }

        @Override
        public void nextBytes(byte[] out) {
            for (int i = 0; i < out.length; i++) {
                out[i] = (byte) (seed + 7 * n++);
            }
        }
    }

    static void put(String prefix, String name, String value) {
        System.out.println(prefix + "." + name + " = " + value);
    }

    static void put(String prefix, String name, byte[] value) {
        put(prefix, name, HEX.formatHex(value));
    }

    static byte[] bytes(ByteBuf buf) {
        return ByteBufUtil.getBytes(buf);
    }

    static void expectEqual(String what, byte[] a, byte[] b) {
        if (!java.util.Arrays.equals(a, b)) {
            throw new IllegalStateException("server and client disagree on " + what);
        }
    }

    static void runCase(int index, String name, int protocol, long salt, boolean authenticate, int serverSeed, int clientSeed)
            throws Exception {
        String p = "case" + index;
        // Mojang's own key generation (SessionKeyExchange.createKeyPair), fed fixed bytes.
        KeyPair serverPair = SessionKeyExchange.createKeyPair(new Fixed(serverSeed));
        KeyPair clientPair = SessionKeyExchange.createKeyPair(new Fixed(clientSeed));
        SessionCommonInfo info = new SessionCommonInfo(protocol, salt, authenticate);

        // The server is what ServerLoginPacketListenerImpl.handleHello builds (name "server").
        SessionKeyExchange server =
                new SessionKeyExchange(info, SessionKeyExchange.DEFAULT_SERVER_SIDE, "server", serverPair);
        // The client is what SessionKeyExchange.createClientSide builds, with a fixed key pair.
        SessionKeyExchange client =
                new SessionKeyExchange(info, SessionKeyExchange.DEFAULT_CLIENT_SIDE, name, clientPair);

        SessionKeys serverKeys = server.createSessionKeys(new PublicPeerInfo(clientPair.getPublic(), name));
        SessionKeys clientKeys = client.createSessionKeys(new PublicPeerInfo(serverPair.getPublic(), "server"));

        put(p, "name", HEX.formatHex(name.getBytes(StandardCharsets.UTF_8)));
        put(p, "protocol", Integer.toString(protocol));
        put(p, "salt", Long.toString(salt));
        put(p, "authenticate", Boolean.toString(authenticate));
        put(p, "server_private", ((XECPrivateKey) serverPair.getPrivate()).getScalar().orElseThrow());
        put(p, "client_private", ((XECPrivateKey) clientPair.getPrivate()).getScalar().orElseThrow());
        put(p, "server_public_der", serverPair.getPublic().getEncoded());
        put(p, "client_public_der", clientPair.getPublic().getEncoded());

        expectEqual("a_to_b", serverKeys.streamAToB().getEncoded(), clientKeys.streamAToB().getEncoded());
        expectEqual("b_to_a", serverKeys.streamBToA().getEncoded(), clientKeys.streamBToA().getEncoded());
        expectEqual("integrity", serverKeys.computeIntegrityDigest(), clientKeys.computeIntegrityDigest());
        put(p, "key_a_to_b", serverKeys.streamAToB().getEncoded());
        put(p, "key_b_to_a", serverKeys.streamBToA().getEncoded());
        put(p, "key_auth", serverKeys.authSignature().getEncoded());
        put(p, "key_integrity", serverKeys.integritySignature().getEncoded());
        put(p, "auth_digest", serverKeys.computeKeysAuthenticationDigest());
        put(p, "client_auth_digest", clientKeys.computeKeysAuthenticationDigest());
        byte[] integrity = serverKeys.computeIntegrityDigest();
        put(p, "integrity_digest", integrity);

        // IVs exactly as ServerLoginPacketListenerImpl.handleKey derives them.
        StreamCryptoUtils.IVPair ivs = new StreamCryptoUtils.IVGenerator(integrity).generatePair();
        put(p, "iv_server_to_client", ivs.serverToClient().getIV());
        put(p, "iv_client_to_server", ivs.clientToServer().getIV());

        // Ciphers exactly as ServerLoginPacketListenerImpl.applyConnectionOptions builds them:
        // the server encrypts with its outbound key and the serverToClient IV, and decrypts with
        // its inbound key and the clientToServer IV. The client-to-server stream is produced
        // here with the mirror image (encrypt mode, same key and IV).
        byte[] plain = new byte[100];
        for (int i = 0; i < plain.length; i++) {
            plain[i] = (byte) (i * 3 + index);
        }
        put(p, "plain", plain);
        Cipher s2c = StreamCryptoUtils.getCipher(
                Cipher.ENCRYPT_MODE,
                serverKeys.outboundStreamKey(SessionKeyExchange.DEFAULT_SERVER_SIDE),
                ivs.serverToClient());
        put(p, "cipher_server_to_client", s2c.update(plain));
        Cipher c2s = StreamCryptoUtils.getCipher(
                Cipher.ENCRYPT_MODE,
                clientKeys.outboundStreamKey(SessionKeyExchange.DEFAULT_CLIENT_SIDE),
                ivs.clientToServer());
        byte[] c2sBytes = c2s.update(plain);
        put(p, "cipher_client_to_server", c2sBytes);
        Cipher serverIn = StreamCryptoUtils.getCipher(
                Cipher.DECRYPT_MODE,
                serverKeys.inboundStreamKey(SessionKeyExchange.DEFAULT_SERVER_SIDE),
                ivs.clientToServer());
        expectEqual("client-to-server stream", serverIn.update(c2sBytes), plain);

        // Packet bodies (no packet id) from Mojang's stream codecs.
        ByteBuf buf = Unpooled.buffer();
        ClientboundKeyPacket.STREAM_CODEC.encode(
                buf, new ClientboundKeyPacket(salt, "server", serverPair.getPublic(), authenticate));
        put(p, "packet_clientbound_key", bytes(buf));
        buf = Unpooled.buffer();
        ServerboundKeyPacket.STREAM_CODEC.encode(buf, new ServerboundKeyPacket(clientPair.getPublic(), integrity));
        put(p, "packet_serverbound_key", bytes(buf));
    }

    public static void main(String[] args) throws Exception {
        System.out.println("# Generated by crates/java/tests/kexvectors/KexVectors.java from the");
        System.out.println("# Minecraft Java 26.4.1 server jar (protocol 779). Do not edit by hand.");
        runCase(1, "Steve", 779, 0x0123456789abcdefL, true, 1, 2);
        runCase(2, "mcbridge_Bot1", 779, -1234567890123456789L, false, 0x40, 0x90);
        runCase(3, "a", 780, 0L, true, 0xf0, 0x33);
        runCase(4, "Sixteen_Chars_16", 779, Long.MIN_VALUE, true, 0x7f, 0x80);

        ByteBuf buf = Unpooled.buffer();
        ClientboundApplyOptionsPacket.STREAM_CODEC.encode(buf, new ClientboundApplyOptionsPacket((byte) 1));
        put("packets", "apply_options_encryption", bytes(buf));
        buf = Unpooled.buffer();
        ClientboundApplyOptionsPacket.STREAM_CODEC.encode(buf, new ClientboundApplyOptionsPacket((byte) 3));
        put("packets", "apply_options_both", bytes(buf));
        buf = Unpooled.buffer();
        ServerboundOptionsAppliedPacket.STREAM_CODEC.encode(buf, ServerboundOptionsAppliedPacket.INSTANCE);
        put("packets", "options_applied", bytes(buf));
        buf = Unpooled.buffer();
        ClientboundSetupCompressionPacket.STREAM_CODEC.encode(buf, new ClientboundSetupCompressionPacket(256));
        put("packets", "setup_compression_256", bytes(buf));
    }
}
