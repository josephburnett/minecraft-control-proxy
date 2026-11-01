# mcbridge-nethernet

NetherNet, the transport of current Bedrock clients and servers (RakNet was removed from the
client in 26.60): WebRTC data channels plus Minecraft's signaling. The WebRTC layer is
[webrtc-rs](https://github.com/webrtc-rs/webrtc) **`webrtc` 0.21.1** (and its sans-I/O core `rtc`
0.21.1, used only to name setting types). Everything above the data-channel API is in this crate:
segmentation, signal codec, SDP shaping, identity assertions, HTTP signaling client and server,
LAN discovery, and the Xbox Live JSON-RPC signaling client with its own WebSocket.

Behaviour is ported from go-nethernet v1.0.25 and gophertunnel (MIT); see the end of this file.

## API in one screen

```rust
// Dial
let conn = Connection::connect(Target::Lan("192.168.1.5:19132".parse()?), Duration::from_secs(15)).await?;
let conn = Connection::connect_with(Target::Signaled { network_id, account }, ConnectOptions {
    timeout, identity: Some(Identity::new(login_key, multiplayer_token, auth_issuer)), ..Default::default()
}).await?;
// Listen
let l = Listener::bind("0.0.0.0:19132".parse()?, ListenConfig { identity_key: Some(key), ..Default::default() }).await?;
let conn = l.accept().await?;
// Use
conn.send(&batch).await?;            // segmented, sent immediately
let batch = conn.recv().await?;      // reassembled, in order; Err once closed
conn.close().await;                  // lingers <= 2 s for unacknowledged data, then closes
```

Targets: `Lan(addr)` (HTTP signaling), `LanDiscovery { addr, network_id }` (UDP 7551 message
signaling, what the LAN games list uses), `Signaled { network_id, account }` (Realms/friends).

## Data channels and segmentation

The dialer creates both channels before the offer, exactly as the game:

| label | ordered | reliability | use |
|---|---|---|---|
| `ReliableDataChannel` | yes | reliable | the game stream |
| `UnreliableDataChannel` | no | `maxRetransmits = 0` | unused by vanilla so far |

Every data-channel message is `u8 remaining || payload`. A payload that fits in one segment is
`0x00 || payload`. A larger payload is cut into chunks of `segment_size` bytes; the first carries
`total - 1`, the count decreases by one per segment, and `0` marks the last. At most 255 segments.
`segment_size = negotiated SCTP max-message-size - 1`; both vanilla and this crate advertise
`a=max-message-size:262144`, so it is 262143 and the largest payload is 255 x 262143 bytes
(about 66.8 MB). Messages shorter than 2 bytes and out-of-sequence counts are fatal for the
connection (the stream cannot be resynchronised). Empty payloads send nothing. Unreliable messages
are never segmented (always `0x00 || payload`). There is no `0xFE` batch header on NetherNet: a
payload is the Bedrock batch itself.

## Signals

Text form `"<TYPE> <connection id> <data>"` (split on the first two spaces). Numeric fields accept
a decimal prefix, like the game.

| type | data |
|---|---|
| `CONNECTREQUEST` | the offer SDP |
| `CONNECTRESPONSE` | the answer SDP |
| `CANDIDATEADD` | one ICE candidate line (trickle ICE) |
| `CONNECTERROR` | decimal error code (signed 32-bit) |

Error codes 0..37: None, DestinationNotLoggedIn, NegotiationTimeout, WrongTransportVersion,
FailedToCreatePeerConnection, ICE, ConnectRequest, ConnectResponse, CandidateAdd,
InactivityTimeout, FailedToCreateOffer, FailedToCreateAnswer, FailedToSetLocalDescription,
FailedToSetRemoteDescription, NegotiationTimeoutWaitingForResponse,
NegotiationTimeoutWaitingForAccept, IncomingConnectionIgnored, SignalingParsingFailure,
SignalingUnknownError, SignalingUnicastMessageDeliveryFailed, SignalingBroadcastDeliveryFailed,
SignalingMessageDeliveryFailed, SignalingTurnAuthFailed, SignalingFallbackToBestEffortDelivery,
NoSignalingChannel, NotLoggedIn, SignalingFailedToSend, RelayServerConfigurationResultFailure,
...NoUrls, ...NoCreds, ...NoServers, ...NoExpiration, DataChannelClosed,
InternalErrorJsonSerialization, InvalidArgument, GenericFailure, FailedToCreateIdentityAssertion,
IdentityNotAllowed (`signal::ErrorCode`).

## SDP

webrtc-rs produces and consumes its own SDP internally, but what goes on the wire is re-encoded in
the shape vanilla emits:

```
v=0
o=- <random> 2 IN IP4 127.0.0.1
s=-
t=0 0
a=group:BUNDLE 0
a=extmap-allow-mixed
a=msid-semantic: WMS
a=identity:<base64 JSON, see below>
m=application <default candidate port or 9> UDP/DTLS/SCTP webrtc-datachannel
c=IN IP4 <default candidate address or 0.0.0.0>
a=candidate:<f> 1 udp <prio> <ip> <port> typ host generation 0 ufrag <ufrag> network-id <i> network-cost 0   (non-trickle only)
a=ice-ufrag:<ufrag>
a=ice-pwd:<pwd>
a=ice-options:trickle
a=fingerprint:sha-256 <HEX:..>
a=setup:actpass|active
a=mid:0
a=sctp-port:5000
a=max-message-size:262144
```

The default candidate follows libwebrtc (`jsep.cc`): UDP, component 1, prefer IPv4, then host over
srflx over relay. Remote SDP is validated (one media section, ufrag, pwd, fingerprint, setup,
max-message-size), handed to webrtc-rs without its candidate lines, and each usable candidate
(UDP, literal IP; mDNS `.local` names and TCP are skipped) is added individually.

### Identity (`a=identity`)

Base64 of `{"assertion": "<JSON text>", "idp": {"domain": "...", "protocol": "default"}}` where the
assertion is `{"fingerprints": "<detached ES384 JWS>", "token": "<JWT>"}`. The JWS signs
`{"fingerprint":[{"algorithm":"sha-256","digest":"<value as in the SDP>"}]}` with the key whose
public key is the token's `cpk` claim.

- Our dialer: a caller-supplied identity (`ConnectOptions::identity`: the Bedrock login key plus
  its multiplayer token, domain = the authorization service issuer) or a fresh self-signed one
  (`cpk` = base64 SPKI DER, `x5u` header, one-minute expiry). The server's answer identity is
  verified when present (token self-signed by its `cpk`, then the fingerprint JWS);
  `require_server_identity` makes it mandatory.
- Our listener: answers carry a server identity (self-signed JWT, `cpk` as a P-384 JWK like BDS
  26.40+, domain `self`) signed by `ListenConfig::identity_key`. Clients over plaintext HTTP trust
  that key on first use, so give the listener a persistent key. Offers without identity are
  refused (`IdentityNotAllowed`) unless `allow_anonymous`. The client's token is not verified
  against the authorization service; its `cpk` is exposed as `Connection::peer_identity()` so the
  Bedrock layer can check that the Login token carries the same key.

## WebRTC parameters

- One `PeerConnection` per connection; the dialer is the offerer (ICE controlling, DTLS
  `actpass`), the listener answers with `setup:active` (DTLS client), as go-nethernet does.
- Full ICE (not lite), IPv4 UDP host candidates on every interface (plus loopback when the target
  or listen address is loopback), srflx/relay only when signaling supplies STUN/TURN servers;
  local candidates use IP addresses (mDNS disabled). Ephemeral UDP ports per connection: webrtc-rs
  has no UDP mux, so there is no equivalent of BDS `server-udp-ports`.
- DTLS: webrtc-rs defaults (ECDSA P-256 self-signed certificate, SHA-256 fingerprint).
- SCTP: port 5000, max message size 262144.
- Trickle ICE over LAN discovery and Xbox Live signaling; non-trickle (all candidates in the SDP,
  gathering bounded to 5 s) over HTTP.
- Remote channel parameters: webrtc-rs does not report the DCEP reliability parameter of channels
  the peer opened, so the listener checks label and ordering only.

## HTTP signaling

- `GET /v1/join` -> `200 application/json`
  `{"name","protocol","version","level","players","maxPlayers","gameType"}` (game type 0 survival,
  1 creative, 2 adventure). The client sends `User-Agent: libhttpclient/1.0.0.0` and tries
  `https://host:port` before `http://host:port`.
- `POST /v1/join/{networkId}` (`networkId` = the client's own decimal u64),
  `Content-Type: application/sdp`, body = complete offer -> `200 application/sdp` complete answer.
  Failures: `400` bad network id or empty body, `413` body over 1 MiB, `503` connection limit,
  `500` with a decimal `CONNECTERROR` code as body, `502` answer timeout (15 s).
- The server is hand-rolled HTTP/1.1 on tokio, plaintext only (a TLS ClientHello is dropped, as
  BDS does), `Connection: close` on every response.

## LAN discovery (UDP 7551)

```
packet = HMAC-SHA256(key, plain) || AES-256-ECB-PKCS7(key, plain)
key    = SHA-256(u64_le(0xdeadbeef))
plain  = u16_le length of plain | u16_le id | u64_le sender network id | 8 zero bytes | body
id 0 request   body: empty
id 1 response  body: u32_le n | hex(ServerData) (n hex chars)
id 2 message   body: u64_le recipient | u32_le n | signal text (data past n is kept, as vanilla writes it)
ServerData v7: u8 7 | str server name | var32 protocol | str version | str level | var32 players |
               var32 max players | var32 game type | bool editor | bool hardcore |
               bool online auth | bool self-signed auth | str nonce | var32 connection type (4 = LAN)
str = varuint32 length + bytes; var32 = zigzag varint
```

The listener binds UDP 7551 (failure is logged and discovery is skipped), answers requests with its
advertisement and accepts offers in message packets (trickle ICE). `discovery::discover(timeout)`
broadcasts requests and lists responders.

## Xbox Live signaling (Realms, friends)

1. `account.discovery_service_uri("signaling-afd")` -> `GET {afd}/api/v1.0/configuration` with
   `Authorization: MCToken ...` -> `{"result":{"signalingUri","pingFrequency":"hh:mm:ss"}}`
   (falls back to the `signaling` service URI).
2. WebSocket (hand-rolled RFC 6455 over tokio-rustls) to `{signalingUri}/ws/v1.0/messaging/connect`
   with the same header; a 401 drops the token (`reject_services_token`) and retries once.
3. JSON-RPC 2.0: `System_Ping_v1_0 {}` every ping interval; `Signaling_TurnAuth_v1_0 {}` ->
   `{"ExpirationInSeconds","TurnAuthServers":[{"Username","Password","Urls"}]}` fed into the peer
   connection's ICE servers; `Signaling_SendClientMessage_v1_0 {"toPlayerId","messageId","message"}`
   whose `message` is inner JSON-RPC text `Signaling_WebRtc_v1_0 {"netherNetId","message": <signal>}`.
   The server calls `Signaling_ReceiveMessage_v1_0` with envelopes `{"From","Message","Id"}`
   (answered with `null`; received signals are acknowledged with an inner
   `Signaling_DeliveryNotification_V1_0 {"messageId"}`), `Signaling_ReceiveError_v1_0` and
   `System_Pong_v1_0`. Offers wait up to 5 s for delivery confirmation.
4. Peers are addressed by player messaging id (the Realm's network id from the Realms API); the
   session reconnects with backoff when dropped.

This path is unit-tested against a fake service only; it has not been run against Microsoft's.

## Status

- Interop: dialing BDS 1.26.61.1 (`test/compose.yml`) over LAN discovery signaling works:
  answer in ~110 ms, ICE connected ~310 ms, `ReliableDataChannel` open ~1.2 s, RequestNetworkSettings
  answered with NetworkSettings in 1-6 ms. That BDS does not listen on TCP for HTTP signaling, so the
  HTTP path is verified only between this crate's own listener and dialer.
- `cargo test -p mcbridge-nethernet` runs the codec tests and the loopback tests (HTTP and LAN
  discovery signaling, multi-segment payloads, concurrent senders, close in both directions).
  `MCBRIDGE_BDS=127.0.0.1:19140 cargo test -p mcbridge-nethernet --test interop -- --ignored
  --nocapture` runs the BDS tests (`MCBRIDGE_BDS_LAN` overrides the discovery endpoint).

## References

go-nethernet v1.0.25 (`conn.go`, `message.go`, `signal.go`, `dial.go`, `listener.go`,
`identity.go`, `endpoint/`, `discovery/`), gophertunnel v1.63.0 (`minecraft/nethernet.go`) and
`minecraft/service/signaling` from HashimTheArab/gophertunnel#253, https://minecraft.wiki/w/NetherNet.
All MIT; read for behaviour and ported.
