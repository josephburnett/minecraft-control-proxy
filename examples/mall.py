#!/usr/bin/env python3
"""Build the East Shore Mall: a square of shops around a garden, east of East Shore station.

    make script NAME=mall                 build it (again)
    make script NAME=mall ARGS=--dry      count the commands without running them
    make script NAME=mall ARGS=workshop   rebuild only that part (parts: site, shell, color, garden, workshop, petstore, bouncy, firing_range, upsizer, field)

The hotel's street turns north around the back of the station, and the mall stands on the
far side of it, on ground levelled to the street. Inside the outer ring of shops a glass-
roofed arcade runs all the way round, and inside that is an open garden with winding paths,
a pond, trees and benches. There is an entrance in the middle of each side, under a
striped awning; banners hang outside, and the arcade has tinted roof lights and floor tiles.

Four big shops fill the corners and four smaller ones the east and west sides. The corners
and one side shop are fitted out. The Upsizer, on the east side, has a wall of buttons, a row for
each of six things about a mob (its size, speed, jump, step, gravity and safe fall), and a pen:
choose, pull Transmogrify, and everything in the pen is changed. A barn door lets the big ones out. The bouncy house, in the south-west, is a tower of coloured glass over its shop: a
slime floor, a launch pad, walls that throw you back, and a climb that gets harder to a bell at
the top, which gives whoever rings it a random spawn egg. The pet store, in the north-east, has a pen of big animals and one of small,
fish tanks in its window, and a counter of barrels of spawn eggs, feed and tack with its
own Restock lever. The other is the Workshop, in the north-west. Its walls are lined with a counter of barrels,
each holding one kind of base material, with a framed sample above it; crafting tables,
furnaces and the other work blocks stand in the middle; the shop window shows a few pieces
that can be taken. The "Restock" lever by the east counter refills every barrel and the
window, from barrels hidden under the floor, and then switches itself off.
"""
import math
import random

import kit

X0, Z0, G = 794, 281, 71  # north-west corner of the outer wall, and the floor block (the street's level)
N = 60  # the outer wall runs from 0 to N on both axes
SHOP, RING, EDGE = 12, 13, 18  # shop depth; the shop fronts; the garden's edge (pillars)
SITE = (784, 275, 858, 345)  # the ground that is levelled: x1, z1, x2, z2
ROAD = 787  # the centre line of the new street, running north from the hotel's
WALL, TRIM, GLASS = "white_concrete", "gray_concrete", "glass"
mall = kit.Site(X0, G, Z0)  # u (east) and v (south) are measured from the corner, y from the floor
c, fill, put, pos, sign = mall.c, mall.fill, mall.put, mall.pos, mall.sign


def sides():
    """The four sides as functions (a, b) -> (u, v): a along the side, b in from the outer wall."""
    return [lambda a, b: (a, b), lambda a, b: (a, N - b), lambda a, b: (b, a), lambda a, b: (N - b, a)]


def site():
    """Level the ground, and bring the street round the back of the station."""
    x1, z1, x2, z2 = SITE
    c.extend(kit.fills(x1, G + 1, z1, x2, G + 42, z2, "air"))
    c.extend(kit.fills(x1, G - 9, z1, x2, G - 1, z2, "dirt replace #minecraft:replaceable"))
    c.extend(kit.fills(x1, G, z1, x2, G, z2, "grass_block"))
    for tag in ("#minecraft:leaves", "#minecraft:logs"):  # the tops of trees whose trunks went with the hill
        c.extend(kit.fills(x1, G + 19, z1, x2, G + 32, z2, f"air replace {tag}"))
    # the street: kerbs of stone brick, a carriageway five wide, a broken white line
    c.append(f"fill {ROAD-3} {G} {z1+2} {ROAD+3} {G} 322 stone_bricks")
    c.append(f"fill {ROAD-2} {G} {z1+3} {ROAD+2} {G} 322 gray_concrete")
    for z in range(z1 + 5, 320, 4):
        c.append(f"fill {ROAD} {G} {z} {ROAD} {G} {z+1} white_concrete")
    # the corner where it meets the hotel's street, rounded
    for x in range(784, 792):
        for z in range(323, 331):
            d = math.hypot(x - 783.5, z - 322.5)
            c.append(f"setblock {x} {G} {z} " + ("gray_concrete" if 1 <= d <= 6 else "stone_bricks" if d <= 7.3 else "grass_block"))
    # pavement between the street and the mall, with lamps
    c.append(f"fill {ROAD+4} {G} {Z0-2} {X0-1} {G} {Z0+N+2} stone_bricks")
    for z in range(Z0 + 2, Z0 + N, 8):
        if abs(z - (Z0 + N // 2)) > 4:
            c.append(f"fill {ROAD+4} {G+1} {z} {ROAD+4} {G+3} {z} stone_brick_wall")
            c.append(f"setblock {ROAD+4} {G+4} {z} lantern")


def shell():
    fill(0, 0, 0, N, 0, N, "smooth_stone")
    fill(0, 1, 0, N, 6, N, "air")
    for at in sides():
        (u1, v1), (u2, v2) = at(0, 0), at(N, 0)
        fill(u1, 1, v1, u2, 6, v2, WALL)  # outer wall
        fill(u1, 1, v1, u2, 1, v2, TRIM)
        (u1, v1), (u2, v2) = at(RING, RING), at(N - RING, RING)
        fill(u1, 1, v1, u2, 5, v2, WALL)  # shop fronts
    fill(0, 6, 0, N, 6, N, "smooth_stone")  # roof, glass over the arcade, open over the garden
    fill(RING + 1, 6, RING + 1, N - RING - 1, 6, N - RING - 1, GLASS)
    fill(EDGE, 6, EDGE, N - EDGE, 6, N - EDGE, "smooth_quartz")
    fill(EDGE + 1, 6, EDGE + 1, N - EDGE - 1, 6, N - EDGE - 1, "air")
    for at in sides():
        (u1, v1), (u2, v2) = at(0, 0), at(N, 0)
        fill(u1, 7, v1, u2, 7, v2, TRIM)  # parapet
        # walls beside each entrance passage
        for a in (27, 33):
            (u1, v1), (u2, v2) = at(a, 1), at(a, SHOP)
            fill(u1, 1, v1, u2, 5, v2, WALL)
        # the entrance: through the outer wall and the shop fronts, five wide
        for b in (0, RING):
            (u1, v1), (u2, v2) = at(28, b), at(32, b)
            fill(u1, 1, v1, u2, 4, v2, "air")
        (u1, v1), (u2, v2) = at(28, 0), at(32, RING)
        fill(u1, 0, v1, u2, 0, v2, "polished_diorite")
        # shop windows on the arcade, a doorway three wide in the middle of each
        for a in (14, 34):
            (u1, v1), (u2, v2) = at(a, RING), at(a + 12, RING)
            fill(u1, 1, v1, u2, 4, v2, GLASS)
            (u1, v1), (u2, v2) = at(a + 5, RING), at(a + 7, RING)
            fill(u1, 1, v1, u2, 3, v2, "air")
        # a band of high windows in the outer wall
        for a in (3, 35):
            (u1, v1), (u2, v2) = at(a, 0), at(a + 22, 0)
            fill(u1, 4, v1, u2, 5, v2, GLASS)
        # the arcade floor, and its lamps
        (u1, v1), (u2, v2) = at(RING + 1, RING + 1), at(N - RING - 1, EDGE - 1)
        fill(u1, 0, v1, u2, 0, v2, "polished_diorite")
        for a in range(16, 46, 4):
            u, v = at(a, 16)
            put(u, 5, v, "lantern[hanging=true]")
        # lamps in the shops
        for a in list(range(4, 27, 6)) + list(range(36, 59, 6)):
            u, v = at(a, 6)
            put(u, 5, v, "lantern[hanging=true]")
        # the garden's edge: a kerb, and a pillar every four
        (u1, v1), (u2, v2) = at(EDGE, EDGE), at(N - EDGE, EDGE)
        fill(u1, 0, v1, u2, 0, v2, "polished_andesite")
        for a in range(EDGE, N - EDGE + 1, 4):
            u, v = at(a, EDGE)
            fill(u, 1, v, u, 5, v, "quartz_pillar")
    for v in (RING, N - RING):  # the big corner shops run along the north and south sides: wall them off from the side shops
        for u in (1, N - SHOP):
            fill(u, 1, v, u + SHOP - 1, 5, v, WALL)
    sign(-1, 5, 30, "west", "East Shore", "Mall")


def garden():
    a, b = EDGE + 1, N - EDGE - 1  # 19 .. 41
    mid = N // 2
    fill(a, -1, a, b, -1, b, "dirt")
    fill(a, 0, a, b, 0, b, "grass_block")
    fill(a, 1, a, b, 12, b, "air")
    cells = [(u, v) for u in range(a, b + 1) for v in range(a, b + 1)]
    path, pond = set(), set()
    for i in range(0, 201):  # two paths that wind across, crossing in the middle
        s = i / 200
        for pu, pv in ((mid + 5 * math.sin(2 * math.pi * s), a + (b - a) * s), (a + (b - a) * s, mid - 5 * math.sin(2 * math.pi * s))):
            path |= {(u, v) for u, v in cells if math.hypot(u - pu, v - pv) <= 1.1}
    for u, v in cells:
        if math.hypot((u - 24) / 3.4, (v - 36) / 2.6) <= 1 or math.hypot((u - 37) / 2.4, (v - 23) / 2.2) <= 1:
            pond.add((u, v))
    pond -= path
    for u, v in sorted(path):
        put(u, 0, v, "dirt_path")
    for u, v in sorted(pond):
        put(u, -1, v, "clay")
        put(u, 0, v, "water")
    rng = random.Random(7)
    for u, v in sorted(pond):
        if rng.random() < 0.2:
            put(u, 1, v, "lily_pad")
    trees = [(22, 22, "cherry"), (38, 37, "cherry"), (36, 28, "birch"), (23, 30, "oak"), (33, 39, "azalea_tree"), (28, 21, "birch")]
    for u, v, kind in trees:
        c.append(f"place feature minecraft:{kind} {pos(u, 1, v)}")
    taken = path | pond | {(u, v) for u, v, _ in trees}
    plants = ["short_grass"] * 6 + ["fern", "poppy", "dandelion", "cornflower", "oxeye_daisy", "azure_bluet", "allium", "pink_tulip",
                                    "white_tulip", "orange_tulip", "red_tulip", "lily_of_the_valley", "blue_orchid", "azalea", "flowering_azalea"]
    for u, v in cells:
        if (u, v) not in taken and rng.random() < 0.35:
            c.append(f"setblock {pos(u, 1, v)} {rng.choice(plants)} keep")
    for u, v, facing in ((mid + 3, a + 4, "west"), (mid - 4, b - 4, "east"), (a + 4, mid - 3, "south"), (b - 4, mid + 4, "north")):
        if (u, v) not in taken:  # benches beside the paths, a lamp post by each
            put(u, 1, v, f"spruce_stairs[facing={facing}]")
    for u, v in ((mid - 2, mid - 2), (mid + 2, mid + 2), (a + 2, a + 2), (b - 2, b - 2), (a + 2, b - 2), (b - 2, a + 2)):
        if (u, v) not in taken:
            put(u, 1, v, "spruce_fence")
            put(u, 2, v, "lantern")


COLORS = ["red", "orange", "yellow", "lime", "light_blue", "magenta"]


def color():
    """A little colour: a band, banners and awnings outside; tinted roof lights and floor tiles in the arcade."""
    for at, out in zip(sides(), ("north", "south", "west", "east")):
        (u1, v1), (u2, v2) = at(0, 0), at(N, 0)
        fill(u1, 6, v1, u2, 6, v2, "light_blue_concrete")
        for i, a in enumerate(range(6, N - 5, 6)):
            if not 26 <= a <= 34:
                u, v = at(a, -1)
                put(u, 3, v, f"{COLORS[i % len(COLORS)]}_wall_banner[facing={out}]")
        for a in range(27, 34):  # a striped awning over each entrance
            (u1, v1), (u2, v2) = at(a, -2), at(a, -1)
            fill(u1, 6, v1, u2, 6, v2, ("red" if a % 2 else "white") + "_wool")
        for i, a in enumerate(range(15, N - RING, 4)):
            tint = COLORS[i % len(COLORS)]
            (u1, v1), (u2, v2) = at(a, RING + 1), at(a, EDGE - 1)
            fill(u1, 6, v1, u2, 6, v2, tint + "_stained_glass")
            (u1, v1), (u2, v2) = at(a + 1, RING + 2), at(a + 1, RING + 3)
            fill(u1, 0, v1, u2, 0, v2, tint + "_concrete")


# The Workshop's stock: one barrel each, as (the sample shown above it, [(item, count, stacks), ...]).
BY16 = {"honey_bottle", "egg", "ender_pearl", "snowball"}  # these stack to 16


def one(item, count=64):
    return (item, [(item, count, 27)])


def mix(*items):
    return (items[0], [(i, 16 if i in BY16 else 64, 27 // len(items)) for i in items])


STOCK = [
    # ores and metals
    mix("coal", "charcoal", "coal_block"), one("raw_iron"), mix("iron_ingot", "iron_nugget", "iron_block"), mix("raw_copper", "copper_ingot"),
    mix("raw_gold", "gold_ingot", "gold_nugget"), one("diamond"), one("emerald"), one("lapis_lazuli"), one("redstone"), one("quartz"),
    one("amethyst_shard"), mix("netherite_scrap", "ancient_debris", "netherite_ingot"),
    # stone and earth
    one("cobblestone"), one("stone"), mix("cobbled_deepslate", "deepslate", "tuff"), mix("granite", "diorite", "andesite"),
    mix("sand", "red_sand", "sandstone"), mix("gravel", "flint"), mix("clay_ball", "brick", "terracotta"), mix("obsidian", "crying_obsidian"),
    mix("netherrack", "soul_sand", "basalt"), mix("blackstone", "end_stone", "calcite"), mix("glass", "glowstone_dust", "glowstone"),
    mix("ice", "packed_ice", "snow_block"), mix("dirt", "mud", "moss_block"),
    # wood
    one("oak_log"), one("spruce_log"), one("birch_log"), one("dark_oak_log"), mix("jungle_log", "acacia_log"), mix("cherry_log", "mangrove_log"),
    mix("pale_oak_log", "bamboo"), mix("crimson_stem", "warped_stem"), mix("stick", "oak_planks", "spruce_planks"),
    # from plants and animals
    mix("string", "cobweb"), mix("leather", "rabbit_hide"), mix("feather", "arrow"), mix("bone", "bone_meal"), one("gunpowder"),
    mix("slime_ball", "honeycomb", "honey_bottle"), mix("white_wool", "black_wool", "gray_wool"),
    ("red_dye", [(d + "_dye", 64, 1) for d in "white orange magenta light_blue yellow lime pink gray light_gray cyan purple blue brown green red black".split()]),
    mix("paper", "sugar_cane", "book"), mix("wheat", "sugar", "egg"), mix("ink_sac", "glow_ink_sac", "kelp"),
    mix("prismarine_shard", "prismarine_crystals", "sponge"), mix("nether_wart", "magma_cream", "ghast_tear"),
    ("ender_pearl", [("ender_pearl", 16, 9), ("blaze_rod", 64, 9), ("blaze_powder", 64, 9)]),
    # rare things
    mix("nether_star", "heart_of_the_sea", "nautilus_shell"), mix("shulker_shell", "phantom_membrane", "dragon_breath"),
    mix("echo_shard", "disc_fragment_5", "sculk_catalyst"), mix("breeze_rod", "heavy_core", "wind_charge"),
    mix("turtle_scute", "armadillo_scute", "resin_clump"), mix("netherite_upgrade_smithing_template", "wither_skeleton_skull", "chorus_fruit"),
]
WINDOW = ["diamond", "netherite_ingot", "emerald", "nether_star", "amethyst_shard", "raw_gold", "heart_of_the_sea", "echo_shard", "heavy_core"]
FACING = {"north": 2, "south": 3, "west": 4, "east": 5}  # an item frame's Facing, for the way it looks


def workshop():
    """The north-west shop: u 1..26, v 1..12, its window on the arcade at u 14..26."""
    fill(1, 0, 1, 26, 0, SHOP, "spruce_planks")
    fill(1, 1, 1, 26, 5, SHOP, "air")
    for u in range(4, 27, 6):
        put(u, 5, 6, "lantern[hanging=true]")
    sign(20, 4, RING + 1, "south", "", "Workshop")
    # the counter: barrels along the walls, clockwise from the door side
    spots = [(1, v, "east") for v in range(SHOP, 0, -1)] + [(u, 1, "south") for u in range(2, 26)] + \
            [(26, v, "west") for v in range(1, SHOP + 1) if v != 6] + [(u, SHOP, "north") for u in range(13, 1, -1)]
    assert len(STOCK) <= len(spots)
    c.append(f"kill @e[type=item_frame,tag=workshop,x={X0},y={G},z={Z0},dx=28,dy=6,dz=14]")
    refill = []
    for i, (u, v, facing) in enumerate(spots):
        put(u, 1, v, f"barrel[facing={facing}]")
        if i >= len(STOCK):
            continue  # room for more
        sample, items = STOCK[i]
        put(u, -2, v, "barrel")
        slots = [(item, count) for item, count, stacks in items for _ in range(stacks)]
        c.extend(f"item replace block {pos(u, -2, v)} container.{n} with {item} {count}" for n, (item, count) in enumerate(slots))
        refill.append(f"data modify block {pos(u, 1, v)} Items set from block {pos(u, -2, v)} Items")
        c.append(refill[-1])
        c.append("summon item_frame %s {Facing:%db,Fixed:1b,Invulnerable:1b,Tags:[workshop],Item:{id:%s}}" % (pos(u, 2, v), FACING[facing], sample))
    # work blocks in the middle: one island to craft at, one to smelt at
    for u, row in enumerate(zip(("crafting_table", "crafting_table", "stonecutter", "smithing_table", "anvil", "grindstone[face=floor]"),
                                ("crafting_table", "crafting_table", "loom", "cartography_table", "fletching_table", "cauldron"))):
        put(4 + u, 1, 6, row[0])
        put(4 + u, 1, 7, row[1])
    for u, kind in enumerate(("furnace", "furnace", "furnace", "blast_furnace", "blast_furnace", "smoker")):
        put(13 + u, 1, 6, f"{kind}[facing=north]")
        put(13 + u, 1, 7, f"{kind}[facing=south]")
    # the window: a ledge inside the glass with pieces lying on it, in frames
    ledge = [u for u in range(14, 26) if not 19 <= u <= 21]
    shows = []
    for u, item in zip(ledge, WINDOW):
        put(u, 1, SHOP, "smooth_quartz")
        shows.append("summon item_frame %s {Facing:1b,Tags:[workshop,workshop_show],Item:{id:%s}}" % (pos(u, 2, SHOP), item))
    c.extend(shows)
    # the Restock lever, and the chain under the floor that it runs
    lever = pos(26, 2, 6)
    put(26, 2, 6, "lever[face=wall,facing=west]")
    sign(26, 3, 6, "west", "", "Restock")
    chain = refill + ["execute as @e[tag=workshop_show] at @s run tp @s ~ -300 ~", "kill @e[tag=workshop_show]"] + shows
    chain += [f"playsound block.barrel.close block @a {lever} 1 0.8", f"setblock {lever} lever[face=wall,facing=west]"]
    rack(3, 3, 20, chain, lever)


def rack(u0, v0, width, chain, lever):
    """A chain of command blocks two under the floor, `width` to a row, running every tick; each command only while the lever is on."""
    fill(u0, -3, v0, u0 + width - 1, -2, v0 + len(chain) // width, "stone")
    mall.rack(chain, (u0, -2, v0), "east", "south", width, power=True, prefix=f"execute if block {lever} lever[powered=true] run ")
    c.append("gamerule command_block_output false")


def eggs(*mobs):
    return [(m + "_spawn_egg", 16, 1) for m in mobs]


# The pet store's counter: one barrel each, as (the sample shown above it, [(item, count, stacks), ...]).
PETS = [
    ("cow_spawn_egg", eggs("cow", "pig", "sheep", "chicken", "horse", "donkey", "mule", "goat", "mooshroom", "llama", "rabbit", "bee", "camel")),
    ("cat_spawn_egg", eggs("cat", "wolf", "parrot", "ocelot", "fox", "panda", "armadillo", "frog", "turtle", "axolotl", "allay", "sniffer")),
    ("polar_bear_spawn_egg", eggs("polar_bear", "bat", "strider", "trader_llama", "happy_ghast", "tadpole")),
    ("tropical_fish_spawn_egg", eggs("cod", "salmon", "tropical_fish", "pufferfish", "squid", "glow_squid", "dolphin", "nautilus") +
     [(b + "_bucket", 1, 2) for b in ("tropical_fish", "axolotl", "cod", "salmon", "pufferfish", "tadpole")]),
    ("lead", [("lead", 64, 3), ("name_tag", 64, 3), ("saddle", 1, 6), ("bucket", 16, 2), ("water_bucket", 1, 4), ("shears", 1, 2)]),
    # taming first: bones for wolves, raw fish for cats and ocelots; then feed
    ("bone", [(f, 64, 3) for f in ("bone", "cod", "salmon")] +
     [(f, 64, 2) for f in ("wheat", "carrot", "wheat_seeds", "hay_block", "sweet_berries", "bamboo", "golden_carrot", "apple", "dandelion")]),
]
# Few animals and wide pens. No cats or foxes with the small ones: they hunt rabbits and chickens. No frogs or goats: they jump the fence.
BIG = [("cow", 55, 3), ("sheep", 57, 8), ("pig", 52, 10), ("horse", 53, 5)]
SMALL = [("rabbit", 43, 3), ("rabbit", 46, 6), ("chicken", 45, 2), ("armadillo", 44, 6)]


def petstore():
    """The north-east shop: u 34..59, v 1..12, its window on the arcade at u 34..46."""
    box = f"x={X0+34},y={G-1},z={Z0+1},dx=25,dy=6,dz=11"
    c.append(f"execute as @e[tag=petstore,type=!item_frame] at @s run tp @s ~ -300 ~")
    c.append("kill @e[tag=petstore]")
    fill(34, 0, 1, 59, 0, SHOP, "smooth_stone")
    fill(34, 1, 1, 59, 5, SHOP, "air")
    for u in range(36, 59, 6):
        put(u, 5, 6, "lantern[hanging=true]")
    sign(40, 4, RING + 1, "south", "", "Pet Store")
    # the pens: big animals have the whole east end, small ones the middle; a gate into each from the aisle
    fill(49, 0, 1, 59, 0, SHOP, "grass_block")
    fill(48, 1, 1, 48, 1, SHOP, "oak_fence")
    put(48, 1, 10, "oak_fence_gate[facing=east]")
    fill(42, 0, 1, 47, 0, 8, "moss_block")
    fill(41, 1, 9, 47, 1, 9, "birch_fence")
    fill(41, 1, 1, 41, 1, 8, "birch_fence")
    put(44, 1, 9, "birch_fence_gate[facing=south]")
    for u, v, turn, text in ((48, 9, 4, "Big"), (45, 9, 0, "Small")):  # each sign stands on its fence
        put(u, 2, v, 'oak_sign[rotation=%d]{front_text:{has_glowing_text:1b,messages:["","%s","",""]}}' % (turn, text))
    for v in (2, 5):
        put(58, 1, v, "hay_block")
    put(59, 1, 12, "water_cauldron[level=3]")
    put(44, 1, 1, "water_cauldron[level=3]")  # nothing stands beside a fence: an animal would step up on it and over
    for kind, u, v in BIG + SMALL:
        c.append(f"summon {kind} {mall.centre(u, 1, v)}")
        c.append(f"execute positioned {mall.centre(u, 1, v)} run tag @e[type={kind},distance=..1.5,limit=1,sort=nearest,tag=!petstore] add petstore")
    # fish tanks in the shop window, either side of the door
    for a, b, side in ((34, 37, 38), (43, 46, 42)):
        lo, hi = min(a, side), max(b, side) if side > b else b + 1
        fill(lo, 1, 11, hi, 2, 11, GLASS)
        fill(lo, 3, 11, hi, 3, 12, GLASS)
        for u in {side, hi if side < a else side}:
            fill(u, 1, 12, u, 2, 12, GLASS)
        fill(a, 0, 12, b, 0, 12, "sand")
        fill(a, 1, 12, b, 2, 12, "water")
    for u, plant in ((35, "sea_pickle[pickles=3,waterlogged=true]"), (37, "seagrass"), (36, "brain_coral"), (44, "seagrass"),
                     (45, "sea_pickle[pickles=2,waterlogged=true]"), (46, "tube_coral")):
        put(u, 1, 12, plant)
    for u, kind, n in ((35, "tropical_fish", 6), (45, "axolotl", 3)):
        for i in range(n):
            c.append(f"summon {kind} {mall.centre(u + i % 2, 2, 12)} {{FromBucket:1b,Tags:[petstore]}}")
    # the counter along the north wall, a desk with a shopkeeper, and the Restock lever
    c.append(f"kill @e[type=item_frame,tag=petstore_label,{box}]")
    refill = []
    for i, (sample, items) in enumerate(PETS):
        u = 35 + i
        put(u, 1, 1, "barrel[facing=south]")
        put(u, -2, 1, "barrel")
        slots = [(item, count) for item, count, stacks in items for _ in range(stacks)]
        assert len(slots) <= 27
        c.extend(f"item replace block {pos(u, -2, 1)} container.{n} with {item} {count}" for n, (item, count) in enumerate(slots))
        refill.append(f"data modify block {pos(u, 1, 1)} Items set from block {pos(u, -2, 1)} Items")
        c.append(refill[-1])
        c.append("summon item_frame %s {Facing:3b,Fixed:1b,Invulnerable:1b,Tags:[petstore_label],Item:{id:%s}}" % (pos(u, 2, 1), sample))
    fill(36, 1, 5, 39, 1, 5, "smooth_quartz")
    put(36, 2, 5, "lantern")
    put(38, 2, 5, "bell[attachment=floor,facing=north]")
    put(39, 2, 5, "potted_fern")
    c.append(f"summon villager {mall.centre(38, 1, 4)} {{NoAI:1b,Invulnerable:1b,Silent:1b,PersistenceRequired:1b,Tags:[petstore],"
             'Rotation:[0f,0f],VillagerData:{profession:"minecraft:shepherd",level:2,type:"minecraft:plains"}}')
    for u, v, y in ((34, 8, 1), (34, 8, 2), (34, 7, 1)):
        put(u, y, v, "hay_block")
    lever = pos(34, 2, 3)
    put(34, 2, 3, "lever[face=wall,facing=east]")
    sign(34, 3, 3, "east", "", "Restock")
    c.append(f"kill @e[type=item,{box}]")  # what a rebuild knocked off: the old bell, the old signs
    rack(36, 3, 12, refill + [f"playsound block.barrel.close block @a {lever} 1 0.8", f"setblock {lever} lever[face=wall,facing=east]"], lever)


# The bouncy house: the south-west corner shop, raised into a tower. Places inside are (a, y, b): a east and b south
# from the room's north-west corner, y above the mall's floor; you stand one above a block.
BOUNCE = ["red", "orange", "yellow", "lime", "light_blue", "magenta"]
TOP = 31  # the tower's roof
EGGS = ["cow", "pig", "sheep", "chicken", "rabbit", "horse", "donkey", "llama", "cat", "wolf", "fox", "parrot", "panda", "axolotl", "turtle",
        "frog", "bee", "goat", "camel", "armadillo", "sniffer", "mooshroom", "ocelot", "allay"]
# The climb, as (a1, b1, a2, b2, the height you stand at). It winds once and a bit round the walls, and gets harder:
# big pads two apart with a big jump boost, then narrow ones three apart with a small one, then single blocks with none.
CLIMB = [(18, 9, 19, 10, 7), (14, 9, 15, 10, 9), (10, 9, 11, 10, 11), (6, 9, 7, 10, 13), (2, 9, 3, 10, 15),
         (2, 4, 2, 5, 16), (2, 0, 3, 1, 17), (7, 1, 8, 1, 18), (12, 1, 13, 1, 19), (17, 1, 18, 1, 20), (22, 1, 23, 1, 21),
         (23, 4, 23, 4, 22), (23, 8, 23, 8, 22), (23, 11, 23, 11, 23), (19, 11, 19, 11, 23), (16, 11, 16, 11, 24), (12, 11, 12, 11, 24),
         (9, 11, 9, 11, 25), (5, 11, 5, 11, 25), (2, 11, 2, 11, 26), (2, 7, 2, 7, 26), (2, 4, 2, 4, 27)]


def bouncy():
    """A trampoline park in a tower: a slime floor, a launch pad, walls that throw you back, and a climb to a bell."""
    room = kit.Site(X0 + 1, G, Z0 + 48)  # the room's north-west corner; it is 26 by 12 inside
    room.c = c
    A, B = 25, 11
    box = lambda y1, y2, a1=0, b1=0, a2=A, b2=B: "x=%s,y=%s,z=%s,dx=%s,dy=%s,dz=%s" % (*room.at(a1, y1, b1), a2 - a1, y2 - y1, b2 - b1)
    # the tower: bands of coloured glass between white pillars, over the shop's own walls
    room.fill(0, 1, 0, A, TOP - 1, B, "air")
    for k, tint in enumerate(BOUNCE[:5]):
        y = 6 + 5 * k
        for a1, b1, a2, b2 in ((-1, -1, A + 1, -1), (-1, B + 1, A + 1, B + 1), (-1, -1, -1, B + 1), (A + 1, -1, A + 1, B + 1)):
            room.fill(a1, y, b1, a2, y + 4, b2, tint + "_stained_glass")
            room.fill(a1, y, b1, a2, y, b2, tint + "_concrete")
        for a in list(range(-1, A + 1, 9)) + [A + 1]:
            for b in (-1, B + 1):
                room.fill(a, y + 1, b, a, y + 4, b, "white_concrete")
                room.put(a, y + 2, b, "pearlescent_froglight")
        for a in (-1, A + 1):
            room.fill(a, y + 1, 5, a, y + 4, 6, "white_concrete")
            room.fill(a, y + 2, 5, a, y + 2, 6, "pearlescent_froglight")
    room.fill(-1, TOP, -1, A + 1, TOP, B + 1, "white_stained_glass")
    for a in range(-1, A + 2):
        for b in (-1, B + 1):
            room.put(a, TOP + 1, b, BOUNCE[a % 6] + "_wool")
    for b in range(0, B + 1):
        for a in (-1, A + 1):
            room.put(a, TOP + 1, b, BOUNCE[b % 6] + "_wool")
    for a in range(2, A, 5):  # light everywhere, from blocks that are not seen
        for b in (2, 6, 10):
            for y in range(3, TOP, 6):
                room.put(a, y, b, "light[level=15]")
    # the floor, and what stands on it
    room.fill(0, 0, 0, A, 0, B, "slime_block")
    room.fill(0, 0, 5, 1, 0, 6, "magenta_glazed_terracotta")  # the launch pad
    room.fill(22, 4, 0, A, 4, B, "light_blue_wool")  # the first ledge, along the east wall
    room.fill(20, 1, 5, 21, 2, 6, "yellow_wool")  # and the step up to it
    for a, b, tall, tint in ((16, 8, 1, "red"), (17, 3, 1, "lime"), (11, 5, 2, "orange"), (8, 9, 1, "magenta"), (5, 2, 1, "yellow"), (13, 10, 1, "light_blue")):
        room.fill(a, 1, b, a + 1, tall, b + 1, tint + "_wool")
    for a, b in ((6, 6), (14, 2), (9, 2)):  # pillars that throw you back, like the wall behind them
        room.fill(a, 1, b, a, 3, b, "slime_block")
    room.fill(4, 1, B + 1, 17, 3, B + 1, "slime_block")
    room.fill(0, 10, 7, 3, 10, 8, "lime_wool")  # where the launch pad puts you: beside the fourth pad of the climb
    for k, (a1, b1, a2, b2, y) in enumerate(CLIMB):
        room.fill(a1, y - 1, b1, a2, y - 1, b2, BOUNCE[k % 6] + ("_wool" if y < 22 else "_concrete"))
    room.fill(0, 27, 0, 6, 27, 2, "yellow_concrete")  # the top
    room.fill(0, 27, 0, 0, 27, 2, "gold_block")
    room.put(0, 28, 1, "bell[attachment=floor,facing=east]")
    sign(20, 4, 46, "north", "Bouncy", "House")
    # the machine
    here, mall_ = box(0, TOP), f"x={X0},y={G},z={Z0},dx={N},dy={TOP},dz={N}"
    won = "execute if entity @a[tag=bwin] run "
    chain = [f"scoreboard players add @a[{here}] bump 0", "scoreboard players remove @a[scores={bump=1..}] bump 1",
             f"effect give @a[{here}] resistance 1 4 true",  # nothing hurts in here
             f"effect give @a[{box(1, 7)}] jump_boost 1 2 true", f"effect give @a[{box(8, 15)}] jump_boost 1 1 true", f"effect give @a[{box(16, 21)}] jump_boost 1 0 true",
             f"effect give @a[{box(1, 1.5, 0, 5, 1, 6)}] levitation 1 12 true"]
    for dx, dz in ((1, 0), (-1, 0), (0, 1), (0, -1)):
        chain.append(f"execute as @a[{here},scores={{bump=0}}] at @s if block ~{dx * 0.7} ~0.5 ~{dz * 0.7} slime_block run "
                     f"summon wind_charge ~{dx * 0.3} ~0.05 ~{dz * 0.3} {{Motion:[{dx}.0,-0.5,{dz}.0]}}")  # low, so that it lifts as well
    chain += [f"execute as @a[{here},scores={{bump=0}}] at @s if entity @e[type=wind_charge,distance=..3] run scoreboard players set @s bump 12",
              f"tag @a[tag=bwon,{box(1, 2)}] remove bwon",  # back on the floor, you may win again
              f"execute as @a[scores={{rung=1..}},tag=!bwon,{box(27, 30, 0, 0, 8, 4)}] run tag @s add bwin",
              "scoreboard players set @a[scores={rung=1..}] rung 0",
              won + f"store result score #egg bounce run random value 0..{len(EGGS) - 1}"]
    chain += [f"execute if score #egg bounce matches {k} run give @a[tag=bwin] {egg}_spawn_egg" for k, egg in enumerate(EGGS)]
    chain += [won + f'title @a[{mall_}] title {{text:"We have a winner!",color:"gold"}}',
              won + 'tellraw @a [{text:"We have a winner! ",color:"gold"},{selector:"@a[tag=bwin]"}]',
              won + f"execute as @a[{mall_}] at @s run playsound ui.toast.challenge_complete master @s ~ ~ ~ 1 1",
              won + f"summon firework_rocket {room.centre(13, TOP + 2, 6)} " + '{LifeTime:15,FireworksItem:{id:firework_rocket,components:{fireworks:{explosions:[{shape:large_ball,colors:[I;16766720,16711935]}]}}}}',
              "scoreboard players set #egg bounce -1", "tag @a[tag=bwin] add bwon", "tag @a[tag=bwin] remove bwin"]
    c.extend(["scoreboard objectives add bounce dummy", "scoreboard objectives add bump dummy", "scoreboard objectives add rung minecraft.custom:minecraft.bell_ring",
              "scoreboard players set #egg bounce -1"])
    room.fill(0, -4, 0, 13, -2, 5, "stone")
    room.rack(chain, (1, -3, 1), "east", "south", 12, power=True)
    c.append("gamerule command_block_output false")
    c.append(f"kill @e[type=item,{here}]")


def ench(**levels):
    return "[enchantments={" + ",".join(f'"minecraft:{k}":{v}' for k, v in levels.items()) + "}]"


def tipped(name, effect=None, color=0, more=""):
    """A tipped arrow: of a potion, or with an effect and a name of its own."""
    if effect is None:
        return f'tipped_arrow[potion_contents={{potion:"minecraft:{name}"}}]'
    return f'tipped_arrow[potion_contents={{custom_color:{color},custom_effects:[{effect}]}},item_name="{name}"{more}]'


BOOM = tipped("Boom arrow", '{id:"minecraft:glowing",duration:20}', 16724016, ",custom_data={boom:1b}")  # the range's machine makes it explode
ROCKET = 'firework_rocket[fireworks={flight_duration:1,explosions:[{shape:"large_ball",colors:[I;16724016,16766720]}]}]'
# The firing range's three chests: (the sample framed above it, its stock as (item, count, stacks)).
ARMS = [
    ("bow", [("bow", 1, 3), ("bow" + ench(power=5), 1, 1), ("bow" + ench(flame=1, punch=2), 1, 1), ("bow" + ench(infinity=1), 1, 1), ("crossbow", 1, 3),
             ("crossbow" + ench(multishot=1), 1, 1), ("crossbow" + ench(piercing=4), 1, 1), ("crossbow" + ench(quick_charge=3), 1, 2),
             ("trident" + ench(loyalty=3), 1, 2), ("shield", 1, 2)]),
    ("spectral_arrow", [("arrow", 64, 8), ("spectral_arrow", 64, 2), (tipped("poison"), 64, 1), (tipped("slowness"), 64, 1), (tipped("harming"), 64, 1),
                        (tipped("Floaty arrow", '{id:"minecraft:levitation",duration:100,amplifier:2}', 13434879), 64, 1),
                        (tipped("Wither arrow", '{id:"minecraft:wither",duration:200,amplifier:1}', 3355443), 64, 1), (BOOM, 64, 3)]),
    ("tnt", [(ROCKET, 64, 4), ("wind_charge", 64, 2), ("tnt", 64, 2), ("flint_and_steel", 1, 2), ("fire_charge", 64, 1), ("snowball", 16, 3), ("egg", 16, 2),
             ('splash_potion[potion_contents={potion:"minecraft:harming"}]', 1, 4)]),
]
RANGE = 84  # the firing range's far end, as u: the room runs out of the mall's east wall (u 60) to here
# Its targets, as (u, v): each on a post, a lamp over it that lights when it is hit. Three more are in the backstop and one hangs.
TARGETS = [(50, 49), (54, 54), (58, 58), (62, 51), (66, 56), (70, 49), (75, 53), (79, 57)]


def firing_range():
    """The south-east shop, u 34..59 and v 48..59, and on out of the mall to u RANGE. A lobby at the mall's floor, with the
    chests and the firing line; beyond the line the floor is one lower, with targets to the far wall. Every hit is counted.
    Downrange is lined with barrier (walls, ceiling, far end, and the floor you stand on, over the one you see), so only
    what stands in it can be destroyed; Reset puts back a copy of the whole room, kept under it, chests full."""
    v1, v2 = 48, 59
    room = f"x={X0+34},y={G},z={Z0+v1},dx={RANGE-34},dy=5,dz={v2-v1}"
    c.append(f"kill @e[tag=range,x={X0+33},y={G-9},z={Z0+47},dx={RANGE-32},dy=16,dz=13]")
    c.append(f"kill @e[type=item,{room}]")
    # the ground east of the mall is a hill: cut it back from where the room goes, and from over it
    x1, z1, x2, z2 = X0 + 61, Z0 + v1 - 4, X0 + RANGE + 4, Z0 + v2 + 5
    c.extend(kit.fills(x1, G + 1, z1, x2, G + 18, z2, "air"))
    for tag in ("#minecraft:leaves", "#minecraft:logs"):
        c.extend(kit.fills(x1, G + 19, z1, x2, G + 32, z2, f"air replace {tag}"))
    c.extend(kit.fills(x1, G, z1, x2, G, z2, "grass_block"))
    # the shell of the part outside, as the mall is built: wall, trim at its foot, a blue band, a roof and a parapet
    fill(61, -2, v1 - 1, RANGE + 1, 6, v2 + 1, WALL)
    fill(61, 1, v1 - 1, RANGE + 1, 1, v2 + 1, TRIM)
    fill(61, 6, v1 - 1, RANGE + 1, 6, v2 + 1, "light_blue_concrete")
    fill(61, 6, v1, RANGE, 6, v2, "smooth_stone")
    fill(61, 7, v1 - 1, RANGE + 1, 7, v2 + 1, TRIM)
    fill(61, 7, v1, RANGE, 7, v2, "air")
    # no windows: the shop front, and the high windows of the outer walls; then the room itself, through the mall's east wall
    fill(34, 1, RING + 34, 46, 4, RING + 34, WALL)
    fill(35, 4, N, 57, 5, N, WALL)
    fill(N, 4, 48, N, 5, 57, WALL)
    fill(34, 1, v1, RANGE, 5, v2, "air")
    fill(39, 1, RING + 34, 41, 3, RING + 34, "air")
    sign(40, 4, RING + 33, "north", "Firing", "Range")
    fill(34, -9, v1, 59, -2, v2, "dirt")  # where the old copy and rack were
    fill(34, -1, v1, 45, 0, v2, "gray_concrete")  # the lobby's floor, at the mall's level
    fill(45, 0, v1, 45, 0, v2, "yellow_concrete")  # the firing line: its edge
    fill(46, 0, v1, RANGE, 0, v2, "air")  # beyond it the floor is one lower
    fill(46, -2, v1, RANGE, -2, v2, "gray_concrete")
    for u in range(50, RANGE, 5):
        fill(u, -2, v1, u, -2, v2, "white_concrete")
    fill(46, -1, v1, RANGE, 5, v2, "barrier")  # the lining: only downrange
    fill(46, 0, v1 + 1, RANGE - 1, 4, v2 - 1, "air")
    for u in range(36, RANGE, 4):
        for v in (50, 54, 57):
            put(u, 4, v, "light[level=15]")
    # the weapons wall, on the right as you come in: three chests, with frames over them
    put(34, -6, 51, "oak_sign")  # the score is written here, which turns it into text, and copied to the display
    for k, (sample, items) in enumerate(ARMS):
        put(34, 1, 53 + k, "chest[facing=east,type=single]")
        slots = [(item, count) for item, count, stacks in items for _ in range(stacks)]
        c.extend(f"item replace block {pos(34, 1, 53 + k)} container.{n} with {item} {count}" for n, (item, count) in enumerate(slots))
    shown = {49: "crossbow", 50: "trident", 51: "shield", 53: "bow", 54: "spectral_arrow", 55: "tnt", 56: "firework_rocket", 57: "wind_charge", 58: "target"}
    for v, item in shown.items():
        c.append("summon item_frame %s {Facing:5b,Fixed:1b,Invulnerable:1b,Tags:[range],Item:{id:%s}}" % (pos(34, 3, v), item))
    # the firing line: a bench along the edge, in three lanes
    fill(45, 1, v1, 45, 1, v2, "spruce_slab")
    for v in (52, 55):
        fill(43, 1, v, 45, 3, v, "gray_concrete")
    # downrange: a backstop of hay, and the targets
    fill(RANGE - 1, 0, v1 + 1, RANGE - 1, 4, v2 - 1, "hay_block")
    fill(77, 0, 49, 80, 1, 50, "oak_planks")  # a hut to blow up
    fill(78, 0, 49, 79, 0, 50, "tnt")
    fill(77, 2, 49, 80, 2, 50, "oak_slab")
    spots = [(RANGE - 1, 2, v) for v in (50, 53, 57)] + [(u, 2, v) for u, v in TARGETS] + [(60, 3, 53)]
    for u, v in TARGETS:
        fill(u, 0, v, u, 1, v, "spruce_fence")
        put(u, 3, v, "redstone_lamp")
    put(60, 4, 53, "iron_chain")
    for spot in spots:
        put(*spot, "target")
    dummies = ["summon armor_stand %s {Tags:[range,dummy],Rotation:[90f,0f],equipment:{head:{id:carved_pumpkin},chest:{id:leather_chestplate}}}"
               % mall.centre(u, 0, v) for u, v in ((52, 52), (64, 54), (73, 50))]
    # the score, hung over the firing line, and the Reset button, straight across from the door
    c.append("summon text_display %s {Tags:[range,range_score],Rotation:[90f,0f],transformation:{translation:[0f,0f,0f],scale:[4f,4f,4f],"
             "left_rotation:[0f,0f,0f,1f],right_rotation:[0f,0f,0f,1f]},text:\"0\",background:0}" % mall.centre(50, 3, 53))
    button, note = pos(40, 2, 59), pos(34, -6, 51)
    put(40, 2, 59, "stone_button[face=wall,facing=north]")
    sign(40, 3, 59, "north", "", "Reset")
    # the copy that Reset puts back: the room and its walls, taken now, before anything is in it but blocks
    box, low = (33, -2, 47, RANGE + 1, 6, 60), -20
    c.append(f"clone {pos(*box[:3])} {pos(*box[3:])} {pos(box[0], box[1] + low, box[2])}")
    restock = f"clone {pos(box[0], box[1] + low, box[2])} {pos(box[3], box[4] + low, box[5])} {pos(*box[:3])}"
    c.extend(dummies)
    down = f"x={X0+46},y={G},z={Z0+v1},dx={RANGE-46},dy=5,dz={v2-v1}"
    boom = f"@e[type=arrow,{down},nbt={{inGround:1b,item:{{components:{{\"minecraft:custom_data\":{{boom:1b}}}}}}}}]"
    chain = [f"execute at {boom} run summon tnt ~ ~ ~", f"kill {boom}"]  # a Boom arrow that has landed downrange explodes
    for n, spot in enumerate(spots):  # a target giving any power has been hit; one that is gone has not
        chain += [f"execute store success score #t{n} range unless block {pos(*spot)} target[power=0]",
                  f"execute if score #t{n} range matches 1 if score #o{n} range matches 0 if block {pos(*spot)} target run scoreboard players add #hits range 1",
                  f"scoreboard players operation #o{n} range = #t{n} range"]
    was = "execute if score #rs range matches 1 run "  # the button has just been pressed
    chain += [f"execute store success score #press range if block {button} stone_button[powered=true]",
              "execute store success score #rs range if score #press range > #pressed range",  # one test, so that it is written every tick
              was + "scoreboard players set #hits range 0", was + restock,
              was + f"execute as @e[type=!player,type=!item_frame,type=!text_display,{room}] at @s run tp @s ~ -300 ~",
              was + "kill @e[type=!player,y=-400,dy=150]"] + [was + q for q in dummies] + \
             [was + f"playsound block.anvil.use block @a {button} 1 1.4",
              "scoreboard players operation #pressed range = #press range",
              f"execute unless score #hits range = #seen range if score #hits range matches 1.. run playsound block.bell.use block @a {mall.centre(45, 2, 53)} 1 1.6",
              "execute unless score #hits range = #seen range run data merge block %s {front_text:{messages:[{score:{name:\"#hits\",objective:\"range\"}},\"\",\"\",\"\"]}}" % note,
              f"execute unless score #hits range = #seen range run data modify entity @e[tag=range_score,limit=1] text set from block {note} front_text.messages[0]",
              "scoreboard players operation #seen range = #hits range"]
    c.extend(["scoreboard objectives add range dummy", "scoreboard players set #hits range 0", "scoreboard players set #seen range -1", "scoreboard players set #pressed range 0"])
    c.extend(f"scoreboard players set #o{n} range 0" for n in range(len(spots)))
    fill(35, -5, 49, 47, -3, 55, "stone")
    mall.rack(chain, (36, -3, 50), "east", "south", 12, power=True)
    c.append("gamerule command_block_output false")


# The Upsizer's wall: a row of nine buttons for each of these, top row first: the attribute, then what it is
# multiplied by from the smallest button to the biggest. The middle is the mob's own.
MORPH = [("scale", (0.125, 0.25, 0.5, 0.75, 1, 1.5, 2, 3, 4)),
         ("movement_speed", (0.1, 0.25, 0.5, 0.75, 1, 1.5, 2, 3, 5)),
         ("jump_strength", (0, 0.25, 0.5, 0.75, 1, 1.5, 2, 3, 4)),
         ("step_height", (0, 0.25, 0.5, 0.75, 1, 2, 3, 5, 8)),
         ("gravity", (0.1, 0.25, 0.5, 0.75, 1, 1.5, 2, 3, 5)),
         ("safe_fall_distance", (0, 0.25, 0.5, 0.75, 1, 2, 4, 10, 100))]
MTOP = 13  # the Upsizer's roof
LAMPS = ((50, 21), (57, 21), (50, 25), (57, 25), (53, 23))  # the lamps in the pen's roof, as u, v


def upsizer():
    """The east side's north shop, u 48..59, v 14..26, its roof raised: a wall of buttons, and a pen for what is to be changed."""
    fill(47, 6, 13, 60, MTOP, 27, WALL)
    fill(47, MTOP, 13, 60, MTOP, 27, "smooth_stone")
    fill(60, 6, 13, 60, 6, 27, "light_blue_concrete")
    fill(48, 1, 14, 59, MTOP - 1, 26, "air")
    fill(48, 0, 14, 59, 0, 19, "smooth_stone")
    fill(48, 0, 20, 59, 0, 26, "polished_deepslate")
    fill(51, 0, 22, 56, 0, 24, "iron_block")
    fill(47, 1, 14, 47, 4, 26, GLASS)  # the front: the doorway moves north, to the half with the controls
    fill(47, 1, 16, 47, 3, 18, "air")
    fill(47, 7, 15, 47, MTOP - 2, 25, GLASS)
    sign(46, 4, 17, "west", "The", "Upsizer")
    for u, v in ((50, 21), (57, 21), (50, 25), (57, 25), (53, 23), (53, 16)):  # no skylight: the sun would burn the undead in the pen
        put(u, MTOP, v, "sea_lantern")
    for u in (50, 57):
        for v in (17, 21, 25):
            put(u, 5, v, "light[level=15]")
    # the pen: glass across the room, a double door in it, and the barn door in the back wall
    fill(48, 1, 19, 59, MTOP - 1, 19, GLASS)
    # the pen is metal: iron for its three walls and roof (the mall side has no glass), a striped foot, rods overhead
    fill(47, 1, 19, 47, MTOP - 1, 27, "iron_block")
    fill(48, 1, 27, 60, MTOP - 1, 27, "iron_block")
    fill(60, 1, 19, 60, MTOP - 1, 26, "iron_block")
    fill(48, MTOP, 20, 59, MTOP, 26, "iron_block")
    for u in range(48, 60):
        stripe = ("yellow" if u % 2 else "black") + "_concrete"
        put(u, 1, 19, stripe)
        put(u, 1, 27, stripe)
    for v in range(20, 27):
        put(47, 1, v, ("yellow" if v % 2 else "black") + "_concrete")
    for u, v in LAMPS:
        put(u, MTOP, v, "sea_lantern")
    for u in (51, 56):
        for v in (21, 25):
            put(u, MTOP - 1, v, "end_rod[facing=down]")
    fill(51, 1, 19, 56, 3, 19, "iron_block")  # a pair of iron doors in an iron frame, a button on each side
    doors = [(u, y, f"iron_door[half={half},facing=south,hinge={hinge}") for u, hinge in ((53, "left"), (54, "right")) for y, half in ((1, "lower"), (2, "upper"))]
    for u, y, door in doors:
        put(u, y, 19, door + "]")
    put(51, 2, 18, "stone_button[face=wall,facing=north]")
    put(51, 2, 20, "stone_button[face=wall,facing=south]")
    put(61, 3, 24, "air")  # the banner that hung where the barn door is
    barn = f"{pos(60, 1, 20)} {pos(60, 8, 26)}"
    c.append(f"fill {barn} iron_block")
    for y in range(1, 10):  # a striped frame round the hangar door
        stripe = ("yellow" if y % 2 else "black") + "_concrete"
        put(60, y, 19, stripe)
        put(60, y, 27, stripe)
    for v in range(20, 27):
        put(60, 9, v, ("yellow" if v % 2 else "black") + "_concrete")
    hazard = lambda k: ("yellow" if k % 2 else "black") + "_concrete"
    for y in range(1, MTOP + 1):  # and the same stripes up every corner of the pen and round its top, which shows over the mall's roof
        for u, v in ((47, 19), (47, 27), (60, 19), (60, 27)):
            put(u, y, v, hazard(y))
    for u in range(48, 60):
        put(u, MTOP, 19, hazard(u))
        put(u, MTOP, 27, hazard(u))
    for v in range(20, 27):
        put(47, MTOP, v, hazard(v))
        put(60, MTOP, v, hazard(v))
    # a catwalk of grating along the glass, up a ladder at the back: the top buttons in reach, the pen below
    fill(48, 4, 17, 58, 4, 18, "waxed_copper_grate")
    put(59, 4, 17, "waxed_copper_grate")
    fill(59, 1, 18, 59, 4, 18, "ladder[facing=west]")
    blever, bout = pos(59, 2, 17), pos(61, 2, 19)  # the hangar door's buttons: by the other controls, and outside on its frame
    put(59, 2, 17, "stone_button[face=wall,facing=west]")
    put(61, 2, 19, "stone_button[face=wall,facing=east]")
    fill(60, 1, 17, 60, 3, 17, "lime_concrete")  # the two levers that matter, side by side, on colour: green the door, red the change
    fill(60, 1, 16, 60, 3, 16, "red_concrete")
    # the wall: a lever and nine buttons to a row, and the one lever that does it
    fill(48, 1, 14, 59, MTOP - 1, 14, "gray_concrete")
    for y, name in zip(range(6, 0, -1), ("Size", "Speed", "Jump", "Step", "Gravity", "Fall")):  # MORPH's rows, in plain black
        sign(48, y, 15, "south", "", name, glow=False)
    sign(59, 3, 16, "west", "", "TRANSMOGRIFY", glow=False)
    sign(59, 3, 17, "west", "", "DOOR", glow=False)
    reset = pos(59, 2, 15)
    fill(60, 1, 15, 60, 3, 15, "yellow_concrete")
    put(59, 2, 15, "stone_button[face=wall,facing=west]")
    sign(59, 3, 15, "west", "", "RESET", glow=False)
    for y in range(1, 7):
        put(49, y, 15, "lever[face=wall,facing=south]")
        for k in range(9):
            put(50 + k, y, 15, "stone_button[face=wall,facing=south]")
    go = pos(59, 2, 16)
    put(59, 2, 16, "lever[face=wall,facing=west]")
    pen = f"x={X0+48},y={G+1},z={Z0+20},dx=11,dy={MTOP-2},dz=6"
    has = "execute if score %s morph matches %s "
    chain = []
    for r, (attr, by) in enumerate(MORPH):
        y = 6 - r
        chain += [f"execute if block {pos(50 + k, y, 15)} stone_button[powered=true] run scoreboard players set #s{r} morph {k}" for k in range(9)]
        # what the row shows: its choice while its lever is on, nothing while off; drawn again when that changes
        chain += [f"scoreboard players set #v{r} morph -1",
                  f"execute if block {pos(49, y, 15)} lever[powered=true] run scoreboard players operation #v{r} morph = #s{r} morph",
                  f"execute store success score #c{r} morph unless score #v{r} morph = #o{r} morph",
                  has % (f"#c{r}", 1) + f"run fill {pos(50, y, 14)} {pos(53, y, 14)} purple_concrete",
                  has % (f"#c{r}", 1) + f"run setblock {pos(54, y, 14)} yellow_concrete",
                  has % (f"#c{r}", 1) + f"run fill {pos(55, y, 14)} {pos(58, y, 14)} green_concrete"]
        chain += [has % (f"#c{r}", 1) + f"if score #v{r} morph matches {k} run setblock {pos(50 + k, y, 14)} " +
                  ("pearlescent_froglight" if k < 4 else "verdant_froglight" if k > 4 else "ochre_froglight") for k in range(9)]
        chain.append(f"scoreboard players operation #o{r} morph = #v{r} morph")
    # Transmogrify: each row that is on changes everything in the pen, as a modifier, so that the middle is each mob's own
    chain.append(f"execute store success score #go morph if block {go} lever[powered=true]")
    for r, (attr, by) in enumerate(MORPH):
        act = has % ("#go", 1) + f"if score #v{r} morph matches %s as @e[{pen}] run attribute @s minecraft:{attr} modifier "
        chain.append(act % "0.." + f"remove m:{r}")
        chain += [act % k + f"add m:{r} {f - 1:g} add_multiplied_total" for k, f in enumerate(by) if f != 1]
    chain += [has % ("#go", 1) + f"at @e[type=!item,{pen}] run particle poof ~ ~1 ~ 0.6 1 0.6 0.05 40",
              has % ("#go", 1) + f"run playsound block.beacon.power_select block @a {go} 1 1.3",
              has % ("#go", 1) + f"run setblock {go} lever[face=wall,facing=west]",
              f"execute store success score #p morph if block {blever} stone_button[powered=true]",
              f"execute unless score #b morph = #ob morph run playsound block.iron_door.open block @a {pos(59, 3, 23)} 2 0.5",
              "scoreboard players operation #ob morph = #b morph",
              # the pen's doors: either button opens both for three seconds (strict, or each half would copy the other and stay as it was)
              f"execute if block {pos(51, 2, 18)} stone_button[powered=true] run scoreboard players set #pd morph 61",
              f"execute if block {pos(51, 2, 20)} stone_button[powered=true] run scoreboard players set #pd morph 61",
              "execute if score #pd morph matches 1.. run scoreboard players remove #pd morph 1"] + \
             [f"execute if score #pd morph matches 60 run setblock {pos(u, y, 19)} {door},open=true] strict" for u, y, door in doors] + \
             [f"execute if score #pd morph matches 1 run setblock {pos(u, y, 19)} {door}] strict" for u, y, door in doors] + [
              # the door slides: #d runs up to 16 while the lever is on and back down while off, and the leaves part from the middle
              "execute if score #b morph matches 1 if score #d morph matches ..15 run scoreboard players add #d morph 1",
              "execute if score #b morph matches 0 if score #d morph matches 1.. run scoreboard players remove #d morph 1"]
    for k in range(4):
        for v in {23 - k, 23 + k}:
            col = f"{pos(60, 1, v)} {pos(60, 8, v)}"
            chain += [f"execute if score #d morph matches {4 * k + 4}.. run fill {col} air replace iron_block",
                      f"execute if score #d morph matches ..{4 * k + 3} run fill {col} iron_block replace air"]
    # RESET: every row's lever off, and its choice back to the middle
    chain.append(f"execute if block {reset} stone_button[powered=true] run fill {pos(49, 1, 15)} {pos(49, 6, 15)} lever[face=wall,facing=south]")
    chain += [f"execute if block {reset} stone_button[powered=true] run scoreboard players set #s{r} morph 4" for r in range(6)]
    # lightning in the pen when it is done, from a second rack: thunder, and a second of sparks, flashes and flickering lamps (#fx runs 20 to -1)
    mid = mall.centre(53, 5, 23)
    fx = "execute if score #fx morph matches 0.. if score #fq morph matches %d run "
    flash = [has % ("#go", 1) + "run scoreboard players set #fx morph 20",
              has % ("#go", 1) + f"run playsound entity.lightning_bolt.thunder block @a {mid} 1 1.3",
              has % ("#go", 1) + f"run playsound entity.lightning_bolt.impact block @a {mid} 1 1",
              "scoreboard players set #four morph 4",
              "scoreboard players operation #fq morph = #fx morph",
              "scoreboard players operation #fq morph %= #four morph"]
    flash += [fx % 2 + f"setblock {pos(u, MTOP, v)} iron_block" for u, v in LAMPS] + [fx % 0 + f"setblock {pos(u, MTOP, v)} sea_lantern" for u, v in LAMPS]
    flash += [fx % 2 + f"particle electric_spark {mid} 5 4 3 0.5 300 force",
              fx % 0 + f"particle flash{{color:[1.0,1.0,1.0,1.0]}} {mid} 4 3 2 0 6 force",
              "execute if score #fx morph matches 0.. run scoreboard players remove #fx morph 1",
              # the hangar door: a press of either button (#p, the inside one read by the first rack) opens it or shuts it (#b)
              f"execute if block {bout} stone_button[powered=true] run scoreboard players set #p morph 1",
              "execute if score #p morph matches 1 if score #op morph matches 0 run scoreboard players add #b morph 1",
              "execute if score #b morph matches 2.. run scoreboard players set #b morph 0",
              "scoreboard players operation #op morph = #p morph"]
    c.append("scoreboard objectives add morph dummy")
    c.extend(f"scoreboard players set #s{r} morph 4" for r in range(6))
    c.extend(f"scoreboard players set #o{r} morph -2" for r in range(6))
    c.extend(["scoreboard players set #ob morph 0", "scoreboard players set #d morph 0", "scoreboard players set #pd morph 0",
              "scoreboard players set #b morph 0", "scoreboard players set #op morph 0", "scoreboard players set #fx morph -1"])
    rows = -(-len(chain) // 12)
    assert rows <= 21, "the Upsizer's command blocks would come up through the floor"
    fill(47, -24, 13, 60, -1, 15, "stone")
    mall.rack(chain, (48, -22, 14), "east", "up", 12, power=True)
    mall.rack(flash, (48, -22, 15), "east", "up", 12, power=True)  # a rack of its own beside the first, which is full
    c.append("gamerule command_block_output false")


FIELD = (855, 280, 900, 307)  # the proving ground behind the Upsizer's hangar door, cut into the hill: x1, z1, x2, z2


def field():
    """A level field east of the mall, with wooden things of every size to try a changed mob (or yourself) on."""
    x1, z1, x2, z2 = FIELD
    y = G + 1  # the first block over the grass
    c.extend(kit.fills(x1, y, z1, x2, G + 18, z2, "air"))
    c.extend(kit.fills(x1, G, z1, x2, G, z2, "grass_block"))
    for tag in ("#minecraft:leaves", "#minecraft:logs"):  # the tops of trees whose trunks went with the hill
        c.extend(kit.fills(x1, G + 19, z1, x2, G + 32, z2, f"air replace {tag}"))
    for tag in ("#minecraft:dirt", "#minecraft:base_stone_overworld"):  # the cut faces of the hill, in stone brick
        c.extend(kit.fills(x1 + 4, y, z1 - 1, x2 + 1, G + 18, z1 - 1, f"stone_bricks replace {tag}"))
        c.extend(kit.fills(x1 + 4, y, z2 + 1, x2 + 1, G + 18, z2 + 1, f"stone_bricks replace {tag}"))
        c.extend(kit.fills(x2 + 1, y, z1, x2 + 1, G + 18, z2, f"stone_bricks replace {tag}"))
    c.append(f"fill {x1} {y} {z2+1} {x1+3} {y} {z2+1} oak_fence")  # the strip along the mall goes on south to its east entrance
    c.append(f"setblock {x1+1} {y} {z2+1} oak_fence_gate[facing=south]")
    for x, z in ((x1 + 6, z1 + 1), (x2 - 1, z1 + 1), (x1 + 6, z2 - 1), (x2 - 1, z2 - 1), ((x1 + x2) // 2, z1 + 1), ((x1 + x2) // 2, z2 - 1)):
        c.extend([f"fill {x} {y} {z} {x} {y+3} {z} oak_fence", f"setblock {x} {y+4} {z} lantern"])
    box = lambda a, h, b, a2, h2, b2, block: c.append(f"fill {x1+a} {G+h} {z1+b} {x1+a2} {G+h2} {z1+b2} {block}")
    # a sprint track along the north side, a post every ten
    box(6, 0, 2, 44, 0, 3, "white_concrete")
    for a in range(6, 45, 10):
        box(a, 0, 2, a, 0, 3, "red_concrete")
        box(a, 1, 1, a, 2, 1, "oak_log")
    # steps that get taller: half a block, one, two, three, five, seven, ten
    box(11, 1, 6, 13, 1, 9, "oak_slab")
    for k, top in enumerate((1, 2, 3, 5, 7, 10)):
        box(14 + 3 * k, 1, 6, 16 + 3 * k, top, 9, "oak_planks")
    # hurdles: walls one, two, three, four and six high
    for k, top in enumerate((1, 2, 3, 4, 6)):
        box(11 + 6 * k, 1, 12, 11 + 6 * k, top, 15, "spruce_planks")
    # platforms two up, the gaps between them one, two, three and four wide
    a = 11
    for gap in (1, 2, 3, 4, 0):
        box(a, 1, 18, a + 1, 2, 19, "dark_oak_planks")
        a += 2 + gap
    # a wall with holes one, two, three and five across, to try a size on
    box(33, 1, 21, 33, 8, 27, "birch_planks")
    box(33, 1, 16, 33, 8, 20, "birch_planks")
    for b, w in ((27, 1), (24, 2), (20, 3)):
        box(33, 1, b - w + 1, 33, w, b, "air")
    box(33, 1, 11, 33, 8, 15, "birch_planks")
    box(33, 1, 11, 33, 5, 15, "air")
    box(33, 6, 11, 33, 8, 15, "birch_planks")
    # towers to jump from: five, ten and twenty up, a ladder on each
    for k, top in enumerate((5, 10, 20)):
        a, b = 39, 24 - 6 * k
        box(a, 1, b, a + 1, top, b + 1, "stripped_oak_log")
        box(a - 1, top, b - 1, a + 2, top, b + 2, "oak_planks")
        box(a - 1, 1, b, a - 1, top - 1, b, "ladder[facing=west]")
        box(a - 1, top, b, a - 1, top, b, "ladder[facing=west]")


PARTS = [site, shell, color, garden, workshop, petstore, bouncy, firing_range, upsizer, field]

if __name__ == "__main__":
    kit.build(PARTS, c, timeout=1200, load=["%d %d %d %d" % SITE, "%d %d %d %d" % (X0 + 61, Z0 + 44, X0 + RANGE + 4, Z0 + 64), "%d %d %d %d" % (FIELD[0], FIELD[1] - 1, FIELD[2] + 1, FIELD[3] + 1)])  # the site is kept loaded while building, so it works from anywhere
