# Manual verification

Everything that needs a real game client or a real Realm has to be checked by hand. Automated tests cover
codecs, the handshake against offline servers, and the relay with our own client implementation.

Prerequisites: `cargo build --release`, `mcbridge.json` configured, `target/release/mcbridge auth bedrock`
and/or `auth java` completed, log level `debug` for the first run (`--log-level debug`).

Before any Bedrock test with a real client on this machine, stop the dockerized test server: it uses host
networking and owns UDP 7551, the LAN discovery port (`docker compose -f test/compose.yml stop bedrock`).

Joe's devices: a Windows laptop and a Nintendo Switch. The Switch cannot add servers by address; it must find
the proxy through LAN discovery on the same Wi-Fi. Two devices playing at the same time need two proxy
entries with two `account` names and two sign-ins.

## 1. Connect

- [ ] `make run`, then start Claude Code in the repo (`.mcp.json` attaches it to the running proxy). `status` tool reports
      `waiting_for_client` for each proxy.
- [ ] Bedrock, Switch: open Play, Friends tab. The proxy appears as a LAN world with the upstream's name
      and player count (the proxy mirrors the upstream status). First join may show a trust prompt for the
      proxy's identity; it must not reappear after restarting the proxy (the key is persisted in `.auth/`).
- [ ] Bedrock, Windows: the same under LAN games, and also via Add Server with this machine's LAN address and
      the listen port (HTTP signaling).
- [ ] Join. The world loads with your own skin and the same resource/behavior packs as a direct connection.
      `status` reports `connected`, your name and XUID/UUID, position and dimension.
- [ ] Java: same with the Java client against the Java listen address; `online_mode: true` must still let you in.
- [ ] Walk, sprint, swim, jump, place and break blocks, open chests, craft, ride something, use a boat,
      sleep in a bed, throw items, fire a bow, use an elytra if available. Nothing feels different from a direct
      connection: no rubber-banding, no inventory desync, no "Invalid movement" kicks.
- [ ] Leave and rejoin without restarting the proxy. Repeat three times.
- [ ] Have a second account join the server directly. `players` lists them; chat from them appears in
      `events` and `get_chat`.

## 2. Latency

- [ ] Compare in-game ping (F3 on Java; `/ping` or the pause menu on Bedrock) direct vs through the proxy on
      the same network. Expected overhead: under 2 ms on LAN. Anything over 10 ms is a bug.
- [ ] Rapid actions (spam-clicking a button, quick hotbar switching, bow charging) register as normal.

## 3. Observation

- [ ] `events` with `wait_ms` shows your chat, position changes, block changes you make, players joining.
- [ ] `blocks` `at` returns the right block under your feet; `surface` matches what you stand on; `region`
      around you reproduces a structure you can see; `find` locates a chest you placed nearby.
- [ ] Change dimension. `status` shows the new dimension; `blocks` queries work in it.

## 4. Actions as the player

- [ ] `chat`: the message appears in the game attributed to you, visible to the other account.
- [ ] `run_commands` with `["time set day", "weather clear", "gamemode creative"]`: each returns output text
      the same way the chat window shows it; the game reacts.
- [ ] A command you are not allowed to run returns a failure with the server's message, not a timeout.
- [ ] `teleport` moves you and returns the confirmed position.
- [ ] `build` with a `dry_run` shows the commands; without it, a 10x10x10 hollow box appears within a second
      and `verify: true` reports zero mismatches once chunks are loaded.
- [ ] Bedrock `place_blocks` with the matching block selected in your hotbar places it; with the wrong block
      selected it fails with a precondition error and nothing happens in game.
- [ ] While Claude runs a long `build`, keep moving and placing blocks yourself. Your actions are unaffected.
- [ ] Java: during a `build`, no "Successfully filled" lines appear in your chat; `run_commands` with
      `["time set day"]` still shows its line. Type `/time query daytime` yourself while a long build runs:
      its reply reaches your chat.
- [ ] Java: `structure_save` a small build, then `structure_paste` it with `rotate: 90` and with
      `mirror: x`: doors, stairs, fences, torches, beds and signs face the right way and nothing pops off.
- [ ] Java: a `.schem` downloaded from a schematic site (WorldEdit-made) copied into `structures/` shows in
      `structure_list` and pastes; a file saved by `structure_save` loads in WorldEdit (`//schem load`).
- [ ] `blocks` `heightmap` over the area around you matches the terrain; with `ground: true` trees vanish.

- [ ] Bedrock: the client leg negotiates "no compression" (`NetworkSettings` algorithm 0xFFFF,
      threshold 0). The world loads normally; if the client refuses, the log shows it right after
      `RequestNetworkSettings`.
- [ ] Bedrock: restart `mcbridge` and rejoin. The game shows no new trust prompt for the proxy
      (the listener's NetherNet identity key persists in `.auth/bedrock-nethernet-identity.key`).
- [ ] Bedrock `run_commands` before typing any command in game (default `CommandRequest`: origin
      `player`, fresh UUID, empty request id, player id 0, version `"latest"`; verified against
      BDS 1.26.61 only), then type `/time query daytime` in game and run `run_commands` again (now
      mirroring the client's request id format, player id and version). Both return output. The
      old Go bridge noted "CommandRequest packets can cause disconnects on Realms": run a command
      on the Realm and confirm the session survives.
- [ ] Bedrock `chat` before and after you typed a chat message yourself: other players see it
      under your name both times (default `Text`: type chat, your name and XUID from your login,
      no platform chat id, no filtered message; afterwards the client's own values).
- [ ] Bedrock `place_blocks` after placing one block by hand (so the proxy has seen your client's
      placement packets). If it fails with "the client places blocks through PlayerAuthInput item
      interactions", report it: your client uses the PlayerAuthInput form, which the proxy will
      not inject. Also try it after moving the held stack to another hotbar slot by hand (the
      held item's stack network id must still be accepted).

## 5. Failure handling

- [ ] Stop the upstream (leave the Realm offline / stop the test server). The client is disconnected with a
      message; `status` goes to `disconnected`; the listener stays up and the next join works when the
      upstream is back.
- [ ] Kill `mcbridge` while connected; the client shows a normal disconnect.
- [ ] Wrong account in `allow_identities`: the client is refused before login completes and the log says why.

## 6. Realms

- [ ] Bedrock Realm by invite code resolves (log shows the NetherNet network id) and connects over the Xbox
      Live signaling WebSocket. This path has only been tested against a fake signaling service: note any
      error text from the log verbatim.
- [ ] Java Realm by id (from `mcbridge realms java`) resolves and connects.

## 7. Java specifics

Automated tests cover login, relay, commands and observation against offline test servers of both bundled
releases with our own client, and the login as the real account against an online-mode 26.4.1 server
(`online_tests::online_upstream`). These need a real Java client (26.3 or 26.4.1) and real accounts.

- [ ] First join with the 26.4.1 client: the proxy's side of the 26.4 key exchange towards the game client
      has only been exercised by our own test client. Run with log level `debug`; the log shows every login
      packet of both legs by name and size (`login: client ... -> proxy: minecraft:key (78 bytes)`). With
      `online_mode: true` the expected order on the client leg is `intention`, `hello`, `key` (proxy), `key`
      (client), `apply_options`, `options_applied`, `login_finished`, `login_acknowledged`. If the game shows
      a disconnect screen during login, its text is the proxy's or the server's reason; note it and the last
      `login:` lines of the log. If it fails at `key` or `options_applied`, try `online_mode: false` once
      (no key exchange with the client) to tell the two halves apart.
- [ ] After that join, `blocks` `at` under your feet and `status` work (chunks of 26.4.1 carry a biome per
      block; decoding was checked on vanilla terrain and on this server through ViaVersion).

- [ ] `online_mode: true`: join through the proxy with your own account. The proxy verifies you with the
      session server; a second account that is not in `allow_identities` is refused with "... is not allowed
      to use this proxy" before the world loads.
- [ ] The proxy logs in upstream as the account from `mcbridge auth java`. Join with that same account and
      check chat on a server with `enforce-secure-profile=true` (any Realm): your typed chat shows as signed
      (no grey "not secure" marker) and you are not kicked. Joining with a different account than the proxy's
      is expected to break signed chat; note what happens.
- [ ] F3 / the server list ping through the proxy shows the upstream's MOTD, player count and version; the
      latency figure is the client-to-proxy hop (the proxy answers the ping itself).
- [ ] Commands typed in the game still work, including ones with signed arguments (`/msg`, `/me`, `/say`).
      `run_commands` with `["msg <you> hi"]` on a server that enforces secure profiles is expected to fail with
      a server message (unsigned command with signable arguments), not a kick.
- [ ] `chat` shows `<YourName> message` in game for everyone (it is a `/tellraw @a`; needs operator).
- [ ] Reconfiguration: a server that sends players back to configuration (e.g. a resource pack prompt after
      join, or `/transfer` to another server) keeps working; after a `/transfer` the client reconnects to the
      target directly and the proxy reports `disconnected`.
- [ ] Upstream `address` with an SRV record (a hostname whose `_minecraft._tcp` record points elsewhere)
      connects to the SRV target, as the vanilla client does.
- [ ] Die and respawn; change dimension through a portal: `status` follows, `events` shows `died` with the
      death message and `dimension_changed`; `blocks` answers in the new dimension.
- [ ] Inventory: pick up, drop and move items; `inventory` matches the game (slots are menu slots: 36-44
      hotbar, 9-35 main, 5-8 armor, 45 offhand). Switch hotbar slots: `held_slot` follows.
