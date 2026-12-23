"""Build the Control Room behind the house: switches for the world's automatic features.

    make script NAME=control_room     build it, or rebuild it after changing FEATURES

The north wall of the front room is a console with six switch positions. Each has a
lever, a lamp that is lit while the feature is on, and a name plate. Behind the glass,
each position has a rack of up to 36 command blocks that run every tick while its lever
is on. The racks sit in chunks that are kept loaded, so a feature works for everyone,
everywhere, with nothing running outside the world.

"Refill house" copies each barrel on the stock shelf (south wall) into its container in
the house, replacing what that container held. Change a barrel and the next refill follows it.

To add a feature, give it a free slot in FEATURES and run this again. A rebuild resets
every lever to the state given here and every stock barrel to the STOCK list; to install
one switch and leave the rest alone:

    make script NAME=control_room ARGS=--switch=3
"""
import sys

from mcs import MC
from stadium import SITE as ARENA

X0, X1, Z0, Z1 = 586, 600, 290, 305  # outer walls
F, TOP = 64, 71  # floor and roof blocks
WALL = 297  # the console wall; racks are north of it, the front room south
DOOR = 303  # z of the entrance, in the east wall facing the station
SLOTS = [588, 590, 592, 594, 596, 598]
RADIUS = 16
HOSTILE = """
    zombie husk drowned zombie_villager skeleton stray bogged parched creeper spider cave_spider
    witch slime phantom silverfish endermite pillager vindicator evoker ravager vex guardian
    elder_guardian breeze warden hoglin zoglin piglin_brute shulker creaking blaze ghast
    magma_cube wither_skeleton
    """.split()


def ench(**levels):
    return "[enchantments={" + ",".join(f'"minecraft:{k}":{v}' for k, v in levels.items()) + "}]"


def potion(name):
    return f'potion[potion_contents={{potion:"minecraft:{name}"}}]'


ARMOR = ench(protection=4, unbreaking=3, mending=1)
PICK = ench(efficiency=5, unbreaking=3, mending=1)
# What the house's containers are refilled with: (name, where it is in the house, its stock).
# Each has a barrel on the stock shelf holding exactly this; "Refill house" copies shelf to house.
STOCK = [
    ("armor chest", (591, 66, 313), [
        ("diamond_helmet" + ARMOR, 1), ("diamond_chestplate" + ARMOR, 1), ("diamond_leggings" + ARMOR, 1),
        ("diamond_boots" + ench(protection=4, unbreaking=3, mending=1, feather_falling=4), 1),
        ("diamond_sword" + ench(sharpness=5, looting=3, unbreaking=3, mending=1), 1),
        ("bow" + ench(power=5, infinity=1, unbreaking=3), 1), ("arrow", 64), ("shield" + ench(unbreaking=3), 1),
        ("diamond_axe" + ench(sharpness=5, efficiency=5, unbreaking=3), 1),
        ("trident" + ench(loyalty=3, impaling=5, unbreaking=3), 1),
        ("iron_helmet", 1), ("iron_chestplate", 1), ("iron_leggings", 1), ("iron_boots", 1), ("iron_sword", 1),
        ("totem_of_undying", 1), ("totem_of_undying", 1), ("totem_of_undying", 1),
        ("netherite_sword" + ench(sharpness=5, looting=3, unbreaking=3, mending=1), 1),
        ("crossbow" + ench(quick_charge=3, multishot=1, unbreaking=3), 1), ("spectral_arrow", 64),
        ("elytra" + ench(unbreaking=3, mending=1), 1), ("firework_rocket", 64), ("firework_rocket", 64),
        ("turtle_helmet" + ench(respiration=3, aqua_affinity=1), 1)]),
    ("food chest", (593, 66, 313), [
        ("cooked_beef", 64), ("cooked_beef", 64), ("golden_carrot", 64), ("bread", 64), ("baked_potato", 64),
        ("cooked_chicken", 64), ("pumpkin_pie", 16), ("golden_apple", 64), ("enchanted_golden_apple", 2),
        ("cake", 1), ("milk_bucket", 1), ("honey_bottle", 8), ("cooked_porkchop", 64), ("cooked_salmon", 64),
        ("cookie", 64), ("melon_slice", 64), ("sweet_berries", 32), ("mushroom_stew", 1)]),
    ("tools barrel", (587, 66, 316), [
        ("diamond_pickaxe" + ench(efficiency=5, fortune=3, unbreaking=3, mending=1), 1),
        ("diamond_pickaxe" + ench(efficiency=5, silk_touch=1, unbreaking=3, mending=1), 1),
        ("diamond_shovel" + PICK, 1),
        ("diamond_hoe" + ench(efficiency=5, unbreaking=3), 1), ("shears", 1), ("flint_and_steel", 1),
        ("fishing_rod" + ench(luck_of_the_sea=3, lure=3, unbreaking=3), 1), ("water_bucket", 1), ("bucket", 2),
        ("compass", 1), ("clock", 1), ("spyglass", 1), ("oak_boat", 1), ("ender_pearl", 16), ("lead", 4), ("saddle", 1),
        ("netherite_pickaxe" + ench(efficiency=5, fortune=3, unbreaking=3, mending=1), 1),
        ("netherite_axe" + PICK, 1), ("netherite_shovel" + PICK, 1), ("lava_bucket", 1), ("minecart", 1),
        ("shulker_box", 1), ("shulker_box", 1), ("ender_chest", 2), ("white_bed", 1), ("crafting_table", 4),
        ("anvil", 1)]),
    ("building barrel", (587, 66, 317), [
        ("torch", 64), ("torch", 64), ("oak_log", 64), ("oak_planks", 64), ("cobblestone", 64), ("cobblestone", 64),
        ("stone_bricks", 64), ("glass", 64), ("ladder", 64), ("lantern", 16), ("oak_door", 4), ("scaffolding", 64),
        ("iron_ingot", 64), ("coal", 64), ("redstone", 64), ("diamond", 16),
        ("spruce_log", 64), ("spruce_planks", 64), ("stone", 64), ("smooth_stone", 64), ("bricks", 64),
        ("quartz_block", 64), ("deepslate_bricks", 64), ("glass_pane", 64), ("rail", 64), ("powered_rail", 64),
        ("redstone_block", 64)]),
    ("farming barrel", (587, 66, 318), [
        ("wheat_seeds", 64), ("carrot", 32), ("potato", 32), ("beetroot_seeds", 32), ("melon_seeds", 8),
        ("pumpkin_seeds", 8), ("bone_meal", 64), ("oak_sapling", 16), ("sugar_cane", 16), ("wheat", 64),
        ("egg", 16), ("experience_bottle", 64), ("book", 16), ("name_tag", 4),
        ("experience_bottle", 64), ("experience_bottle", 64)]),
    ("brewing stand 1", (594, 75, 314), [
        (potion("strength"), 1), (potion("swiftness"), 1), (potion("healing"), 1), ("nether_wart", 16), ("blaze_powder", 16)]),
    ("brewing stand 2", (595, 75, 314), [
        (potion("night_vision"), 1), (potion("fire_resistance"), 1), (potion("regeneration"), 1),
        ("glowstone_dust", 16), ("blaze_powder", 16)]),
    ("reagents barrel", (588, 74, 314), [
        ("nether_wart", 64), ("blaze_powder", 32), ("glass_bottle", 64), ("redstone", 64), ("glowstone_dust", 64),
        ("gunpowder", 32), ("spider_eye", 16), ("fermented_spider_eye", 16), ("ghast_tear", 8), ("magma_cream", 16),
        ("sugar", 32), ("rabbit_foot", 8), ("glistering_melon_slice", 16), ("phantom_membrane", 8),
        ("golden_carrot", 16), ("pufferfish", 8), ("dragon_breath", 8), ("lapis_lazuli", 64), ("book", 32)]),
]
SHELF = [(589 + i, F + 1, Z1 - 1) for i in range(len(STOCK))]  # the stock barrels, along the south wall

FEATURES = {
    # slot: (two lines for the name plate, on when built, runs once per switching on, the commands)
    # A feature runs every tick while its lever is on, or, if it runs once, each time the lever is switched on.
    0: (("Mob guard", "diamond helmet"), True, False, [
        # hostile mobs die within RADIUS of anyone wearing a diamond helmet; `specimen`s are spared
        "tag @a remove mob_guard",
        # ... but not in or around the battle stadium, where the mobs are the point
        "execute as @a if items entity @s armor.head minecraft:diamond_helmet positioned %d %d %d unless entity @s[distance=..100] run tag @s add mob_guard"
        % (ARENA[0], ARENA[2], ARENA[1]),
    ] + [f"execute at @a[tag=mob_guard] run kill @e[type={k},tag=!specimen,distance=..{RADIUS}]" for k in HOSTILE]),
    2: (("Line sweeper", "stray carts"), True, False, [
        # a station cart left empty anywhere but a station's waiting or arrival rail is removed.
        # A cart's own data does not list a player riding it, so riders are found from their side.
        "tag @e[type=minecart,tag=ridden] remove ridden",
        "execute as @e[type=minecart] on passengers on vehicle run tag @s add ridden",
        "execute as @e[type=minecart,tag=!ridden,nbt={Invulnerable:1b}] at @s "
        "unless block ~ ~ ~ powered_rail[powered=false] run kill @s"]),
    1: (("Refill house", "on = once"), False, True, [
        # each house container gets exactly what its stock barrel holds; what it held before is replaced
        "data modify block %d %d %d Items set from block %d %d %d Items" % (*house, *shelf)
        for (_, house, _), shelf in zip(STOCK, SHELF)]),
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
    # windows and the entrance
    c += [
        f"fill {X0+2} {F+2} {Z1} {X0+5} {F+3} {Z1} glass",
        f"fill {X1-5} {F+2} {Z1} {X1-2} {F+3} {Z1} glass",
        f"fill {X0} {F+2} {WALL+2} {X0} {F+3} {Z1-2} glass",
        f"fill {X1} {F+2} {WALL+2} {X1} {F+3} {DOOR-2} glass",
        f"setblock {X1} {F+1} {DOOR} spruce_door[half=lower,facing=west]",
        f"setblock {X1} {F+2} {DOOR} spruce_door[half=upper,facing=west]",
        f'setblock {X1+1} {F+3} {DOOR} spruce_wall_sign[facing=east]{{front_text:{{messages:["","Control","Room",""]}}}}',
        f"setblock {X1+1} {F} {DOOR} stone_brick_stairs[facing=west]",
        f"fill {X1+2} {F-1} {DOOR} {X1+8} {F-1} {DOOR} dirt_path replace grass_block",
        # a mast on the roof
        f"fill {X1-2} {TOP+1} {Z0+2} {X1-2} {TOP+5} {Z0+2} iron_bars",
        f"setblock {X1-2} {TOP+6} {Z0+2} lightning_rod",
    ]
    return c


def console(only=None):
    """The console wall and the racks; with `only`, just that slot's lever, lamp, plate and rack."""
    c = [] if only is not None else [
        f"fill {X0+1} {F+1} {WALL} {X1-1} {TOP-1} {WALL} glass",
        f"setblock {X1-1} {F+1} {WALL} spruce_door[half=lower,facing=north]",
        f"setblock {X1-1} {F+2} {WALL} spruce_door[half=upper,facing=north]",
    ]
    for slot, x in enumerate(SLOTS):
        if only is not None and slot != only:
            continue
        name, on, once, chain = FEATURES.get(slot, (("Spare", ""), False, False, []))
        assert len(chain) <= 36, "a rack holds 36 command blocks"
        c.append(f"fill {x} {F+1} {Z0+1} {x} {TOP-1} {WALL-1} air")
        for i, command in enumerate(chain):  # the rack: columns of six, snaking north
            col, up = divmod(i, 6)[0], divmod(i, 6)[0] % 2 == 0
            y = F + 1 + (i % 6 if up else 5 - i % 6)
            facing = "north" if i % 6 == 5 else "up" if up else "down"
            kind = "chain_command_block" if i else "command_block" if once else "repeating_command_block"
            auto = 0 if i == 0 else 1  # the first block runs only while the lever powers it
            c.append(f"setblock {x} {y} {WALL-1-col} {kind}[facing={facing}]{{Command:'{command}',auto:{auto}b}}")
        text = '{front_text:{has_glowing_text:1b,messages:["%d","%s","%s",""]}}' % (slot + 1, *name)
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
    for (label, _, items), (x, y, z) in zip(STOCK, SHELF):
        c += [
            f"setblock {x} {y} {z} barrel[facing=north]",
            'setblock %d %d %d spruce_wall_sign[facing=north]{front_text:{messages:["Stock for","%s","%s",""]}}'
            % (x, y + 1, z, *label.rsplit(" ", 1)),
        ]
        c += [f"item replace block {x} {y} {z} container.{i} with {item} {n}" for i, (item, n) in enumerate(items)]
    for i, (item, n) in enumerate(CHEST):
        c.append(f"item replace block 587 {F+1} 299 container.{i} with {item} {n}")
    return c


slot = next((int(a.split("=")[1]) - 1 for a in sys.argv[1:] if a.startswith("--switch=")), None)
if slot is None:
    commands = [f"forceload add {SLOTS[0]} {Z0} {SLOTS[-1]} {WALL}"] + shell() + console() + furniture()
else:
    commands = console(slot)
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
