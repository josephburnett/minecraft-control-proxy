# Manual verification

Everything that needs a real game client or a real Realm has to be checked by hand. Automated tests cover
codecs, the handshake against offline servers, and the relay with our own client implementation.

Prerequisites: `cargo build --release`, `mcbridge.json` configured, `target/release/mcbridge auth bedrock`
and/or `auth java` completed, log level `debug` for the first run (`--log-level debug`).

## 1. Connect

- [ ] Start Claude Code in the repo so `.mcp.json` launches `mcbridge serve`. `status` tool reports
      `waiting_for_client` for each proxy.
- [ ] Bedrock: add a server in the game pointing at the listen address and port. The server list entry shows
      the upstream's MOTD and player count (the proxy mirrors the upstream status).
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

## 5. Failure handling

- [ ] Stop the upstream (leave the Realm offline / stop the test server). The client is disconnected with a
      message; `status` goes to `disconnected`; the listener stays up and the next join works when the
      upstream is back.
- [ ] Kill `mcbridge` while connected; the client shows a normal disconnect.
- [ ] Wrong account in `allow_identities`: the client is refused before login completes and the log says why.

## 6. Realms

- [ ] Bedrock Realm by invite code resolves and connects. If the log says the Realm returned a NetherNet
      address, note the date; NetherNet is not supported yet.
- [ ] Java Realm by id (from `mcbridge realms java`) resolves and connects.
