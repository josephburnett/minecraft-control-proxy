# mcbridge

A Minecraft: Java Edition proxy that is also an MCP server. You play normally through it; Claude observes
the same packet stream and acts as you: runs command sequences, builds large structures with the fewest
`/fill` commands, saves and pastes structures, teleports, and reads the world from the chunks the server sends.

- Any server by address, with optional session-server verification of the connecting player.
- Rust, with the protocol, MCP and HTTP hand-rolled.

Design: [docs/DESIGN.md](docs/DESIGN.md). Manual checks that need real clients: [docs/VERIFY.md](docs/VERIFY.md).

## How it works

The proxy terminates the login on both legs with its own account and then relays every packet raw and
immediately. Observation decodes copies of a watched set of packets into a shared model (position, inventory,
players, entities, chat, command output, block world). Actions inject packets shaped exactly like the real
client's: commands go out as `chat_command`, the packet the client itself sends. There is no flush timer, no
keep-alive loop and no synthesized movement.

## Build

Rust 1.99 or newer (`rustup` installs it).

```
cargo build --release
```

## Set up

1. Copy `mcbridge.example.json` to `mcbridge.json` and edit it. Each proxy has a name, a listen address
   and an upstream `address`. Add `"account": "<name>"` to a proxy to give it its own sign-in (two people
   playing at once need two proxies and two accounts). A listener on another address than loopback needs
   `online_mode: true` and `allow_identities` with the UUIDs allowed to use it.
2. Sign in once (and once per named account). The command prints a URL and a code:
   ```
   target/release/mcbridge auth
   target/release/mcbridge auth --account kid
   ```
   Tokens are cached under `.auth/` (mode 0600, gitignored). `make run` does the first of these for you.
3. Start the proxy with `make run` (it builds, signs in if needed and runs `mcbridge serve` in the
   foreground). It keeps running on its own; Claude Code sessions attach to it and detach without
   disturbing the game. `.mcp.json` is already set up for that: it starts `mcbridge connect`, a relay
   between Claude Code and the running proxy's MCP socket (`mcbridge.sock`). Start Claude Code in this
   directory and run the `status` tool. Several sessions can attach at once; they all act as the same
   player.

The Makefile also has `make build`, `make test`, `make lint`, `make clean` and `make add-version V=<release>`
(bundles a new Java release's data; see `crates/java/data/README.md`).

`make script NAME=<name>` runs one of the scripts in `examples/` against the running proxy, with no AI
involved: `control_room` builds a control room whose levers switch world features such as the mob guard (hostile mobs die near anyone wearing a diamond helmet), `house` builds a house,
`hotel` builds a three-storey hotel with a lift, a roof restaurant and a pool,
`cat_machine` builds a basement machine that turns every mob in the house yard into a cat,
`bunker` builds a test range in the Badlands: an observation bunker with one FIRE lever, a control room of setup levers, a rocket you can ride and a volcano that buries a village,
`mall` builds a shopping mall around a garden, with a workshop whose stock a lever refills,
`stadium` builds a battle arena that shuts its gates and summons a wave of mobs at a chosen level,
`railway` builds an elevated minecart railway whose stations hand out and collect carts by themselves. They call the same
tools over the proxy's socket (`examples/mcs.py` is the small client) and share `examples/kit.py`, so they are a starting point for your own:
`examples/README.md` lists what each one owns in the world and how to add one, and `make check-scripts` builds them all offline to check them.

Connect the game: add a server with the listen address. Supported releases are listed in
`crates/java/data/README.md`. A client newer than all of them can still play through the proxy (it logs in
  with the newest release's login and is relayed without being read), but Claude's tools are off for that
  session and `status` says so (`unsupported_version`) until the release is added with
  `make add-version V=<release>`. Older clients are refused with the list of supported releases.

Diagnostics: `mcbridge ping <host[:port]>`, `--log-level debug`. Logs go to the file named in the config, never to stdout.

## MCP tools

`status`, `run_commands`, `build`, `blocks`, `teleport`, `players`, `entities`,
`inventory`, `chat`, `events`, `structure_save`, `structure_list`, `structure_paste`. Pass `target`
only when several proxies run.

**Structures** are Sponge Schematic files (`.schem`, the format WorldEdit and most schematic sites
use) in `structures/` beside the config (`structures_dir` to move it).
`structure_save` copies a box of loaded blocks into one, `structure_paste` puts one back anywhere, rotated
or mirrored, and `structure_list` shows what is there. A `.schem` downloaded from the web works once it is
copied into the directory. Saving a site before building on it gives an undo: paste it back with
`skip_air: false`. Chest contents, sign text and entities in a file are not pasted.

`build` and `structure_paste` keep their "Successfully filled" lines out of the player's chat
(`run_commands` does with `quiet: true`); the output still comes back to Claude.

## Develop

```
cargo test --workspace                                   # unit and loopback tests
cargo clippy --workspace --all-targets -- -D warnings
docker compose -f test/compose.yml up -d                 # offline server, 26.3 on 127.0.0.1:25570
MCBRIDGE_JAVA=127.0.0.1:25570 cargo test -p mcbridge-java live_ -- --ignored
```

The test server runs the release in `MCBRIDGE_JAVA_VERSION` (default 26.3), with a world per release in
`test/data/java-<version>`. The live tests' bot declares the protocol in `MCBRIDGE_JAVA_PROTOCOL` (default
777), which must match:

```
MCBRIDGE_JAVA_VERSION=26.4.1 docker compose -f test/compose.yml up -d
MCBRIDGE_JAVA=127.0.0.1:25570 MCBRIDGE_JAVA_PROTOCOL=779 cargo test -p mcbridge-java live_ -- --ignored
```

`live_observe_direct` is worth running against a world with normal terrain too (the compose world is flat,
and flat chunks do not exercise every chunk layout). The proxy against an online-mode server, signed in as
the cached account and read-only, is `online_tests::online_upstream` (`docs/JAVA-LOGIN-779.md`, "Reproducing").

Supported Java releases and their data: `crates/java/data/README.md`.

Crates: `core` (`mccore`, model and tools), `mcp`, `http`, `auth`, `java` (the protocol and proxy),
`mcbridge` (binary), `gendata` (regenerates the bundled block, registry, packet-id and translation data).

## Credits

Protocol behaviour was ported with reference to the
[Minecraft Wiki](https://minecraft.wiki/w/Java_Edition_protocol); the Microsoft sign-in with reference to
[gophertunnel](https://github.com/Sandertv/gophertunnel) and go-xsapi (MIT). Bundled data comes from the
server's data generator (provenance in `crates/java/data/README.md`).
