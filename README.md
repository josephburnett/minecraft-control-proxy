# mcbridge

A Minecraft proxy that is also an MCP server. You play normally through it; Claude observes the same packet
stream and acts as you: runs command sequences, builds large structures with the fewest `/fill` commands,
teleports, and reads the world from the chunks the server sends.

- **Bedrock Edition** over NetherNet (the only transport since 26.60): Realms by invite code, dedicated
  servers by address, and a listener your Switch, phone or PC finds under LAN games.
- **Java Edition**: Realms by id or any server by address, with optional session-server verification of
  the connecting player.
- Rust, hand-rolled protocols, one dependency exception (webrtc-rs for the WebRTC layer NetherNet needs).

Design: [docs/DESIGN.md](docs/DESIGN.md). Manual checks that need real clients: [docs/VERIFY.md](docs/VERIFY.md).

## How it works

The proxy terminates the login on both legs with its own account and then relays every packet raw and
immediately. Observation decodes copies of a watched set of packets into a shared model (position, inventory,
players, entities, chat, command output, block world). Actions inject packets shaped exactly like the real
client's, learned from the client's own traffic where possible: `CommandRequest` / `chat_command` for
commands, the client's block-placement sequence for `place_blocks`. There is no flush timer, no keep-alive
loop and no synthesized movement.

## Build

Rust 1.99 or newer (`rustup` installs it).

```
cargo build --release
```

## Set up

1. Copy `mcbridge.example.json` to `mcbridge.json` and edit it. Each proxy has an edition, a listen address
   and an upstream (`realm_invite_file` / `realm_invite` / `address` for Bedrock, `realm_id` / `address` for
   Java). Bedrock listeners bind the LAN so other devices can find them, which requires `allow_identities`
   with your XUID. Add `"account": "<name>"` to a proxy to give it its own sign-in (two devices playing at
   once need two proxies and two accounts).
2. Sign in once per edition (and per named account). The command prints a URL and a code:
   ```
   target/release/mcbridge auth bedrock
   target/release/mcbridge auth java
   target/release/mcbridge auth bedrock --account kid
   ```
   Tokens are cached under `.auth/` (mode 0600, gitignored).
3. For a Bedrock Realm, put the invite code in `.realm-invite`. `target/release/mcbridge realms bedrock`
   lists the Realms the account can see; `realms java` prints the ids Java proxies use.
4. Start the proxy with `make run` (it builds, signs in if needed and runs `mcbridge serve` in the
   foreground). It keeps running on its own; Claude Code sessions attach to it and detach without
   disturbing the game. `.mcp.json` is already set up for that: it starts `mcbridge connect`, a relay
   between Claude Code and the running proxy's MCP socket (`mcbridge.sock`). Start Claude Code in this
   directory and run the `status` tool. Several sessions can attach at once; they all act as the same
   player.

The Makefile also has `make build`, `make test`, `make lint`, `make clean` and `make add-version V=<release>`
(bundles a new Java release's data; see `crates/java/data/README.md`).

`make script NAME=<name>` runs one of the scripts in `examples/` against the running proxy, with no AI
involved: `mob_torch` sets hostile mobs near the player on fire, `house` builds a house. They call the same
tools over the proxy's socket (`examples/mcs.py` is the small client), so they are a starting point for your own.

Connect the game:

- **Switch / phone / Xbox (Bedrock):** on the same Wi-Fi, the proxy appears under Friends or LAN games.
- **Windows (Bedrock):** LAN games, or Add Server with this machine's address and the listen port.
- **Java:** add a server with the Java listen address. Supported releases are listed in
  `crates/java/data/README.md`. A client newer than all of them can still play through the proxy (it logs in
  with the newest release's login and is relayed without being read), but Claude's tools are off for that
  session and `status` says so (`unsupported_version`) until the release is added with
  `make add-version V=<release>`. Older clients are refused with the list of supported releases.

Diagnostics: `mcbridge ping bedrock <host:port>`, `mcbridge ping java <host[:port]>`,
`--log-level debug`. Logs go to the file named in the config, never to stdout.

## MCP tools

`status`, `run_commands`, `build`, `place_blocks`, `blocks`, `teleport`, `players`, `entities`,
`inventory`, `chat`, `events`, `structure_save`, `structure_list`, `structure_paste`. Pass `target`
only when several proxies run.

**Structures** (Java) are Sponge Schematic files (`.schem`, the format WorldEdit and most schematic sites
use) in `structures/` beside the config (`structures_dir` to move it).
`structure_save` copies a box of loaded blocks into one, `structure_paste` puts one back anywhere, rotated
or mirrored, and `structure_list` shows what is there. A `.schem` downloaded from the web works once it is
copied into the directory. Saving a site before building on it gives an undo: paste it back with
`skip_air: false`. Chest contents, sign text and entities in a file are not pasted.

`build` and `structure_paste` keep their "Successfully filled" lines out of the player's chat on Java
(`run_commands` does with `quiet: true`); the output still comes back to Claude.

## Develop

```
cargo test --workspace                                   # unit and loopback tests
cargo clippy --workspace --all-targets -- -D warnings
docker compose -f test/compose.yml up -d                 # offline Bedrock (NetherNet, 19140) and Java 26.3 (25570)
MCBRIDGE_BDS=127.0.0.1:19140  cargo test -p mcbridge-bedrock   --test bds     -- --ignored --test-threads 1
MCBRIDGE_BDS=127.0.0.1:19140  cargo test -p mcbridge-nethernet --test interop -- --ignored
MCBRIDGE_JAVA=127.0.0.1:25570 cargo test -p mcbridge-java live_ -- --ignored
```

The Java test server runs the release in `MCBRIDGE_JAVA_VERSION` (default 26.3), with a world per release in
`test/data/java-<version>`. The live tests' bot declares the protocol in `MCBRIDGE_JAVA_PROTOCOL` (default
777), which must match:

```
MCBRIDGE_JAVA_VERSION=26.4.1 docker compose -f test/compose.yml up -d java
MCBRIDGE_JAVA=127.0.0.1:25570 MCBRIDGE_JAVA_PROTOCOL=779 cargo test -p mcbridge-java live_ -- --ignored
```

`live_observe_direct` is worth running against a world with normal terrain too (the compose world is flat,
and flat chunks do not exercise every chunk layout). The proxy against an online-mode server, signed in as
the cached Java account and read-only, is `online_tests::online_upstream` (`docs/JAVA-LOGIN-779.md`, "Reproducing").

Supported Java releases and their data: `crates/java/data/README.md`.

The Bedrock test server uses host networking and owns UDP 7551 (LAN discovery). Stop it before testing with
a real Bedrock client on this machine: `docker compose -f test/compose.yml stop bedrock`.

Crates: `core` (`mccore`, shared model and tools), `mcp`, `http`, `auth`, `nethernet`, `bedrock`, `java`,
`mcbridge` (binary), `gendata` (regenerates the bundled block, registry, packet-id and translation data).

## Credits

Protocol behaviour was ported with reference to [gophertunnel](https://github.com/Sandertv/gophertunnel),
[go-nethernet](https://github.com/df-mc/go-nethernet), go-xsapi and go-playfab (MIT), Mojang's
[Bedrock protocol docs](https://mojang.github.io/bedrock-protocol-docs/latest/) and the
[Minecraft Wiki](https://minecraft.wiki/w/Java_Edition_protocol). The WebRTC layer is
[webrtc-rs](https://github.com/webrtc-rs/webrtc). Bundled data comes from Mojang's `bedrock-samples` and
the Java server's data generator (provenance in each `data/README.md`).
