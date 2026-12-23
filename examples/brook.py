"""Turn the stream that pooled in front of the timber house into a brook that runs to the sea.

The stream came down the hill along x=597 and spread over the flat yard. This digs a one-block
trench east from it, stepping down one level every seven blocks (flowing water travels seven
blocks on the level, then needs a drop), and ends in a short sea-level canal joined to the
inlet. Banks and bed are filled in wherever the ground would let water out.

    make script NAME=brook            dig it (again)
    make script NAME=brook ARGS=dry   print the plan only

It reads the ground block by block (the proxy's `blocks` tool) to decide where a bed or a bank is needed.
"""
import sys

import kit

# Trench cells in order, from the stream to the inlet.
path = [(x, 334) for x in range(598, 613)] + [(612, z) for z in range(333, 329, -1)] + [(x, 330) for x in range(613, 623)]
canal = [(x, 330) for x in range(623, 627)]  # still water at sea level
TOP = 65  # water level of the first stretch
SEA = 62
DAM = (597, 66, 333)  # closes the stream's old way north into the yard
solid_cache = {}


def block(x, y, z):
    if (x, y, z) not in solid_cache:
        solid_cache[(x, y, z)] = kit.mc().call("blocks", {"query": "at", "pos": {"x": x, "y": y, "z": z}}).get("block", "minecraft:air")
    return solid_cache[(x, y, z)]


def solid(x, y, z):
    b = block(x, y, z).replace("minecraft:", "").split("[")[0]
    return b not in ("air", "cave_air", "water", "short_grass", "tall_grass", "fern", "snow") and "flower" not in b and not b.endswith(("_sapling", "dandelion", "poppy", "tulip", "daisy", "bluet", "cornflower", "allium", "orchid"))


def commands():
    """The trench's cells with their water levels, and the commands that dig it."""
    cells = []  # (x, z, water level y)
    for i, (x, z) in enumerate(path):
        cells.append((x, z, max(SEA, TOP - i // 7)))
    assert cells[-1][2] == SEA, cells[-1]
    cells += [(x, z, SEA) for x, z in canal]
    occupied = {(x, z) for x, z, _ in cells} | {(597, 334)}
    cmds = []
    for i, (x, z, w) in enumerate(cells):
        # open the trench from the water level up to the surface
        cmds.append(f"fill {x} {w} {z} {x} 67 {z} air")
        # a bed, except where the water steps down into the next stretch
        if not solid(x, w - 1, z):
            cmds.append(f"setblock {x} {w - 1} {z} gravel")
        # banks, also one level up where the water arrives from the stretch above
        arrives = i > 0 and cells[i - 1][2] > w
        for dx, dz in ((1, 0), (-1, 0), (0, 1), (0, -1)):
            n = (x + dx, z + dz)
            for y in (w, w + 1) if arrives else (w,):
                open_sea = (x, z) in canal and "water" in block(n[0], y, n[1])
                if n not in occupied and not open_sea and not solid(n[0], y, n[1]):
                    cmds.append(f"setblock {n[0]} {y} {n[1]} coarse_dirt")
    for x, z in canal:
        cmds.append(f"setblock {x} {SEA} {z} water")
    cmds.append(f"setblock {DAM[0]} {DAM[1]} {DAM[2]} mossy_cobblestone")
    cmds.append(f"setblock {DAM[0]} {DAM[1] - 1} {DAM[2] - 1} mossy_cobblestone")  # the old fall into the yard
    return cells, cmds


if __name__ == "__main__":
    cells, cmds = commands()
    print(len(cells), "cells,", len(cmds), "commands; levels", [c[2] for c in cells])
    if len(sys.argv) > 1:
        print("\n".join(c for c in cmds if not c.startswith("fill")))
    else:
        kit.run(cmds, timeout=600)
