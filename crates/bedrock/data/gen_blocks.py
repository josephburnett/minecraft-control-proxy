#!/usr/bin/env python3
"""Generate blocks.json (compact vanilla block-state list) from Mojang's mojang-blocks.json.

Usage: python3 -I gen_blocks.py <mojang-blocks.json> <tag> <out blocks.json>

Output shape (one block per line for readable diffs):
  {"source": ..., "properties": {"<prop>": ["bool"|"int"|"string", [values...]]},
   "blocks": [["minecraft:name", ["<prop>", ...]], ...]}

mojang-blocks.json lists, for each property, the union of values used by any block; the Rust
side enumerates the cartesian product per block, so the table is a superset of real states.
"""
import json
import sys


def main():
    src, tag, out = sys.argv[1], sys.argv[2], sys.argv[3]
    with open(src) as f:
        d = json.load(f)
    props = {}
    for p in d["block_properties"]:
        t = p["type"]
        if t not in ("bool", "int", "string"):
            raise SystemExit(f"unknown property type {t} for {p['name']}")
        props[p["name"]] = [t, [v["value"] for v in p["values"]]]
    blocks = []
    used = set()
    for it in sorted(d["data_items"], key=lambda i: i["name"]):
        names = [p["name"] for p in it["properties"]]
        for n in names:
            if n not in props:
                raise SystemExit(f"{it['name']}: undefined property {n}")
            used.add(n)
        blocks.append([it["name"], names])
    props = {k: props[k] for k in sorted(used)}
    with open(out, "w") as f:
        f.write('{"source":%s,\n"properties":{\n' % json.dumps(f"Mojang/bedrock-samples {tag} metadata/vanilladata_modules/mojang-blocks.json"))
        f.write(",\n".join(json.dumps(k) + ":" + json.dumps(v, separators=(",", ":")) for k, v in props.items()))
        f.write("},\n\"blocks\":[\n")
        f.write(",\n".join(json.dumps(b, separators=(",", ":")) for b in blocks))
        f.write("]}\n")


if __name__ == "__main__":
    main()
