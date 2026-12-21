# mcbridge-auth

Microsoft / Xbox Live sign-in, the Minecraft session token, the session server and the Realms API.
Everything is hand-rolled on top of `mcbridge-http`. The Live device-code flow was ported from
gophertunnel v1.63.0 and go-xsapi v2.0.3 (both MIT).

All URLs live in `auth::Config`; `Config::default()` is production. The values below are the
defaults.

## Token cache

`CacheDir/java.json`, written atomically with mode 0600; the directory is created with mode 0700.

`{"live": LiveToken, "minecraft": {"access_token", "expires_at", "profile": {"id","name"}}}`

`LiveToken` is `{"client_id","access_token","refresh_token","expires_at"}`, with `expires_at` in
Unix seconds. The Minecraft token (24 h) is kept because `login_with_xbox` is rate-limited.

`login(cache, prompt)` works in this order:
1. Use the cached Minecraft token if it is valid for more than 5 minutes.
2. Otherwise use the cached Live token, refreshing it if needed, and log in to Minecraft again.
3. Otherwise run the device-code flow through `prompt(verification_uri, user_code)`.
4. With no prompt, return `Error::InteractionRequired`.

## Microsoft Live

| | |
|---|---|
| Client id | `00000000402b5328` (Minecraft Java launcher), `live::JAVA_CLIENT_ID`. `login_with_xbox` refuses Live client ids not registered for Java with 403 "Invalid app registration". |
| Scope | `service::user.auth.xboxlive.com::MBI_SSL` |
| Start | `POST https://login.live.com/oauth20_connect.srf`, form `client_id`, `scope`, `response_type=device_code` -> `{user_code, device_code, verification_uri, expires_in, interval}` |
| Poll | `POST https://login.live.com/oauth20_token.srf`, form `client_id`, `device_code`, `grant_type=urn:ietf:params:oauth:grant-type:device_code`. On `authorization_pending` keep polling. On `slow_down` add 5 s to the interval. `authorization_declined`, `access_denied` and `expired_token` mean `Denied`. |
| Refresh | Same URL, form `grant_type=refresh_token`, `refresh_token`, `scope`, `client_id`, header `User-Agent: XAL Android 2025.04.20250326.000`. `invalid_grant` means `InteractionRequired`. |

## Minecraft services

1. **XBL user token.** `POST https://user.auth.xboxlive.com/user/authenticate`, unsigned.
   - Header: `x-xbl-contract-version: 1`.
   - Body: `{"RelyingParty":"http://auth.xboxlive.com","TokenType":"JWT","Properties":{"AuthMethod":"RPS","SiteName":"user.auth.xboxlive.com","RpsTicket":"t=<live access>"}}`.
2. **XSTS.** `POST https://xsts.auth.xboxlive.com/xsts/authorize`, unsigned.
   - Body: `{"RelyingParty":"rp://api.minecraftservices.com/","TokenType":"JWT","Properties":{"SandboxId":"RETAIL","UserTokens":[user]}}`.
   - A 401 response carries an `XErr` code (in the body or the `X-Err` header), for example
     2148916233 (no Xbox profile) or 2148916238 (child account); known codes become readable
     `Denied` messages.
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
7. **Realms.** Base URL `https://pc.realms.minecraft.net`.
   - Header: `Cookie: sid=token:<access>:<uuid>; user=<name>; version=26.3`.
   - `GET /worlds` lists Realms.
   - `GET /worlds/v1/<id>/join/pc` returns `{"address":"host:port",...}`. 503 means the Realm is
     starting: retry after `Retry-After` (default 3 s), up to `realm_join_deadline` (180 s).
     403 means not a member, 404 not found.

## Tests

`cargo test -p mcbridge-auth` replays these flows against `http::testing::TestServer`. Each test
asserts the exact path, headers and body of every request.

The live test is marked `#[ignore]` and is also gated on `MCBRIDGE_LIVE_AUTH=1`. It uses the
cache in `MCBRIDGE_AUTH_CACHE`, or `<repo>/.auth` when it is unset:

```
MCBRIDGE_LIVE_AUTH=1 cargo test -p mcbridge-auth live_java -- --ignored --nocapture
```
