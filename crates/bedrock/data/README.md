# Bundled Bedrock data

## blocks.json

The vanilla block list that `chunk::BlockRegistry` uses to resolve hashed block runtime ids.

- Source: Mojang `bedrock-samples`, tag `v1.26.60.5` (release 1.26.60, commit
  `15701fa9c13923f12662984c32c124327e40e3d3`, 2026-10-28), file
  `metadata/vanilladata_modules/mojang-blocks.json`
  (<https://raw.githubusercontent.com/Mojang/bedrock-samples/v1.26.60.5/metadata/vanilladata_modules/mojang-blocks.json>,
  sha256 `1e693c37f0d024ff9d9298e80b108d3809d8144ec4116a36212caf8b63eae2e4`).
  The `bedrock-samples` content is published by Mojang under its own license terms; only block names,
  property names and property values are taken.
- Generated 2026-11-01 with the `gendata` tool (`crates/gendata`):

  ```sh
  cargo run -p mcbridge-gendata -- bedrock mojang-blocks.json v1.26.60.5 crates/bedrock/data/blocks.json
  ```

- Contents: `properties` maps each state property to its type (`bool`, `int`, `string`) and values;
  `blocks` lists 1466 block names with their property names. The file stores no permutations.

### How it is used

At first use `chunk.rs` enumerates the cartesian product of property values for every block (24,058 states)
and hashes each one. The table is built once and shared by all sessions.

`mojang-blocks.json` gives one value list per property, covering every value any block uses. For example,
`age` lists 0..=15 for every block that has it. So the product is a **superset** of the real states. The
extra states never show up on the wire, so they do no harm for lookups. A test checks that the hashes have
no collisions.

### Hash

The runtime id is FNV-1a 32 (offset `0x811c9dc5`, prime `0x01000193`, xor then multiply) of the fixed-width
little-endian NBT encoding of the unnamed root compound `{name: String, states: Compound}`, with the
`states` keys sorted and no `version`. Bool properties are `Byte`, int properties are `Int`, string
properties are `String`. `minecraft:unknown` is `0xFFFFFFFE`.

The reference is CloudburstMC-style code (Alemiz112's gist
<https://gist.github.com/Alemiz112/504d0f79feac7ef57eda174b668dd345>). Hashes checked against block runtime
ids seen in captured BDS traffic (via GitHub code search):

| state | hash |
|---|---|
| `minecraft:air` | 3690217760 |
| `minecraft:stone` | 2150698529 |
| `minecraft:water[liquid_depth=0]` | 1211861802 |
| `minecraft:wheat[growth=7]` | 1670228562 |
| `minecraft:oak_stairs[minecraft:corner=none,upside_down_bit=false,weirdo_direction=0]` | 4172483059 |
| `minecraft:oak_log[pillar_axis=y]` | 825916963 |

The oak_log hash also appears as the `blockStateHash` in AllayMC/BedrockData.

### Updating

Download `mojang-blocks.json` from the `bedrock-samples` tag that matches the new release, rerun the
generator, and update the tag, commit and checksum above.
