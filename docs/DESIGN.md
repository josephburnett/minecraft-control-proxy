# mcbridge design

A Minecraft proxy that is also an MCP server. A player connects their normal game client to the proxy; the
proxy connects to the real server (a Realm or any server by address). Claude talks to
the proxy over MCP and can observe everything that flows through it and act as the player.

Hard requirements, in priority order:

1. **Unaltered streams.** Every packet from the client is delivered to the server byte-for-byte, and vice
   versa, unless the change is the explicit purpose of an action. Observation never mutates.
2. **Faithful injection.** Anything the proxy injects must be indistinguishable from what the real client would
   send: same packet types, same field values, same ordering constraints. Nothing is "approximately right".
3. **Low latency.** No flush timers, no batching delays. A received batch is decoded, observed and forwarded
   immediately. Per-packet work on the hot path is a type-id peek and, for a small watched set, a decode.
4. **Rust only, minimal dependencies.** See [Dependency policy](#dependency-policy).

The game is Minecraft: Java Edition.

## Repository layout

```
Cargo.toml                workspace
rust-toolchain.toml       stable
crates/
  core/  (crate `mccore`)  protocol-independent model: events, world, snapshot, Backend trait, MCP tools,
                          build compiler, structures
  mcp/                    JSON-RPC 2.0 + MCP over stdio (hand-rolled)
  http/                   HTTP/1.1 client over rustls, URL parsing, JSON helpers (hand-rolled)
  auth/                   Microsoft Live / Xbox Live / XSTS, minecraftservices, session server, Realms API,
                          token cache
  java/                   Java protocol: framing, compression, encryption, login, relay, decoders, Backend
  mcbridge/               binary: config, CLI, wiring, logging
  gendata/                regenerates the bundled block/registry/packet-id/translation data (Rust, no scripts)
test/                     docker compose for the offline Java server used by the live tests
docs/                     this file, VERIFY.md (manual checklist), protocol notes per crate
```

## Process model

`mcbridge serve` runs on its own (`make run`) and offers MCP on a Unix socket (`mcbridge.sock`, mode 0600,
`socket` in the config). Claude Code starts `mcbridge connect` from `.mcp.json`: a relay between its
stdin/stdout and that socket, so sessions come and go without restarting the proxy and several can attach at
once, each with its own MCP session over the shared proxies. A second `serve` on the same socket refuses to
start. Logs go to a file (never stdout). The process runs one or more **proxies** from the config file, each with a listen address
and an upstream. Each proxy accepts one game client at a time and keeps its listener open across
sessions.

```
          MCP (stdio -> connect -> socket)
  Claude Code  <------------------>  mcbridge
                                      |  core: EventLog, World, Snapshot, tools
                                      |
                                 java::Proxy
                         listener (TCP)   dialer (TCP)
                               ^                |
                          game client     server / Realm
```

## Relay model

The proxy terminates encryption on both legs, so it must complete the login handshake with each side itself.
Everything after login is relayed raw. The one exception is the explicit purpose of an action: the
feedback of a quiet command the proxy injected is not forwarded to the game client (see
[Quiet commands](#quiet-commands)).

**Lockstep handshake.** When a game client connects, the proxy immediately dials upstream. Each leg completes
only the part of the handshake that is cryptographically bound to the proxy:

- 26.3 (protocol 777): `Handshake`, `LoginStart`, `EncryptionRequest`/`EncryptionResponse`,
  `SetCompression`, `LoginSuccess`, `LoginAcknowledged`.
- 26.4 (protocol 779): `Handshake`, `hello`, the X25519 exchange `key`/`key`,
  `apply_options`/`options_applied`, `setup_compression`, `login_finished`, `login_acknowledged`
  (`docs/JAVA-LOGIN-779.md`). The proxy alters one byte of one login packet: the options byte that ends
  `login_finished` tells the client whether to compress, and it is cleared on the way to the client because
  the client leg is not compressed. The alternative, compressing the client leg to match the server, would
  keep that byte and cost a zlib pass per packet on a loopback hop for the whole session.

From the configuration phase on, packets flow raw in both directions. The proxy does not construct
registries, resource pack flows or anything else; it only observes them. The client's own configuration
packets (client information, brand, known packs) reach the server unchanged, so the server sees the same
client it would have seen directly; only the identity-bound login (the account, keys, session join) is the
proxy's.

**Hot path.** Per direction, one task:

```
recv frame -> decrypt -> decompress -> split into packets
  -> recompress for the other leg -> encrypt -> send now
  then: for each packet: peek id; if watched -> decode a *copy* into state (never mutate the original)
```

Forwarding happens before observation so a large chunk decode never delays its own batch; since observation
never changes bytes the result is identical.

Packet bytes forwarded are the original slices. Compression and encryption are per leg, so re-framing is
unavoidable, but the packet payloads are identical. There is no flush timer anywhere. The client leg is
uncompressed (the proxy never announces a threshold to the client); the upstream leg uses whatever the
server dictates.

**Injection.** Actions put packets onto a per-proxy injection channel consumed by the client-to-server task,
so injected packets serialize with the client's own packets and go out in their own batch immediately. The
reverse channel exists for server-to-client injection (used only for things like local status text, off by
default).

**Faithful actions.** Injected packets are the ones the real client sends:

- Commands are the unsigned `chat_command` packet, as the real client sends a command without signed
  arguments. Chat-prefixed slash commands are never used.
- The proxy never synthesizes movement. There is no keep-alive loop; the real client keeps the session alive.

## Core (`crates/core`)

- **Types**: `Dimension`, `BlockPos`, `Vec3`, `BlockState { name, properties }`, `Entity`,
  `PlayerInfo`, `ItemStack`.
- **EventLog**: ring buffer of `Stamped { seq, time, event }` plus a notifier for long-polling. Events:
  connection state, chat, command output, position/dimension changes, players joining/leaving, block changes,
  chunk loads, entities, health, time, titles, deaths, inventory changes.
- **World**: block storage keyed by `(dimension, chunk x, chunk z)` with paletted 16x16x16 sections. Queries:
  block at, region iteration with run-length output, find blocks by name within a radius, highest block at
  (x, z). The Java observer fills it from `level_chunk_with_light` and `block_update`/`section_blocks_update`
  through a block-state registry.
- **Snapshot**: position, rotation, dimension, health, game mode, players, entities, inventory, world time,
  connection status. Built from decoded packets.
- **Backend trait**: `name()`, `snapshot()`, `world()`, `events()`, `send_chat`, `run_command`,
  `run_command_quiet`, `data_version()`. `java::Proxy` implements it; the tool layer and its tests are
  written against it (`mccore::testing::MockBackend` stands in for a proxy). Actions refused in the current
  state (such as an unsupported client version) return `Error::Unsupported`.
- **Tools** (the MCP surface, see below) and the **build compiler** that turns shapes into minimal command
  sequences.

## MCP tools

Designed for three goals: run sequences of commands, build large things quickly, navigate the world.

| Tool | Purpose |
|---|---|
| `status` | Connection state per proxy, player identity, position, dimension, health, game mode, server. |
| `run_commands` | Execute an ordered list of commands as the player. Returns per-command output, success and timing. Options: `stop_on_error`, `delay_ms`, `quiet` (default false), `target` (which proxy). |
| `build` | Compile a structure into the fewest `/fill` and `/setblock` commands and execute them. Input: shapes (`box`, `hollow_box`, `sphere`, `cylinder`, `line`; a plane is a one-thick box) and explicit block lists. Options: dry run, verify against the world model after building, delay between commands, `quiet` (default true). |
| `structure_save` | Save a box of loaded blocks (`from`, `to` inclusive, `dimension`) as a named Sponge schematic; `overwrite` to replace one. |
| `structure_list` | Structures in `structures_dir` with size, non-air blocks, palette size, data version and the block entities / entities they carry. |
| `structure_paste` | Paste a structure with its minimum corner at `position` after `rotate` (0/90/180/270 clockwise from above) and `mirror` (none/x/z), through the build compiler. Options: `skip_air` (default true), `dry_run`, `verify`, `delay_ms`, `stop_on_error`, `quiet` (default true). |
| `blocks` | World queries: `at`, `region` (run-length encoded), `find` (by name, radius), `surface` (highest block), `heightmap` (column heights over a rectangle of up to 128 by 128 as rows of numbers; `ground` looks through trees and plants). |
| `teleport` | Teleport the player (a `/tp` through `run_commands` semantics with position confirmation from the stream). |
| `players` | Online players. |
| `entities` | Nearby tracked entities with positions. |
| `inventory` | Player inventory and selected slot. |
| `chat` | Send a chat message as the player. |
| `events` | Poll the event log from a sequence number with optional long-poll wait. |

Every tool takes an optional `target` naming a proxy from the config when more than one is running; with one
proxy it is omitted.

### Structures

Files are Sponge Schematics (`crates/core/src/schematic.rs`, spec at
https://github.com/SpongePowered/Schematic-Specification): gzip-compressed NBT, version 3 written,
versions 1 to 3 read, palette plus varint block indices in `x + z * Width + y * Width * Length` order.
Writing records the session's `DataVersion` (the `world_version` bundled per release) and
`Metadata` (`Name`, `Author`, `Date`), no block entities, entities or biomes. NBT lives in `mccore::nbt`,
shared with the Java protocol; gzip is flate2 (rust backend). Legacy MCEdit `.schematic` files, vanilla
structure-block `.nbt` files and Litematica files are not read. Blocks are not upgraded between game
versions: a paste reports a `note` when the file's data version differs from the server's, and blocks
whose names changed fail like any unknown block.

Names (`crates/core/src/structures.rs`) are file names without `.schem`: no `/`, `\`, `:`, NUL or control
characters, no leading dot, at most 100 characters. Any file in `structures_dir` with such a name and a
`.schem` extension (any case) can be pasted, including downloaded ones. `structure_save` reads only the world
model (it refuses if any block of the box is unloaded or an unknown state, or the box is over 1048576
blocks) and writes through a temporary file.

Paste places blocks in phases so supports exist first: air (only with `skip_air: false`), ordinary blocks,
falling blocks (sand, gravel, concrete powder, anvils, scaffolding) bottom layer first, attached blocks
(torches, lanterns, ladders, vines, buttons, levers, signs, banners, carpets, pressure plates, rails,
redstone, plants, candles, snow layers, coral, chains, ...) bottom layer first, two-block blocks (anything
with `half=lower/upper` or `part=foot/head`: doors, beds, tall plants) as one `setblock` per half with the
partner directly after, fluids last. Hanging blocks (a lantern under a chain, vines hanging down) are
placed bottom-up like the rest, before their support: this works because vanilla checks a block's support
when the support's position changes and `/setblock` does not check the placed block itself, but a block
that rechecks on any neighbour change could drop if a neighbour is set between it and its support. Not
handled: block updates the server performs afterwards (fences reconnect to what is around the paste,
stairs reshape, redstone updates, water flows into gaps the file leaves as air under `skip_air`), and
blocks outside the phase lists that need support (they are placed as ordinary blocks).

Rotation and mirroring (`crates/core/src/transform.rs`) transform positions and these block state properties:
`facing` (horizontal values), `axis`, `rotation` (0-15), the `north`/`east`/`south`/`west` side
properties of fences, panes, walls, redstone, vines, lichen, mushroom blocks and the like, stair `shape`
(left and right swap under a mirror), rail `shape` (straight, ascending and curves), door `hinge` and chest
`type` (swap under a mirror) and `orientation` (crafter, jigsaw). Not transformed: directional data
inside block entities (structure block rotation, for instance; block entities are not placed anyway) and
modded blocks whose directional properties use other names. Properties without a horizontal direction
(`half`, `face`, `attachment`, `vertical_direction`, `tilt`, `up`/`down`, piston `type`) pass through
unchanged, which is correct for them. The transform tests check that four quarter turns, two half turns and mirroring twice are the
identity and that a half turn equals mirror x then mirror z, for every handled property.

### Quiet commands

`build` and `structure_paste` (and `run_commands` with `quiet: true`) call `Backend::run_command_quiet`. The
relay (`crates/java/src/quiet.rs`) withholds a clientbound `system_chat` from the game client when
all of these hold: a quiet command's collection window is open (armed right before the command is written,
closed when its collection ends, at most one at a time); the game client has not sent a command of its own
during the window or in the 5 s before it; the line is not an action-bar overlay; its translation key (top
level, or the first child, where the server wraps failures in a red component) is the command's own
(`commands.<name>.*`, `tp` mapping to `teleport`, ...) or a generic command error (`command.unknown.*`,
`command.expected.*`, `command.exception`, `command.failed`, `argument(s).*`, `parsing.*`,
`permissions.requires.*`), or it is the second line of a syntax error (containing
`command.context.here`); and the window has withheld fewer than 8 lines. Withheld packets are still
observed, so the tool result has the output. Player chat, other operators' broadcasts (`chat.type.admin`),
plain-text plugin messages, late feedback and wrappers such as `execute` are never withheld. The one
misattribution left is a line with exactly those keys from another source (a plugin sending vanilla
command texts, a command block whose output goes to this player) inside a window of about 100 ms.

## Protocol (`crates/java`)

- Transport: TCP, VarInt-length frames, zlib compression above threshold, AES-128-CFB8 encryption (one
  shared secret as key and IV of both directions before protocol 779; a key and an IV per direction from
  779 on).
- States: handshake, login, configuration, play. Login to upstream with the proxy's account: Microsoft ->
  XBL -> XSTS (`rp://api.minecraftservices.com/`) -> `login_with_xbox` -> profile; session server `join`
  during encryption. The client leg verifies the connecting player through the session server when
  `online_mode` is set, otherwise accepts offline.
- Login per protocol (`crates/java/src/session.rs`): 777 uses the RSA handshake (`crypto.rs`), 779 the X25519
  exchange (`kex.rs`). With `online_mode` the client leg plays the server's side of either (779: a fresh
  X25519 key per login, `hasJoined` with the session digest, `apply_options(encryption)`); without it the
  client leg does no exchange, like a vanilla offline server. Upstream, 779 encryption starts after
  `options_applied` and compression after `login_acknowledged` (or after `options_applied` when
  `apply_options` carries the compression bit, which Paper with ViaVersion does). A failure on either leg
  is sent to the game client as a login disconnect with the reason while the client is still in the login
  state; at log level `debug` every login packet of both legs is logged by name and size.
- Protocol versions: several releases are bundled (26.3 = protocol 777, 26.4.1 = 779; `crates/java/src/version.rs`).
  The version of a session is the protocol the client declares in its handshake, forwarded upstream as is,
  so both legs speak it; a protocol newer than every bundled one gets the play-only fallback below, and older
  or in-between protocols get a login disconnect naming the supported versions (server list pings work for
  any protocol). Code names packets by internal ids (the union of every version's packets);
  each version's table maps wire ids to internal ids and back by array index, once per packet on the relay.
  Registries and translations are per version. Packet layouts are shared code, so a new release is a data
  regeneration plus a check of the layouts the observer decodes (`live_observe_direct`, on a world with
  normal terrain as well as the flat test world: 779's per-block biomes only show there).
- Play-only fallback for newer clients (`version::Support::Newer`, `Leg::unsupported`): Minecraft renumbers
  play packets several times a year but rarely changes the login, so a client on a protocol newer than the
  newest bundled version is logged in with the newest version's login flow and login ids (its own protocol
  number still goes upstream in the handshake and into the 779 key exchange transcript). The proxy has to
  understand the login state anyway: it terminates encryption and compression on each leg, so it must
  recognise `key`, `apply_options`, `setup_compression`, `custom_query`/`cookie_request`, `login_finished`
  and `login_acknowledged`. After login the relay runs in opaque mode: it looks at no packet id at all. The
  framing of each leg (compression threshold, encryption) is fixed by the end of login and no configuration
  or play packet changes it, so deframing and re-framing opaque packets stays exact. What the relay
  normally derives from ids is switched off rather than guessed: phase tracking (`finish_configuration`,
  `start_configuration`, `configuration_acknowledged`; the phase stays `configuration`, so actions never
  see play), the end on the server's `disconnect` (the session ends when a side closes its connection,
  which a vanilla server does right after `disconnect`, relayed like any packet), observation, and
  injection (refused). Reading unknown ids through the newest table would misbehave: an ordinary packet
  renumbered onto `disconnect` would end the session. The snapshot carries `unsupported_version`
  ("protocol N; playing works, tools are off until mcbridge is updated: run make add-version ..."), which
  `status` reports and `run_commands`/`build`/`teleport`/`chat` fail with. If the login itself fails (a
  changed login packet, layout or exchange), the client gets the usual unsupported-version refusal with the
  supported versions and the reason; a refusal from the server itself is forwarded unchanged, as always.
- Adding a release: `make add-version V=<release>` (`crates/gendata/src/add_version.rs`) downloads and
  verifies the server jar, runs the data generator in Docker, writes the data and the generated tables, and
  reports the packets added, removed and renamed against the previous newest version, flagging those the
  code names. Field layouts are not compared; `live_observe_direct` checks them.
- Chat signing: commands without signed arguments use the unsigned `chat_command` packet. Chat as the player
  is sent as `/tellraw @a` through a command so it never conflicts with the client's signed chat session.
- Watched packets: `login`/`respawn` (dimension), `player_position` (both directions), `system_chat`,
  `player_chat`, `disguised_chat`, `player_info_update/remove`, `spawn_entity`, `remove_entities`,
  `entity_position*`/`teleport_entity`, `update_time`, `set_health`, `container_set_content/slot`,
  `set_held_slot`, `block_update`, `section_blocks_update`, `level_chunk_with_light`, `forget_level_chunk`,
  `set_title_text`, `disconnect`, plus the client's `chat_command` to learn conventions.
- Block state registry: the protocol does not send block state names. Generated data files for each
  bundled version live in `crates/java/data/<version>/` with their provenance documented; unknown state ids
  decode as `minecraft:unknown[state_id=N]`.

## Authentication (`crates/auth`)

- Microsoft Live device-code flow with the Java launcher's client id, token cache as JSON under `.auth/`
  (gitignored, mode 0600), silent refresh. Reference: gophertunnel `minecraft/auth`, go-xsapi.
- Xbox Live user token and XSTS for `rp://api.minecraftservices.com/`, then `login_with_xbox`.
- Realms: `pc.realms.minecraft.net` (`sid` cookie `token:<access>:<uuid>`, `GET /worlds/v1/<id>/join/pc`),
  retrying on 503 while a Realm starts.
- Endpoints, headers and bodies in detail: `crates/auth/README.md`.

## Configuration

`mcbridge.json` in the working directory (path overridable with `--config`):

```json
{
  "log": "mcbridge.log",
  "proxies": [
    { "name": "main", "listen": "127.0.0.1:25565",
      "upstream": { "address": "play.example.net:25565" }, "online_mode": true }
  ]
}
```

`upstream` is `{"address": "host[:port]"}` (SRV records are followed) or `{"realm_id": <id>}` (ids from
`mcbridge realms`). `listen` defaults to `127.0.0.1:25565`. A listener on a non-loopback address must set
`online_mode: true` and `allow_identities` (profile UUIDs) so only the configured accounts can use the
proxy's upstream identity; `--insecure-listen` overrides that.

Additional per-proxy fields: `account` (a named sign-in; its tokens live in `<auth_dir>/<account>/`, so
two people playing at once use two proxies with two accounts), `offline` (offline login for offline-mode
test servers). Configs written before mcbridge was Java-only may still carry `"edition": "java"` in a
proxy entry; it is accepted and ignored. Top level: `auth_dir` (default `.auth`), `socket` (default `mcbridge.sock`),
`structures_dir` (default `structures`, created when the first structure is saved). Relative paths are
resolved against the config file's directory.

Subcommands: `serve` (default, proxies plus MCP on the socket), `connect` (stdio relay to a running
`serve`), `auth [--account NAME]` (interactive device-code login), `realms [--account NAME]` (list
reachable Realms), `ping <host[:port]>` (status query).

## Dependency policy

Hand-rolled: MCP/JSON-RPC, HTTP/1.1 client, the game protocol, NBT, JSON config.

Allowed crates: `tokio`, `serde`, `serde_json`, `log`; TLS: `rustls`, `tokio-rustls`, `webpki-roots`;
RustCrypto: `aes`, `sha1`, `sha2`, `hmac`, `hkdf`, `rsa`, `rand_core`; `x25519-dalek` (the 26.4 key
exchange); encoding: `flate2` (rust backend), `uuid`. Anything else needs a one-line justification in this
section.

## Testing strategy

- Unit tests in every crate; protocol codecs round-trip against byte fixtures captured from documentation and
  from the Go reference where available.
- Live tests (`live_*` in `crates/java`, `#[ignore]`d, run with `MCBRIDGE_JAVA=127.0.0.1:25570`) run
  against the offline-mode server from `test/compose.yml` (`itzg/minecraft-server:java25` on 25570). They
  exercise the dialer directly, and the listener by chaining our own dialer -> proxy -> server.
- Real clients and real Realms can only be verified by Joe. `docs/VERIFY.md` is the checklist.
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` must pass.

## Reference material

- gophertunnel v1.63.0 and go-xsapi (MIT), for the Microsoft Live sign-in: in the Go module cache under
  `~/go/pkg/mod/github.com/`. Read for behaviour; port, do not paste. Credit in README.
- Java protocol: https://minecraft.wiki/w/Java_Edition_protocol and sub-pages (wiki.vg merged there).
- Realms API: https://minecraft.wiki/w/Realms_API.
