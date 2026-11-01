# mcbridge

A Minecraft proxy that is also an MCP server. You play normally through it; Claude observes the same stream
and acts as you: runs command sequences, builds large structures, teleports, reads the world.

Supports Bedrock Edition (Realms over RakNet, or any server) and Java Edition (Realms or any server).
Written in Rust with minimal dependencies. See [docs/DESIGN.md](docs/DESIGN.md).

## Status

Under construction. The design is final; the crates are being implemented.

## Build

```
cargo build --release
```

## Configure

Create `mcbridge.json` (see `docs/DESIGN.md` for all fields):

```json
{
  "log": "mcbridge.log",
  "proxies": [
    { "name": "realm", "edition": "bedrock", "listen": "127.0.0.1:19132",
      "upstream": { "realm_invite_file": ".realm-invite" } }
  ]
}
```

Sign in once per edition (device-code flow, prints a URL and code):

```
target/release/mcbridge auth bedrock
```

`.mcp.json` starts `mcbridge serve` for Claude Code. Point your game client at the listen address.

## Credits

Protocol behaviour was ported with reference to [gophertunnel](https://github.com/Sandertv/gophertunnel) and
[go-raknet](https://github.com/Sandertv/go-raknet) (MIT), Mojang's
[Bedrock protocol docs](https://mojang.github.io/bedrock-protocol-docs/latest/) and the
[Minecraft Wiki](https://minecraft.wiki/w/Java_Edition_protocol).
