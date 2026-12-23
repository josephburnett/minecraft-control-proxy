#!/usr/bin/env python3
"""Build the East Shore Hotel: three storeys, six rooms a floor, a lobby with a lift, a roof restaurant and a pool.

    make script NAME=hotel              build it (again)
    make script NAME=hotel ARGS=--dry   count the commands without running them
    make script NAME=hotel ARGS=lift    rebuild only that part (parts: see PARTS at the end)

It stands across a street from East Shore station's stairs, with the pool terrace on the
far side, toward the sea. Along its length it is: stairs, two room bays, the lobby bay,
one room bay, stairs; a corridor runs down the middle with rooms on both sides.

The lift is a booth in the middle bay on every floor and the roof: jump in it to go up a
floor, sneak to go down one (let go and sneak again for the next). Seventeen command blocks under the lobby floor move whoever does that.
Every 30 seconds, open doors with nobody near them close. Beside every room door is a blank "Guest:" sign; a guest checks in by writing their name on it.
"""
import sys

from mcs import MC

X0, Z0, G = 742, 330, 71  # north-west corner of the outer wall, and the ground-floor block
X1, Z1, TOP = X0 + 41, Z0 + 18, G + 15
ROOMS, STAIRS, LOBBY = (6, 13, 30), (1, 37), (20, 28)  # first interior x of each bay, from X0
WALLS = (5, 12, 19, 29, 36)
LIFT = (X0 + 24, Z0 + 12)
c = []


def floor(k):
    return G + 5 * k


def fill(x1, y1, z1, x2, y2, z2, block):
    c.append(f"fill {X0+x1} {y1} {Z0+z1} {X0+x2} {y2} {Z0+z2} {block}")


def put(x, y, z, block):
    c.append(f"setblock {X0+x} {y} {Z0+z} {block}")


def sign(x, y, z, facing, *lines, glow=False):
    text = ",".join('"%s"' % t for t in (list(lines) + ["", "", "", ""])[:4])
    put(x, y, z, "spruce_wall_sign[facing=%s]{front_text:{%smessages:[%s]}}" % (facing, "has_glowing_text:1b," if glow else "", text))


DOORS = []  # every door built: (x, y, z, kind, facing, hinge), for the door closer


def door(x, y, z, facing, kind="spruce", hinge="left"):
    DOORS.append((x, y, z, kind, facing, hinge))
    put(x, y, z, f"{kind}_door[half=lower,facing={facing},hinge={hinge}]")
    put(x, y + 1, z, f"{kind}_door[half=upper,facing={facing},hinge={hinge}]")


def shell():
    c.append(f"fill {X0-2} {G+1} {Z0-1} {X1+2} {TOP+6} {Z1+1} air")
    c.append(f"fill {X0} {G-8} {Z0} {X1} {G-1} {Z1} stone_bricks replace #minecraft:replaceable")
    fill(0, G, 0, 41, TOP, 18, "smooth_sandstone hollow")
    for z in (7, 11):
        fill(1, G + 1, z, 40, TOP - 1, z, "white_concrete")
    for x in WALLS:
        fill(x, G + 1, 1, x, TOP - 1, 17, "white_concrete")
    fill(1, G, 1, 40, G, 17, "polished_andesite")
    fill(LOBBY[0], G, 1, LOBBY[1], G, 17, "quartz_block")
    for k in (1, 2):
        fill(1, floor(k), 1, 40, floor(k), 17, "spruce_planks")
    fill(0, TOP, 0, 41, TOP, 18, "smooth_stone")
    for x in (0,) + WALLS + (41,):  # pilasters on both long fronts
        for z in (0, 18):
            fill(x, G + 1, z, x, TOP, z, "quartz_pillar")


def openings():
    for k in range(3):
        f = floor(k)
        fill(1, f + 1, 8, 40, f + 4, 10, "air")  # the corridor
        for x in range(3, 40, 5):
            put(x, f + 4, 9, "lantern[hanging=true]")
        for z in (0, 18):  # windows: rooms, stair bays, corridor ends
            for a in ROOMS:
                fill(a + 1, f + 2, z, a + 4, f + 3, z, "glass")
            for a in STAIRS:
                fill(a + 1, f + 2, z, a + 2, f + 3, z, "glass")
        for x in (0, 41):
            fill(x, f + 2, 9, x, f + 3, 9, "glass")
        for a in STAIRS:  # the stair bays are open to the corridor on both sides
            fill(a, f + 1, 7, a + 3, f + 4, 7, "air")
            fill(a, f + 1, 11, a + 3, f + 4, 11, "air")
    a, b = LOBBY
    fill(a, G + 1, 1, b, G + 4, 17, "air")  # the lobby runs through the building
    fill(a, G + 5, 1, b, G + 9, 6, "air")  # and is two storeys high at the front
    fill(a, floor(1) + 1, 7, b, floor(1) + 4, 7, "air")
    fill(a, floor(1) + 1, 7, b, floor(1) + 1, 7, "glass_pane")  # a balcony rail over the lobby
    fill(a, floor(1) + 1, 11, b, floor(1) + 4, 17, "air")  # lounges on the upper floors
    fill(a, floor(2) + 1, 1, b, floor(2) + 4, 7, "air")
    fill(a, floor(2) + 1, 11, b, floor(2) + 4, 17, "air")
    for z in (0, 18):
        fill(a + 1, G + 1, z, a + 2, G + 3, z, "glass")
        fill(b - 2, G + 1, z, b - 1, G + 3, z, "glass")
        fill(a + 1, floor(1) + 1, z, b - 1, floor(1) + 3, z, "glass")
        fill(a + 1, floor(2) + 1, z, b - 1, floor(2) + 3, z, "glass")
        door(24, G + 1, z, "south" if z == 0 else "north", "dark_oak", "right" if z == 0 else "left")
        door(25, G + 1, z, "south" if z == 0 else "north", "dark_oak", "left" if z == 0 else "right")


def stairs():
    for a in STAIRS:
        for k in (0, 1, 2):
            f = floor(k)
            fill(a, f + 5, 3, a + 1, f + 5, 7, "air")  # the opening in the floor above
            for j in range(5):
                fill(a, f + 1 + j, 7 - j, a + 1, f + 1 + j, 7 - j, "spruce_stairs[facing=north]")
            fill(a + 2, f + 6, 3, a + 2, f + 6, 7, "spruce_fence")
        fill(a, floor(3) + 1, 8, a + 1, floor(3) + 1, 8, "spruce_fence")
        put(a + 2, G + 4, 14, "lantern[hanging=true]")
        for k in range(3):
            put(a + 2, floor(k) + 4, 2, "lantern[hanging=true]")


def rooms():
    carpets = ("red", "cyan", "lime")
    for k in range(3):
        f = floor(k)
        for n, a in enumerate(ROOMS):
            for north in (True, False):
                z = (lambda v: 6 - v) if north else (lambda v: 12 + v)
                number = "%d0%d" % (k + 1, n * 2 + (1 if north else 2))
                door(a + 1, f + 1, 7 if north else 11, "south" if north else "north")
                sign(a + 2, f + 2, 8 if north else 10, "south" if north else "north", "", "Room", number)
                # checking in: a guest right-clicks this sign and writes their name on it
                sign(a, f + 2, 8 if north else 10, "south" if north else "north", "Guest:")
                lo, hi = sorted((z(2), z(4)))
                fill(a + 1, f + 1, lo, a + 3, f + 1, hi, carpets[k] + "_carpet")
                for v in (3, 4):
                    put(a + 4, f + 1, z(v), "white_bed[part=foot,facing=east]")
                    put(a + 5, f + 1, z(v), "white_bed[part=head,facing=east]")
                put(a + 5, f + 1, z(1), "chest[facing=west]")
                put(a + 5, f + 1, z(5), "spruce_slab[type=top]")
                put(a + 5, f + 2, z(5), "lantern")
                put(a, f + 1, z(5), "spruce_slab[type=top]")
                put(a, f + 2, z(5), "potted_red_tulip")
                put(a, f + 1, z(4), "spruce_stairs[facing=%s]" % ("south" if north else "north"))
                put(a + 2, f + 4, z(3), "lantern[hanging=true]")


def lobby():
    a, b = LOBBY
    fill(24, G + 1, 1, 25, G + 1, 10, "red_carpet")
    # reception on the east side
    fill(b - 2, G + 1, 2, b - 2, G + 1, 5, "polished_blackstone")
    put(b - 2, G + 2, 3, "lectern[facing=west]")
    put(b - 2, G + 2, 5, "lantern")
    fill(b, G + 1, 2, b, G + 3, 5, "bookshelf")
    sign(b - 3, G + 1, 4, "west", "", "Reception")
    # seats on the west side
    fill(a, G + 1, 2, a, G + 1, 5, "spruce_stairs[facing=west]")
    fill(a + 3, G + 1, 2, a + 3, G + 1, 5, "spruce_stairs[facing=east]")
    fill(a + 1, G + 1, 3, a + 2, G + 1, 4, "light_gray_carpet")
    for x in (a, b):
        for z in (6, 14):
            put(x, G + 1, z, "potted_fern")
    # a chandelier in the high part, lamps in the low part and the lounges
    for x in (22, 26):
        for z in (2, 5):
            fill(x, floor(2) - 3, z, x, floor(2) - 1, z, "iron_chain")
            put(x, floor(2) - 4, z, "lantern[hanging=true]")
    for x in (21, 27):
        put(x, G + 4, 9, "lantern[hanging=true]")
        put(x, G + 4, 15, "lantern[hanging=true]")
        for k in (1, 2):
            put(x, floor(k) + 4, 15, "lantern[hanging=true]")
            fill(x, floor(k) + 1, 16, x, floor(k) + 1, 17, "spruce_stairs[facing=%s]" % ("west" if x == 21 else "east"))
        put(x, floor(2) + 4, 3, "lantern[hanging=true]")
        fill(x, floor(2) + 1, 1, x, floor(2) + 1, 2, "spruce_stairs[facing=%s]" % ("west" if x == 21 else "east"))
    # the canopy and the name over the entrance
    fill(22, G + 4, -2, 27, G + 4, -1, "dark_oak_slab[type=top]")
    for x in (22, 27):
        fill(x, G + 1, -2, x, G + 3, -2, "dark_oak_fence")
        put(x, G + 3, -1, "lantern[hanging=true]")
    sign(24, G + 5, -1, "north", "", "EAST SHORE", glow=True)
    sign(25, G + 5, -1, "north", "", "HOTEL", glow=True)


def lift():
    x, z = LIFT[0] - X0, LIFT[1] - Z0
    for k in range(4):
        f = floor(k)
        fill(x - 1, f + 1, z, x + 1, f + 4, z + 1, "iron_block")
        fill(x, f + 1, z, x, f + 4, z, "air")
        put(x, f, z, "sea_lantern")
        sign(x + 1, f + 2, z - 1, "north", "Lift", "Jump: up", "Sneak: down", ("Lobby", "Floor 2", "Floor 3", "Restaurant")[k], glow=True)
    px, pz = LIFT[0] + 0.5, LIFT[1] + 0.5
    here = lambda y, score: f"@a[x={px},y={y},z={pz},distance=..0.6,scores={{lift={score}}}]"
    sneaking = '{type:"entity_properties",entity:"this",predicate:{flags:{is_sneaking:1b}}}'
    chain = ["scoreboard players add @a lift 0", "scoreboard players remove @a[scores={lift=1..}] lift 1",
             "scoreboard players add @a sneaked 0",
             f"execute as @a store success score @s sneak if predicate {sneaking}"]
    for k in (0, 1, 2):  # a jump is feet about a block above the pad
        chain += [f"scoreboard players set {here(floor(k) + 2.1, 0)} lift 16",
                  f"tp {here(floor(k) + 2.1, 16)} {px} {floor(k + 1) + 1} {pz}"]
    for k in (3, 2, 1):
        # going down takes a fresh sneak: one that started this tick
        chain += [f"scoreboard players set {here(floor(k) + 1, '0,sneak=1,sneaked=0')} lift 17",
                  f"tp {here(floor(k) + 1, 17)} {px} {floor(k - 1) + 1} {pz}"]
    chain.append("execute as @a run scoreboard players operation @s sneaked = @s sneak")
    c.append("scoreboard objectives add sneaked dummy")
    c.append("scoreboard objectives add lift dummy")
    c.append("scoreboard objectives add sneak dummy")
    for i, command in enumerate(chain):
        kind = "chain_command_block" if i else "repeating_command_block"
        put(20 + i, G - 2, z + 1, "%s[facing=east]{Command:'%s',auto:1b}" % (kind, command))


def restaurant():
    """On the roof: a pavilion with a kitchen and bar, tables inside and out, and a glass rail all round."""
    r = TOP  # the roof is its floor
    fill(1, r + 1, 1, 40, r + 1, 17, "air replace glass_pane")
    for x1, z1, x2, z2 in ((0, 0, 41, 0), (0, 18, 41, 18), (0, 0, 0, 18), (41, 0, 41, 18)):  # the rail, edge by edge
        fill(x1, r + 1, z1, x2, r + 1, z2, "glass_pane")
    fill(12, r, 3, 29, r, 15, "spruce_planks")
    for x in (12, 29):
        for z in (3, 15):
            fill(x, r + 1, z, x, r + 4, z, "dark_oak_log")
    fill(11, r + 5, 2, 30, r + 5, 16, "dark_oak_slab")
    fill(13, r + 5, 4, 28, r + 5, 14, "dark_oak_planks")
    for x in range(14, 29, 4):
        for z in (6, 12):
            put(x, r + 4, z, "lantern[hanging=true]")
    # kitchen and bar along the north side of the pavilion
    fill(14, r + 1, 3, 22, r + 1, 3, "polished_blackstone")
    for x, block in ((14, "smoker[facing=south]"), (15, "furnace[facing=south]"), (16, "crafting_table"),
                     (17, "barrel[facing=up]"), (18, "barrel[facing=up]"), (19, "cauldron"), (20, "smoker[facing=south]")):
        put(x, r + 1, 3, block)
    fill(14, r + 1, 5, 22, r + 1, 5, "dark_oak_slab[type=top]")  # the counter
    sign(18, r + 1, 6, "south", "", "East Shore", "Restaurant")
    food = [("cooked_beef", 64), ("cooked_salmon", 64), ("baked_potato", 64), ("bread", 64), ("pumpkin_pie", 64),
            ("golden_carrot", 64), ("cake", 1), ("cookie", 64), ("mushroom_stew", 1), ("honey_bottle", 16)]
    for x in (17, 18):
        for i, (item, n) in enumerate(food):
            c.append(f"item replace block {X0+x} {r+1} {Z0+3} container.{i} with {item} {n}")
    # tables for two: inside the pavilion, and along the sea side of the roof
    for x, z in [(x, z) for x in range(14, 29, 4) for z in (9, 12)] + [(x, 17) for x in range(8, 36, 5)]:
        put(x, r + 1, z, "dark_oak_fence")
        put(x, r + 2, z, "red_carpet")
        put(x - 1, r + 1, z, "spruce_stairs[facing=west]")
        put(x + 1, r + 1, z, "spruce_stairs[facing=east]")
    for x in (2, 39):
        for z in (10, 16):
            fill(x, r + 1, z, x, r + 2, z, "stone_brick_wall")
            put(x, r + 3, z, "lantern")


def doors():
    """Every 30 seconds, open doors with nobody within 2.5 blocks close by themselves.

    A marker stands in every doorway, tagged with the kind of door it is; one pair of
    command blocks per kind closes the open ones that have nobody near.
    """
    DOORS.clear()
    keep, c[:] = c[:], []
    openings()  # only to list the doors again
    rooms()
    c[:] = keep
    c.append(f"kill @e[type=marker,tag=hotel_door,x={X0-2},y={G-2},z={Z0-2},dx=46,dy=24,dz=23]")
    kinds = sorted({d[3:] for d in DOORS})
    for x, y, z, *kind in DOORS:
        c.append(f"summon marker {X0+x+0.5} {y} {Z0+z+0.5} {{Tags:[hotel_door,hd{kinds.index(tuple(kind))}]}}")
    # Once every 30 seconds, so a door is not shut in the face of whoever just opened it:
    # the doorway markers are tagged `due` for one tick, and only then do the doors close.
    due = "execute if score #d lift matches 600.. run "
    chain = ["scoreboard players add #d lift 1", due + "tag @e[tag=hotel_door] add due"]
    for i, (kind, facing, hinge) in enumerate(kinds):  # `strict` matters: without it each half copies "open" back from the other
        for dy, half in ((0, "lower"), (1, "upper")):
            chain.append(f"execute at @e[tag=hd{i},tag=due] unless entity @a[distance=..2.5] run fill ~ ~{dy} ~ ~ ~{dy} ~ "
                         f"{kind}_door[half={half},facing={facing},hinge={hinge}] replace {kind}_door[open=true] strict")
    chain += ["tag @e[tag=hotel_door] remove due", due + "scoreboard players set #d lift 0"]
    for i, command in enumerate(chain):
        kind = "chain_command_block" if i else "repeating_command_block"
        put(20 + i, G - 2, 15, "%s[facing=east]{Command:'%s',auto:1b}" % (kind, command))


def street():
    c.append(f"fill {X0-2} {G+1} {Z0-7} {X1+8} {G+6} {Z0-2} air")
    c.append(f"fill {X0-2} {G-6} {Z0-7} {X1+8} {G-1} {Z0-1} stone_bricks replace #minecraft:replaceable")
    c.append(f"fill {X0-2} {G} {Z0-7} {X1+8} {G} {Z0-1} stone_bricks")
    c.append(f"fill {X0-2} {G} {Z0-6} {X1+8} {G} {Z0-2} gray_concrete")
    for x in range(X0 - 1, X1 + 8, 4):
        c.append(f"fill {x} {G} {Z0-4} {x+1} {G} {Z0-4} white_concrete")
    for x in range(X0 + 2, X1 + 6, 12):  # street lamps on the hotel side
        c.append(f"fill {x} {G+1} {Z0-1} {x} {G+3} {Z0-1} stone_brick_wall")
        c.append(f"setblock {x} {G+4} {Z0-1} lantern")


def pool():
    a, b, s = X0 + 5, X1 - 5, Z1 + 15  # the terrace, south of the hotel
    c.append(f"fill {a-1} {G+1} {Z1+1} {b+1} {G+20} {s+1} air")
    c.append(f"fill {a} {G-12} {Z1+1} {b} {G-1} {s} stone_bricks replace #minecraft:replaceable")
    c.append(f"fill {a} {G} {Z1+1} {b} {G} {s} smooth_sandstone")
    c.append(f"fill {a} {G+1} {s} {b} {G+1} {s} glass_pane")
    for x in (a, b):
        c.append(f"fill {x} {G+1} {Z1+2} {x} {G+1} {s} glass_pane")
    px1, px2, pz1, pz2 = X0 + 12, X0 + 29, Z1 + 5, Z1 + 11
    c.append(f"fill {px1-1} {G-3} {pz1-1} {px2+1} {G} {pz2+1} quartz_block")
    c.append(f"fill {px1} {G-2} {pz1} {px2} {G} {pz2} water")
    for x in (px1 + 1, px2 - 1):
        for z in (pz1 + 1, pz2 - 1):
            c.append(f"setblock {x} {G-3} {z} sea_lantern")
    mid = (pz1 + pz2) // 2
    c.append(f"fill {px1-3} {G+1} {mid} {px1+2} {G+1} {mid} quartz_slab")  # a low board at the west end
    # the high dive at the east end: a ladder up a column to a railed platform, and a board out over the water
    tx, top = px2 + 4, G + 10
    c.append(f"fill {tx-2} {top} {mid-2} {tx+1} {top} {mid+2} smooth_quartz_slab[type=top]")
    for z in (mid - 2, mid + 2):
        c.append(f"fill {tx+1} {G+1} {z} {tx+1} {top-1} {z} quartz_pillar")
        c.append(f"fill {tx-2} {top+1} {z} {tx+1} {top+1} {z} birch_fence")
    c.append(f"fill {tx+1} {top+1} {mid-2} {tx+1} {top+1} {mid+2} birch_fence")
    c.append(f"fill {tx} {G+1} {mid} {tx} {top-1} {mid} quartz_pillar")
    c.append(f"fill {tx-1} {G+1} {mid} {tx-1} {top} {mid} ladder[facing=west]")
    c.append(f"fill {px2-5} {top} {mid} {tx-3} {top} {mid} smooth_quartz_slab[type=top]")
    c.append(f"setblock {tx+1} {top+2} {mid-2} lantern")
    c.append(f"setblock {tx+1} {top+2} {mid+2} lantern")
    for i, x in enumerate(range(px1, px2, 4)):  # loungers under parasols, between the hotel and the pool
        colour = ("white", "cyan")[i % 2]
        c.append(f"setblock {x} {G+1} {Z1+2} quartz_stairs[facing=north]")
        c.append(f"setblock {x} {G+1} {Z1+3} quartz_slab")
        c.append(f"fill {x+1} {G+1} {Z1+2} {x+1} {G+3} {Z1+2} birch_fence")
        c.append(f"fill {x} {G+4} {Z1+1} {x+2} {G+4} {Z1+3} {colour}_carpet")
        c.append(f"fill {x} {G+3} {Z1+1} {x+2} {G+3} {Z1+3} {colour}_wool")
        c.append(f"fill {x} {G+3} {Z1+1} {x+2} {G+3} {Z1+3} air replace {colour}_carpet")
    for x in (a + 1, b - 1):
        c.append(f"fill {x} {G+1} {s-1} {x} {G+3} {s-1} stone_brick_wall")
        c.append(f"setblock {x} {G+4} {s-1} lantern")


PARTS = [shell, openings, stairs, rooms, lobby, restaurant, lift, doors, street, pool]  # in building order
only = [a for a in sys.argv[1:] if not a.startswith("--")]
assert all(a in [p.__name__ for p in PARTS] for a in only), "parts are: " + ", ".join(p.__name__ for p in PARTS)
for part in PARTS:
    if not only or part.__name__ in only:
        part()
assert max(map(len, c)) <= 256, max(c, key=len)
print(len(c), "commands")
if "--dry" in sys.argv:
    sys.exit()
m, bad = MC(), 0
for i in range(0, len(c), 40):
    r = m.call("run_commands", {"commands": c[i:i + 40], "quiet": True, "stop_on_error": False, "timeout_ms": 700})
    for x in r["results"]:
        out = str(x.get("output"))
        if not x["success"] and not any(ok in out for ok in ("No blocks were filled", "Could not set", "already exists")):
            bad += 1
            print("FAILED", x["command"][:110], out[:140])
print("built" if not bad else f"built, with {bad} failures")
