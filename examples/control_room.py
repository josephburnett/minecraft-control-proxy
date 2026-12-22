"""Build the Control Room behind the house: switches for the world's automatic features.

    make script NAME=control_room     build it, or rebuild it after changing FEATURES

The north wall of the front room is a console with six switch positions. Each has a
lever, a lamp that is lit while the feature is on, and a name plate. Behind the glass,
each position has a rack of up to 36 command blocks that run every tick while its lever
is on. The racks sit in chunks that are kept loaded, so a feature works for everyone,
everywhere, with nothing running outside the world.

To add a feature, give it a free slot in FEATURES and run this again. A rebuild resets
every lever to the state given here.
"""
import sys

from mcs import MC

X0, X1, Z0, Z1 = 586, 600, 290, 305  # outer walls
F, TOP = 64, 71  # floor and roof blocks
WALL = 297  # the console wall; racks are north of it, the front room south
SLOTS = [588, 590, 592, 594, 596, 598]
RADIUS = 16
HOSTILE = """
    zombie husk drowned zombie_villager skeleton stray bogged parched creeper spider cave_spider
    witch slime phantom silverfish endermite pillager vindicator evoker ravager vex guardian
    elder_guardian breeze warden hoglin zoglin piglin_brute shulker creaking blaze ghast
    magma_cube wither_skeleton
    """.split()

FEATURES = {
    # slot: (two lines for the name plate, on when built, the commands run every tick while on)
    0: (("Mob guard", "diamond helmet"), True, [
        # hostile mobs die within RADIUS of anyone wearing a diamond helmet; `specimen`s are spared
        "tag @a remove mob_guard",
        "execute as @a if items entity @s armor.head minecraft:diamond_helmet run tag @s add mob_guard",
    ] + [f"execute at @a[tag=mob_guard] run kill @e[type={k},tag=!specimen,distance=..{RADIUS}]" for k in HOSTILE]),
}
CHEST = [("map", 16), ("compass", 4), ("recovery_compass", 1), ("clock", 2), ("spyglass", 1), ("lodestone", 2),
         ("paper", 32), ("white_banner", 4), ("writable_book", 1), ("torch", 64)]


def shell():
    c = [
        f"fill {X0-1} {F+1} {Z0-1} {X1+1} {TOP+8} {Z1+1} air",
        f"fill {X0-1} {F} {Z0-1} {X1+1} {F} {Z1+1} grass_block replace dirt",
        f"fill {X0} {F-3} {Z0} {X1} {F-1} {Z1} stone_bricks replace #minecraft:replaceable",
        f"fill {X0} {F} {Z0} {X1} {TOP} {Z1} polished_andesite hollow",
        f"fill {X0} {F} {Z0} {X1} {F} {Z1} smooth_stone",
        f"fill {X0+1} {F} {Z0+1} {X1-1} {F} {WALL-1} polished_deepslate",
        f"fill {X0} {TOP} {Z0} {X1} {TOP} {Z1} deepslate_tiles",
        f"fill {X0-1} {TOP} {Z0-1} {X1+1} {TOP} {Z1+1} deepslate_tile_slab[type=top] replace air",
    ]
    for x in (X0, X1):
        for z in (Z0, Z1):
            c.append(f"fill {x} {F+1} {z} {x} {TOP-1} {z} polished_deepslate")
    for x in range(X0 + 3, X1 - 1, 4):  # ceiling lights
        for z in range(Z0 + 3, Z1 - 1, 4):
            c.append(f"setblock {x} {TOP} {z} sea_lantern")
    # windows, the door, the way in through the yard fence
    c += [
        f"fill {X0+2} {F+2} {Z1} {X0+5} {F+3} {Z1} glass",
        f"fill {X1-5} {F+2} {Z1} {X1-2} {F+3} {Z1} glass",
        f"fill {X0} {F+2} {WALL+2} {X0} {F+3} {Z1-2} glass",
        f"fill {X1} {F+2} {WALL+2} {X1} {F+3} {Z1-2} glass",
        f"setblock 593 {F+1} {Z1} spruce_door[half=lower,facing=north]",
        f"setblock 593 {F+2} {Z1} spruce_door[half=upper,facing=north]",
        f'setblock 593 {F+3} {Z1+1} spruce_wall_sign[facing=south]{{front_text:{{messages:["","Control","Room",""]}}}}',
        f"setblock 593 {F+2} {Z1+2} spruce_fence_gate[facing=south]",
        f"fill 593 {F+3} {Z1+2} 593 {F+4} {Z1+2} air",
        # a mast on the roof
        f"fill {X1-2} {TOP+1} {Z0+2} {X1-2} {TOP+5} {Z0+2} iron_bars",
        f"setblock {X1-2} {TOP+6} {Z0+2} lightning_rod",
    ]
    return c


def console():
    c = [
        f"fill {X0+1} {F+1} {WALL} {X1-1} {TOP-1} {WALL} glass",
        f"setblock {X1-1} {F+1} {WALL} spruce_door[half=lower,facing=north]",
        f"setblock {X1-1} {F+2} {WALL} spruce_door[half=upper,facing=north]",
    ]
    for slot, x in enumerate(SLOTS):
        name, on, chain = FEATURES.get(slot, (("Spare", ""), False, []))
        assert len(chain) <= 36, "a rack holds 36 command blocks"
        c.append(f"fill {x} {F+1} {Z0+1} {x} {TOP-1} {WALL-1} air")
        for i, command in enumerate(chain):  # the rack: columns of six, snaking north
            col, up = divmod(i, 6)[0], divmod(i, 6)[0] % 2 == 0
            y = F + 1 + (i % 6 if up else 5 - i % 6)
            facing = "north" if i % 6 == 5 else "up" if up else "down"
            kind = "repeating_command_block" if i == 0 else "chain_command_block"
            auto = 0 if i == 0 else 1  # the first block runs only while the lever powers it
            c.append(f"setblock {x} {y} {WALL-1-col} {kind}[facing={facing}]{{Command:'{command}',auto:{auto}b}}")
        text = '{front_text:{messages:["","%s","%s",""]}}' % name
        c += [
            f"setblock {x} {F+3} {WALL} polished_deepslate",
            f"setblock {x} {F+3} {WALL+1} spruce_wall_sign[facing=south]{text}",
            # A lever placed already on powers nothing until its block changes, so the block is
            # swapped under it once the lever and lamp are in place.
            f"setblock {x} {F+1} {WALL} smooth_stone",
            f"setblock {x} {F+1} {WALL+1} lever[face=wall,facing=south,powered={'true' if on else 'false'}]",
            f"setblock {x} {F+2} {WALL} redstone_lamp",
            f"setblock {x} {F+1} {WALL} polished_deepslate",
        ]
    return c


def furniture():
    book = ('lectern[facing=south,has_book=true]{Book:{id:"minecraft:written_book",count:1,components:{'
            '"minecraft:written_book_content":{title:"Control Room",author:"Claude",pages:['
            '"Each lever switches one feature. Its lamp is lit while on."]}}}}')
    c = [
        f"fill 590 {F+1} 301 596 {F+1} 301 polished_blackstone_slab[type=top]",
        f"setblock 593 {F+1} 301 {book}",
        f"setblock 587 {F+1} 299 chest[facing=east]",
        f"setblock 587 {F+1} 300 cartography_table",
        f'setblock 587 {F+3} 299 spruce_wall_sign[facing=east]{{front_text:{{messages:["","Maps and","navigation",""]}}}}',
    ]
    for x in (591, 595):
        c.append(f"setblock {x} {F+1} 302 spruce_stairs[facing=south]")
    for i, (item, n) in enumerate(CHEST):
        c.append(f"item replace block 587 {F+1} 299 container.{i} with {item} {n}")
    return c


commands = [f"forceload add {SLOTS[0]} {Z0} {SLOTS[-1]} {WALL}"] + shell() + console() + furniture()
commands += ["gamerule command_block_output false"]
assert max(map(len, commands)) <= 256, max(commands, key=len)
if "--dry" in sys.argv:
    print(len(commands), "commands")
    sys.exit()
m, bad = MC(), 0
for i in range(0, len(commands), 40):
    r = m.call("run_commands", {"commands": commands[i:i + 40], "quiet": True, "stop_on_error": False, "timeout_ms": 700})
    for x in r["results"]:
        out = str(x.get("output"))
        if not x["success"] and not any(ok in out for ok in ("No blocks were filled", "Could not set", "already set", "No chunks were")):
            bad += 1
            print("FAILED", x["command"][:100], out[:140])
print("built" if not bad else f"built, with {bad} failures")
