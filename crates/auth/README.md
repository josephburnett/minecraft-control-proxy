# mcbridge-auth

Microsoft / Xbox Live sign-in, the Bedrock multiplayer token, the Java session token, and both
Realms APIs. Everything is hand-rolled on top of `mcbridge-http`. Ported from gophertunnel
v1.63.0, go-xsapi v2.0.3 and go-playfab v2.0.2 (all MIT). The headers and device fields were
cross-checked against cinnabar-mc/bedrock-services (`dev`, commit `cf4bfc5`, 2026-10-31).

All URLs live in `auth::Config`; `Config::default()` is production. The values below are the
defaults.

## Token cache

`CacheDir/bedrock.json` and `CacheDir/java.json`. Files are written atomically with mode 0600,
and the directory is created with mode 0700.

- bedrock: `{"live": LiveToken, "device": {"proof_key": b64url P-256 scalar, "token": XasToken},
  "minecraft_device_id": uuid}`
- java: `{"live": LiveToken, "minecraft": {"access_token", "expires_at", "profile": {"id","name"}}}`

`LiveToken` is `{"client_id","access_token","refresh_token","expires_at"}`, with `expires_at` in
Unix seconds. The device token and proof key are kept because XASD rate-limits new devices. The
Java Minecraft token (24 h) is kept because `login_with_xbox` is rate-limited.

`login(cache, prompt)` works in this order:
1. Use the cached token if it is valid for more than 60 s.
2. Otherwise refresh it.
3. Otherwise run the device-code flow through `prompt(verification_uri, user_code)`.
4. With no prompt, return `Error::InteractionRequired`.

## Microsoft Live (both editions)

| | |
|---|---|
| Client id | Bedrock: `0000000048183522` (Minecraft for Android, gophertunnel `auth.AndroidConfig`), `live::BEDROCK_CLIENT_ID`. Java: `00000000402b5328` (Minecraft Java launcher), `live::JAVA_CLIENT_ID`; `login_with_xbox` refuses the Android client with 403 "Invalid app registration". |
| Scope | `service::user.auth.xboxlive.com::MBI_SSL` |
| Start | `POST https://login.live.com/oauth20_connect.srf`, form `client_id`, `scope`, `response_type=device_code` -> `{user_code, device_code, verification_uri, expires_in, interval}` |
| Poll | `POST https://login.live.com/oauth20_token.srf`, form `client_id`, `device_code`, `grant_type=urn:ietf:params:oauth:grant-type:device_code`. On `authorization_pending` keep polling. On `slow_down` add 5 s to the interval. `authorization_declined`, `access_denied` and `expired_token` mean `Denied`. |
| Refresh | Same URL, form `grant_type=refresh_token`, `refresh_token`, `scope`, `client_id`, header `User-Agent: XAL Android 2025.04.20250326.000`. `invalid_grant` means `InteractionRequired`. |

## Xbox Live, Bedrock (SISU, go-xsapi)

**Identity.** The flow authenticates as the Xbox title **Minecraft for Android**. The title id is
`1739947436`, the client id is `0000000048183522`, and the device is `DeviceType=Android`,
`Version=13`. The user agent is `XAL Android 2025.04.20250326.000` and the sandbox is `RETAIL`.
The legacy chain's `titleId` is therefore the Android title. This is why gophertunnel forces
Android device data (`DeviceOS` = Android) in the client data. The minecraft-services session,
by contrast, reports a Windows10 device (see below), as gophertunnel and cinnabar both do.

**Request signing.** Requests carry a `Signature` header made with an ECDSA P-256 proof key:
- Signed bytes: `u32 BE policy version, 0, u64 BE FILETIME (100 ns since 1601, server-time corrected from Date headers), 0, METHOD, 0, path?query, 0, Authorization value, 0, [extra headers, 0], body[..MaxBodyBytes or all], 0`.
- Header value: `base64(version || filetime || r(32) || s(32))`.
- Signature policies: the device, XSTS and NSAL requests use version 1 over the whole body. SISU uses the policy NSAL default gives `sisu.xboxlive.com` (index 1: version 1, `MaxBodyBytes` 2147483647).
- Proof key JWK: `{"use":"sig","kty":"EC","crv":"P-256","alg":"ES256","x","y"}`.

1. **Device token.** `POST https://device.auth.xboxlive.com/device/authenticate`
   - Headers: `User-Agent`, `x-xbl-contract-version: 1`, `Signature`.
   - Body: `{"RelyingParty":"http://auth.xboxlive.com","TokenType":"JWT","Properties":{"AuthMethod":"ProofOfPossession","Id":"{<uuid>}","DeviceType":"Android","Version":"13","ProofKey":JWK}}`.
2. **NSAL default.** `GET https://title.mgt.xboxlive.com/titles/default/endpoints?type=1`
   - Header: `x-xbl-contract-version: 1`. The request is unauthenticated.
3. **SISU.** `POST https://sisu.xboxlive.com/authorize`
   - Body: `{"AccessToken":"t=<live access>","AppId":"0000000048183522","DeviceToken","Sandbox":"RETAIL","UseModernGamertag":true,"SiteName":"user.auth.xboxlive.com","RelyingParty":"http://xboxlive.com","ProofKey":JWK}`.
   - Response: `TitleToken`, `UserToken` and `AuthorizationToken`. Each token has the shape `{IssueInstant, NotAfter, Token, DisplayClaims}`.
   - Identity comes from `AuthorizationToken.DisplayClaims.xui[0]`: `xid` is the XUID, `gtg` the gamertag, `uhs` the user hash.
   - Errors arrive in the `X-Err` header and are mapped to readable `Denied` messages.
4. **XSTS.** `POST https://xsts.auth.xboxlive.com/xsts/authorize`
   - Signed, with `x-xbl-contract-version: 1`.
   - Body: `{"RelyingParty":rp,"TokenType":"JWT","Properties":{"SandboxId":"RETAIL","DeviceToken","TitleToken","UserTokens":[user]}}`.
   - Tokens are cached per relying party.
   - Used as `Authorization: XBL3.0 x=<uhs>;<token>` (`xbox::xbl3_header`).
5. **NSAL current.** `GET https://title.mgt.xboxlive.com/titles/current/endpoints`
   - Headers: `XBL3.0` token for `http://xboxlive.com`, plus `Signature`.
   - Resolves the relying party for a URL. An FQDN match wins; otherwise the last match is used.

Relying parties:

| Service | Relying party |
|---|---|
| PlayFab `20ca2.playfabapi.com` | From NSAL current. Fallback `https://b980a380.minecraft.playfabapi.com/`. |
| `multiplayer.minecraft.net` (legacy chain) | From NSAL current. Fallback `https://multiplayer.minecraft.net/`. |
| Bedrock Realms | Fixed: `https://pocket.realms.minecraft.net/` (gophertunnel and cinnabar). |

## Bedrock multiplayer token (Login since 1.26.10)

1. **Discovery.** `GET https://client.discovery.minecraft-services.net/api/v1.0/discovery/MinecraftPE/builds/1.26.60`
   - Headers: `Content-Type: application/json`, `User-Agent: libhttpclient/1.0.0.0`.
   - Read from `result.serviceEnvironments`:
     - `auth.prod.serviceUri` (`https://authorization.franchise.minecraft-services.net`)
     - `auth.prod.playfabTitleId` (`20CA2`)
     - `realms_frontend_bedrock_legacy.prod.serviceUri` (`https://bedrock.frontendlegacy.realms.minecraft-services.net`)
   - Other environments are available through `discovery_service_uri(name)`, for example `signaling` or `signaling-afd`.
2. **PlayFab.** `POST https://20ca2.playfabapi.com/Client/LoginWithXbox`
   - Header: `Accept-Language: en-US, en`.
   - Body: `{"TitleId":"20CA2","CreateAccount":true,"XboxToken":"XBL3.0 x=<uhs>;<xsts>"}`.
   - Response: `data.SessionTicket`, `data.PlayFabId` and `data.EntityToken`. The ticket is reused for 24 h minus 15 min.
3. **Session start.** `POST <auth>/api/v1.0/session/start`
   - Headers: `Accept: application/json`, `User-Agent: libhttpclient/1.0.0.0`, `session-id: <uuid per Account>`.
   - Body:
     ```json
     {"device":{"applicationType":"MinecraftPE","capabilities":[],"gameVersion":"1.26.60","id":"<persistent uuid>",
       "memory":"17179869184","hardwareMemoryTier":5,"networkProtocolVersion":2225,"platform":"Windows10",
       "playFabTitleId":"20CA2","storePlatform":"uwp.store","type":"Windows10"},
      "user":{"language":"en","languageCode":"en-US","regionCode":"US","token":"<SessionTicket>","tokenType":"PlayFab"}}
     ```
   - Response: `result.authorizationHeader` = `MCToken <JWT>` (the claims include `pmid`) and `result.validUntil`. `services_token()` exposes the header for the NetherNet signaling WebSocket.
   - `hardwareMemoryTier` and `networkProtocolVersion` come from cinnabar. gophertunnel omits them.
4. **Multiplayer token.** `POST <auth>/api/v1.0/multiplayer/session/start`
   - Headers: as for session start, plus `Authorization: MCToken ...`.
   - Body: `{"publicKey":"<base64 SPKI DER of the session P-384 key>"}`.
   - Response: `result.signedToken`, `result.validUntil`.
   - On 401 the service token is dropped and the request is retried once.
   - Token claims, read by `parse_multiplayer_token`:
     - `ipt`: `PlayFab`
     - `mid`: PlayFab id
     - `tid`: `20CA2`
     - `cpk`: the public key sent
     - `xid`: XUID
     - `xname`: gamertag
     - `leguuid`: offline only
     - standard claims: `iss`, `aud` = `api://auth-minecraft-services/multiplayer`, `exp`, `nbf`, `iat`
5. **Legacy chain** (`minecraft_chain`). gophertunnel still sends it in `Certificate` next to the token.
   - Request: `POST https://multiplayer.minecraft.net/authentication`
   - Headers: `User-Agent: MCPE/Android`, `Client-Version: 1.26.60`, `Content-Type: application/json`, and `Authorization: XBL3.0` with the XSTS token for `https://multiplayer.minecraft.net/`. No `Signature` header.
   - Body: `{"identityPublicKey":"<base64 SPKI DER>"}`.
   - Returns the response body verbatim (`{"chain":[...]}`), as gophertunnel's `RequestMinecraftChain` does.

**Identity UUID.** `identity()` builds `Identity.identity` with `md5("pocket-auth-1-xuid:" + xuid)`,
as a version-3 UUID. This is how servers derive it from the token's `xid` (gophertunnel
`login.identityFromXUID`). The live test checks it against `extraData.identity` in the legacy
chain.

## Bedrock Realms

Base URL: from discovery, with `https://bedrock.frontendlegacy.realms.minecraft-services.net` as the fallback.

Headers on every request:
- `Authorization: XBL3.0` (relying party `https://pocket.realms.minecraft.net/`)
- `Client-Version: 1.26.60`
- `x-clientplatform: Android`
- `x-networkprotocolversion: 2225`
- `User-Agent: libhttpclient/1.0.0.0`

Endpoints:
- `GET /worlds` -> `{"servers":[{id,name,owner,ownerUUID,state,...}]}`.
- `GET /worlds/v1/link/<invite>` -> the Realm.
- `POST /worlds/<id>/join`, body `{"joinIntention":"VANILLA","pingRegions":[]}` (cinnabar; gophertunnel uses `GET`).
  - 503 or 277 means the Realm is starting: retry after `Retry-After` (default 3 s), up to `realm_join_deadline` (180 s).
  - 403 means not a member. 404 means not found.
  - The response is `{address, networkProtocol, pendingUpdate, sessionRegionData}`.
  - `networkProtocol` `DEFAULT` or absent gives `RealmEndpoint::Address(host:port)`.
  - `NETHERNET` or `NETHERNET_JSONRPC` gives `RealmEndpoint::NetherNet{network_id}`, an opaque string that may be UUID-shaped.
- `Client-Version` negotiation: on `400 {"reason":"unknown_client_version"}`, walk the patch number down through `GET /mco/client/compatible` (body `COMPATIBLE`) and keep the first version accepted.

## Java

1. **XBL user token.** `POST https://user.auth.xboxlive.com/user/authenticate`, unsigned.
   - Header: `x-xbl-contract-version: 1`.
   - Body: `{"RelyingParty":"http://auth.xboxlive.com","TokenType":"JWT","Properties":{"AuthMethod":"RPS","SiteName":"user.auth.xboxlive.com","RpsTicket":"t=<live access>"}}`.
2. **XSTS.** `POST https://xsts.auth.xboxlive.com/xsts/authorize`, unsigned.
   - Body: `{"RelyingParty":"rp://api.minecraftservices.com/","TokenType":"JWT","Properties":{"SandboxId":"RETAIL","UserTokens":[user]}}`.
   - A 401 response carries `XErr`, for example 2148916233 (no Xbox profile) or 2148916238 (child account).
3. **Minecraft token.** `POST https://api.minecraftservices.com/authentication/login_with_xbox`
   - Body: `{"identityToken":"XBL3.0 x=<uhs>;<xsts>"}`.
   - Response: `{access_token, expires_in}`.
4. **Profile.** `GET https://api.minecraftservices.com/minecraft/profile` with `Authorization: Bearer <access>`.
   - Response: `{id (no dashes), name}`. A 404 means the account does not own Java Edition.
5. **Session join.** `POST https://sessionserver.mojang.com/session/minecraft/join`
   - Body: `{"accessToken","selectedProfile":<id>,"serverId":<hash>}`.
   - Expected response: 204.
6. **hasJoined.** `GET https://sessionserver.mojang.com/session/minecraft/hasJoined?username=..&serverId=..`
   - 200 returns the profile. 204 means not joined.
7. **Java Realms.** Base URL `https://pc.realms.minecraft.net`.
   - Header: `Cookie: sid=token:<access>:<uuid>; user=<name>; version=26.3`.
   - `GET /worlds` lists Realms.
   - `GET /worlds/v1/<id>/join/pc` returns `{"address":"host:port",...}`. On 503, retry as for Bedrock.

### Java client id

Not yet verified. The open question is whether `login_with_xbox` accepts an XSTS token whose
user token came from the Android Minecraft Live client id (`0000000048183522`). The classic
user-token path above needs no device or title token, so it should not matter which title the
token belongs to. Mojang's service rejects some unapproved Azure app ids, however, and Live
client ids are a different class. `live_java` (below) settles this. If it fails, set
`Config::java_client_id` to another Live id and change `live::JAVA_CLIENT_ID`.

## JWT helpers (`auth::jwt`)

- base64url and base64 helpers.
- `decode_header` and `decode_claims`. These do not verify the signature.
- `sign_es384` / `sign_es256` and `verify_es384` / `verify_es256`: JWS compact form, raw `r||s` signatures, header keys sorted (`{"alg":..,"x5u":..}`, which is go-jose's order).
- `p384_spki_der` and `p384_x5u`: the `x5u`, `cpk` and `identityPublicKey` format.
- `parse_p384_public_key`: accepts SPKI DER or SEC1.
- `generate_p384` and `generate_p256`.

## Tests

`cargo test -p mcbridge-auth` replays these flows against `http::testing::TestServer`. Each test
asserts the exact path, headers and body of every request, and verifies the Xbox signatures.

Live tests are marked `#[ignore]` and are also gated on `MCBRIDGE_LIVE_AUTH=1`. They use the
cache in `MCBRIDGE_AUTH_CACHE`, or `<repo>/.auth` when it is unset:

```
MCBRIDGE_LIVE_AUTH=1 cargo test -p mcbridge-auth live_bedrock -- --ignored --nocapture
MCBRIDGE_LIVE_AUTH=1 cargo test -p mcbridge-auth live_java -- --ignored --nocapture
```
