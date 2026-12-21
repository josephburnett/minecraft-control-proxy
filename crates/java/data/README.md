# Generated data for the bundled Java Edition versions

One directory per supported release; the proxy picks one per session from the protocol the game
client declares in its handshake (`src/version.rs`).

| Directory | Version | Protocol | Blocks / states | Items | Entity types | Data components | Packets | Lang keys |
|---|---|---|---|---|---|---|---|---|
| `26.3/` | 26.3 | 777 | 1286 / 35723 | 1658 | 161 | 122 | 260 | 4036 |
| `26.4.1/` | 26.4.1 | 779 | 1311 / 37840 | 1686 | 163 | 123 | 264 | 4082 |

Files in each directory:

| File | Content |
|---|---|
| `packets.txt` | `protocol <n>`, `data_version <n>` (the jar's `world_version`, written as `DataVersion` into saved structures), then `<state> <direction> <id> <name>` per packet (`play clientbound 124 minecraft:system_chat`), from `packets.json`. Ids are dense per state and direction. |
| `blocks.txt` | One line per block: `name base_id default_id prop=v1,v2 ...`. Properties are sorted by name (Minecraft's `StateDefinition` order); state id = `base_id` + index over the cartesian product of the values, last property varying fastest. |
| `items.txt` | `minecraft:item` names; line number (0-based) = protocol id. |
| `entity_types.txt` | `minecraft:entity_type` names; line number = protocol id. |
| `data_components.txt` | `minecraft:data_component_type` names; line number = protocol id. |
| `lang_en_us.txt` | `key<TAB>value` from `en_us.json`, filtered to chat, commands, deaths, disconnects and block/item/entity names. `\\`, `\n`, `\t` are escaped. |

From all directories together the generator also writes:

| File | Content |
|---|---|
| `../src/packet_ids.rs` | Internal packet ids and names per state and direction: the union of every version's packets. They equal the oldest version's wire ids; packets added later are appended (doc comments say which versions lack a packet). |
| `../src/supported.rs` | One `static Version` per directory (`include_str!` of its files) and `ALL`, oldest first. |

All files are written by `cargo run -p mcbridge-gendata -- java` (crate `crates/gendata`). It checks
every block's computed state ids against the explicit `states` array in `blocks.json`, that registry
and packet ids are dense, and that no two versions share a protocol, and fails otherwise.

## Provenance

### 26.3

- `version.json` in the jar: `protocol_version` 777, `world_version` 5023, build time
  2026-09-15T11:20:48+00:00.
- Server jar: https://piston-data.mojang.com/v1/objects/33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c/server.jar,
  SHA-1 `33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c` (from the 26.3 entry of
  `version_manifest_v2.json`).
- Generated: 2026-11-01, with Java 25 (`eclipse-temurin:25`; 26.3 requires Java 25). Regenerated
  into `26.3/` on 2026-12-20 with byte-identical output.
- Inputs: `generated/reports/blocks.json`, `registries.json` and `packets.json` from the data
  generator, and `assets/minecraft/lang/en_us.json` and `version.json` from the inner jar
  (`META-INF/versions/26.3/server-26.3.jar`).

### 26.4.1

- `version.json` in the jar: `protocol_version` 779, `world_version` 5141, build time
  2026-12-17T14:34:37+00:00.
- Server jar: https://piston-data.mojang.com/v1/objects/20079a472e74225dc17f924ae69eb7710b372f58/server.jar,
  SHA-1 `20079a472e74225dc17f924ae69eb7710b372f58` (from the 26.4.1 version JSON,
  https://piston-meta.mojang.com/v1/packages/2e78ccd27d8b41f8450ba452a9d47689ee544578/26.4.1.json,
  listed in `version_manifest_v2.json`).
- Generated: 2026-12-20, with Java 25 (`itzg/minecraft-server:java25` run with
  `--entrypoint java`).
- Inputs: as for 26.3, from `META-INF/versions/26.4.1/server-26.4.1.jar`.

## Regenerating, or adding a version

One command does all of it (needs Docker and network access):

```sh
make add-version V=26.5
```

`gendata add-version` (`crates/gendata/src/add_version.rs`) looks the release up in
`version_manifest_v2.json`, checks the version JSON's SHA-1 against the manifest, downloads the
server jar into `target/mc-versions/<version>/` and checks its SHA-1 against the version JSON
(a verified jar and its reports there are reused), runs the data generator below in Docker, reads
`version.json` and `en_us.json` out of the inner jar, writes `<version>/`, regenerates and rustfmts
`packet_ids.rs` and `supported.rs`, and adds the version's row and provenance to this file (an
existing provenance section is left as written). It ends with a report of the packets added,
removed and renamed per state and direction against the newest version bundled before, flagging
those the proxy's code names (they need a code change). Running it for a bundled version
reproduces the committed files byte for byte (checked for 26.3 and 26.4.1 on 2026-12-20).

The manual recipe it automates: get the server jar URL from the version's entry in
https://piston-meta.mojang.com/mc/game/version_manifest_v2.json (its `url` is a version JSON whose
`downloads.server` has the jar's URL and SHA-1). The data generator needs Java 25; a local Java 21 is
too old.

```sh
mkdir jar && cd jar
curl -o server.jar <server url>
sha1sum server.jar   # compare with downloads.server.sha1
docker run --rm -u $(id -u):$(id -g) -v "$PWD":/work -w /work --entrypoint java \
  itzg/minecraft-server:java25 -DbundlerMainClass=net.minecraft.data.Main -jar server.jar --reports
unzip -o server.jar 'META-INF/versions/*'
unzip -o META-INF/versions/*/server-*.jar assets/minecraft/lang/en_us.json version.json
cargo run -p mcbridge-gendata -- java generated/reports version.json \
  assets/minecraft/lang/en_us.json <path to crates/java>
rustfmt --edition 2024 <path to crates/java>/src/packet_ids.rs <path to crates/java>/src/supported.rs
```

A new version also needs: its data directory committed, a code change for any packet the report
flags, and a check of the packet layouts the observer decodes, since
only ids and registries are data-driven. `live_observe_direct` in `src/live_tests.rs` logs a test bot
straight into an offline server of that version (`MCBRIDGE_JAVA_PROTOCOL=<n>`), feeds every watched
packet to the observer and lists the ones that fail to decode (`MCBRIDGE_JAVA_DUMP=<dir>` saves them).
Layouts that differ by version branch on `Version::since(<protocol>)` in `src/packets/`.
