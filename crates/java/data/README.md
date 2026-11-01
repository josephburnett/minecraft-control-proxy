# Generated data for Java Edition 26.3 (protocol 777)

| File | Content |
|---|---|
| `blocks.txt` | One line per block: `name base_id default_id prop=v1,v2 ...`. Properties are sorted by name (Minecraft's `StateDefinition` order); state id = `base_id` + index over the cartesian product of the values, last property varying fastest. 1286 blocks, 35723 states. |
| `items.txt` | `minecraft:item` names; line number (0-based) = protocol id. 1658 items. |
| `entity_types.txt` | `minecraft:entity_type` names; line number = protocol id. 161 types. |
| `data_components.txt` | `minecraft:data_component_type` names; line number = protocol id. 122 types. |
| `lang_en_us.txt` | `key<TAB>value` from `en_us.json`, filtered to chat, commands, deaths, disconnects and block/item/entity names (4036 keys). `\\`, `\n`, `\t` are escaped. |
| `../src/packet_ids.rs` | Packet id constants and names per state and direction. |

All files are written by `cargo run -p mcbridge-gendata -- java` (crate `crates/gendata`). It checks every block's computed state ids against the
explicit `states` array in `blocks.json` and that registry ids are dense, and fails otherwise.

## Provenance

- Version: 26.3 (`version.json` in the jar: `protocol_version` 777, `world_version` 5023,
  build time 2026-09-15T11:20:48+00:00).
- Server jar: https://piston-data.mojang.com/v1/objects/33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c/server.jar,
  SHA-1 `33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c` (from the 26.3 entry of
  `version_manifest_v2.json`).
- Generated: 2026-11-01, with Java 25 (`eclipse-temurin:25`; 26.3 requires Java 25).
- Inputs: `generated/reports/blocks.json`, `registries.json` and `packets.json` from the data
  generator, and `assets/minecraft/lang/en_us.json` from the inner jar
  (`META-INF/versions/26.3/server-26.3.jar`).

## Regenerating

```sh
mkdir jar && cd jar
curl -o server.jar <server url from the version manifest>
docker run --rm -u $(id -u):$(id -g) -v "$PWD":/work -w /work eclipse-temurin:25 \
  java -DbundlerMainClass=net.minecraft.data.Main -jar server.jar --reports
unzip -o server.jar 'META-INF/versions/*'
unzip -o META-INF/versions/*/server-*.jar assets/minecraft/lang/en_us.json
cargo run -p mcbridge-gendata -- java generated/reports <path to crates/java> assets/minecraft/lang/en_us.json
cargo fmt -p mcbridge-java   # normalizes the generated src/packet_ids.rs
```
