#!/usr/bin/env python3
"""Build the West Shore Arena: a round battle stadium that runs itself.

    make script NAME=stadium              build it (again)
    make script NAME=stadium ARGS=--dry   count the commands without running them
    make script NAME=stadium ARGS="booth machine"   rebuild only those parts (shell, gates, trim, obstacles, dome, booth, causeway, shops, machine)

Walk in through any of the four gates and pull the lever in the middle. The gates slam
shut and a wave of mobs appears. Kill them all and the gates open; die, leave the
stadium or push the lever back, and the mobs vanish and the gates open. Either way it is
ready for the next fight. The whole stadium counts as in the fight, seats included, and
so does the air above it up to the iron cage. There are wooden decks, barricades and
posts on the sand to fight around.

The booth beside the main gate sets the level: a row of ten switches, and the level is how
many are on. Level 1 is one zombie; level 10 is three wardens. Most levels pick one of two
waves. The mob guard (see control_room) leaves the stadium alone.

Walkways from the other three gates lead to a tavern (food), an armory (weapons and armour)
and a spell hall (potions, an enchanting table and what it needs). Their chests are filled
again each time a fight starts.

It stands in the sea west of West Shore station; a causeway from the main gate and a
path along the shore lead to the foot of the station's stairs. Stairs off each gate
tunnel climb to the stands. The command blocks are under the sand.
A rebuild ends any fight in progress and sets the level back to 1.
"""
import math
import sys

SITE = (363, 456, 71, "E")  # centre x and z, the level you walk on, and the side the main gate and booth face
DEPTH, PIER = 25, 23  # how far down the foundation goes (to the sea bed), and the length of the causeway to the shore
NAME = ("West Shore", "Arena")
FLOOR, WALL, RIM, PLAZA = 27.5, 29.5, 54, 57  # radii: the sand, the arena wall, the outside, the paving
DOME = 60  # the radius of the cage overhead; inside it, anywhere in the stadium, a player is still in the fight
TIERS, TOP = 19, 26  # rings of seating, each one block deep and one higher than the last; the rim's top block
DIRS = {"N": (0, -1), "E": (1, 0), "S": (0, 1), "W": (-1, 0)}
NAMES = {(0, -1): "north", (1, 0): "east", (0, 1): "south", (-1, 0): "west"}
STONE, DARK, SEAT = "stone_bricks", "deepslate_bricks", "polished_andesite"

HELMET = "head:{id:iron_helmet}"  # so the sun does not burn them under the open roof
MOBS = {
    "zombie": "zombie ~ ~ ~ {Tags:[arena_mob],equipment:{%s}}" % HELMET,
    "skeleton": "skeleton ~ ~ ~ {Tags:[arena_mob],equipment:{%s,mainhand:{id:bow}}}" % HELMET,
    "husk": "husk ~ ~ ~ {Tags:[arena_mob]}",
    "vindicator": "vindicator ~ ~ ~ {Tags:[arena_mob],equipment:{mainhand:{id:iron_axe}}}",
    "pillager": "pillager ~ ~ ~ {Tags:[arena_mob],equipment:{mainhand:{id:crossbow}}}",
    "wither_skeleton": "wither_skeleton ~ ~ ~ {Tags:[arena_mob],equipment:{mainhand:{id:stone_sword}}}",
    "witch": "witch ~ ~ ~ {Tags:[arena_mob]}",
    "ravager": "ravager ~ ~ ~ {Tags:[arena_mob]}",
    # Without this memory a summoned warden digs itself away at once.
    "warden": 'warden ~ ~ ~ {Tags:[arena_mob],Brain:{memories:{"minecraft:dig_cooldown":{value:{},ttl:2400L}}}}',
}
# Level -> its waves (one is picked at random); a wave is (mob, how many) pairs. No mob here
# explodes, teleports, flies or splits, so the stadium and the count of what is left stay whole.
# Mixed waves build up to a horde at 7; wardens come alone because a warden would kill its own escort.
LEVELS = {
    1: [[("zombie", 1)]],
    2: [[("zombie", 3)], [("skeleton", 2), ("zombie", 1)]],
    3: [[("zombie", 5), ("skeleton", 2)], [("husk", 4), ("pillager", 2)]],
    4: [[("zombie", 6), ("skeleton", 3), ("witch", 1)], [("vindicator", 4), ("pillager", 3)]],
    5: [[("ravager", 1), ("vindicator", 4), ("pillager", 4)], [("wither_skeleton", 6), ("skeleton", 4), ("witch", 1)]],
    6: [[("ravager", 2), ("vindicator", 6), ("pillager", 4), ("witch", 2)],
        [("ravager", 1), ("wither_skeleton", 12), ("skeleton", 4), ("witch", 2)]],
    7: [[("ravager", 3), ("vindicator", 6), ("pillager", 6), ("wither_skeleton", 6), ("witch", 2)],
        [("ravager", 4), ("wither_skeleton", 12), ("witch", 4)]],
    8: [[("warden", 1)]],
    9: [[("warden", 2)]],
    10: [[("warden", 3)]],
}


def ench(item, **levels):
    return item + "[enchantments={" + ",".join(f'"minecraft:{k}":{v}' for k, v in levels.items()) + "}]"


def potion(name, kind="potion"):
    return f'{kind}[potion_contents={{potion:"minecraft:{name}"}}]'


def book(**levels):
    return "enchanted_book[stored_enchantments={" + ",".join(f'"minecraft:{k}":{v}' for k, v in levels.items()) + "}]"


ARMOR = dict(protection=4, unbreaking=3)
# The three halls out of the other gates: name, floor, and what its chests hold as (item, count, stacks).
# Every chest is filled again each time a fight starts.
SHOPS = [
    ("Tavern", "spruce_planks", [
        [("cooked_beef", 64, 6), ("bread", 64, 3), ("golden_carrot", 64, 4), ("baked_potato", 64, 2), ("cooked_chicken", 64, 2),
         ("pumpkin_pie", 64, 2), ("golden_apple", 16, 2), ("honey_bottle", 16, 1), ("milk_bucket", 1, 2), ("cake", 1, 3)],
    ]),
    ("Armory", "polished_andesite", [
        [(ench("diamond_sword", sharpness=5, sweeping_edge=3, unbreaking=3), 1, 4), (ench("diamond_axe", sharpness=5, unbreaking=3), 1, 2),
         (ench("bow", power=5, infinity=1, unbreaking=3), 1, 3), ("arrow", 64, 4), (ench("crossbow", quick_charge=3, multishot=1), 1, 2),
         (ench("trident", loyalty=3, impaling=5), 1, 2), (ench("mace", density=5, unbreaking=3), 1, 1), ("wind_charge", 64, 1),
         (ench("shield", unbreaking=3), 1, 4)],
        [(ench(kind + part, **ARMOR), 1, 2) for kind in ("netherite_", "diamond_") for part in ("helmet", "chestplate", "leggings", "boots")] +
        [("iron_" + part, 1, 2) for part in ("helmet", "chestplate", "leggings", "boots")] + [("totem_of_undying", 1, 3)],
    ]),
    ("Spells", "dark_oak_planks", [
        [(potion("strong_healing"), 1, 5), (potion("strong_healing", "splash_potion"), 1, 3), (potion("strong_strength"), 1, 3),
         (potion("long_regeneration"), 1, 3), (potion("strong_swiftness"), 1, 3), (potion("long_fire_resistance"), 1, 2),
         (potion("strong_harming", "splash_potion"), 1, 4), (potion("long_slowness", "splash_potion"), 1, 2)],
        [("lapis_lazuli", 64, 3), ("experience_bottle", 64, 6), ("book", 64, 1), (book(sharpness=5), 1, 2), (book(protection=4), 1, 2),
         (book(power=5), 1, 1), (book(unbreaking=3), 1, 2), (book(mending=1), 1, 2), ("nether_wart", 64, 1), ("blaze_powder", 64, 1),
         ("glass_bottle", 64, 1), ("ender_pearl", 16, 1)],
    ]),
]
WALK = 10  # the length of the walkway to each hall
SPAWNS = 16  # places on the sand where mobs appear; each mob of a wave takes one at random


def runs(cells):
    """Consecutive integers as (first, last) pairs."""
    out = []
    for v in cells:
        if out and out[-1][1] == v - 1:
            out[-1][1] = v
        else:
            out.append([v, v])
    return tuple(map(tuple, out))


class Stadium:
    def __init__(self, cx, cz, y0, main, depth=DEPTH, pier=PIER):
        self.cx, self.cz, self.y0, self.main, self.depth, self.pier = cx, cz, y0, main, depth, pier
        self.c = []

    # -- placing blocks: x and z are measured from the centre, y from the level you walk on

    def fill(self, x1, y1, z1, x2, y2, z2, block):
        x1, x2, y1, y2, z1, z2 = *sorted((x1, x2)), *sorted((y1, y2)), *sorted((z1, z2))
        slab = (x2 - x1 + 1) * (y2 - y1 + 1)
        step = max(1, 32768 // slab)  # the game fills at most 32768 blocks at once
        for z in range(z1, z2 + 1, step):
            self.c.append("fill %d %d %d %d %d %d %s" % (
                self.cx + x1, self.y0 + y1, self.cz + z, self.cx + x2, self.y0 + y2, self.cz + min(z + step - 1, z2), block))

    def put(self, x, y, z, block):
        self.c.append("setblock %d %d %d %s" % (self.cx + x, self.y0 + y, self.cz + z, block))

    def pos(self, x, y, z):
        return "%d %d %d" % (self.cx + x, self.y0 + y, self.cz + z)

    def ring(self, inner, outer, y1, y2, block):
        """Every column further than `inner` from the centre and no further than `outer`."""
        n = int(outer)
        rows = {z: runs([x for x in range(-n, n + 1) if inner < math.hypot(x, z) <= outer]) for z in range(-n, n + 1)}
        z = -n
        while z <= n:
            last = z
            while last < n and rows[last + 1] == rows[z]:
                last += 1
            for a, b in rows[z]:
                self.fill(a, y1, z, b, y2, last, block)
            z = last + 1

    def disc(self, outer, y1, y2, block):
        self.ring(-1, outer, y1, y2, block)

    def around(self, count, radius, offset=0.5):
        """`count` columns spaced evenly around the centre, as (x, z, angle)."""
        for i in range(count):
            a = 2 * math.pi * (i + offset) / count
            yield round(radius * math.cos(a)), round(radius * math.sin(a)), a

    # -- the building

    def shell(self):
        self.disc(PLAZA, 0, DOME + 2, "air")
        self.disc(PLAZA, -self.depth, -2, DARK)
        self.disc(PLAZA, -1, -1, STONE)
        self.disc(RIM, 0, TOP, STONE)
        # A walkway behind the arena wall, then the seats: as steep as stairs, to look down on the sand.
        for k in range(TIERS + 1):
            self.disc(WALL + 3 + k, 5 + k, 5 + k, SEAT)
        for k in range(TIERS):
            self.disc(WALL + 3 + k, 6 + k, 6 + k, "air")
        self.disc(WALL + 3 + TIERS, 6 + TIERS, TOP, "air")
        self.ring(FLOOR, WALL, 0, 5, "polished_deepslate")
        self.ring(FLOOR, WALL, 6, 6, "deepslate_tiles")
        self.disc(FLOOR, 0, 6, "air")
        self.disc(FLOOR, -1, -1, "sand")
        self.ring(17.5, 18.5, -1, -1, "red_sand")
        self.disc(2.5, -1, -1, "polished_blackstone")

    def seat(self, d):
        """The top block of the stands at distance d from the centre."""
        return 5 + max(0, min(TIERS, math.ceil(d - WALL - 3)))

    def gates(self):
        for face, d in DIRS.items():
            f = Frame(self, d)
            f.fill(28, -2, 0, 57, 2, 3, "air")
            f.fill(28, -2, -1, 57, 2, -1, SEAT)
            for t in (-7, 4):  # a tower each side, with fires on top
                f.fill(52, t, 0, 56, t + 3, 27, DARK)
                f.fill(52, t, 28, 56, t + 3, 28, "deepslate_brick_wall")
                f.fill(53, t + 1, 28, 55, t + 2, 28, "campfire")
                for y in (12, 22):
                    f.put(57, t + 1, y, f"red_wall_banner[facing={f.out}]")
                    f.put(57, t + 2, y, f"red_wall_banner[facing={f.out}]")
            f.fill(52, -3, 4, 56, 3, 8, DARK)
            for t in (-3, 3):
                f.fill(53, t, 0, 56, t, 3, DARK)
            for t in (-2, 0, 2):
                f.put(57, t, 7, f"red_wall_banner[facing={f.out}]")
            if face == self.main:
                f.put(57, 0, 4, sign("oak", f.out, *NAME))
            for r in range(33, 56, 6):
                f.put(r, 0, 3, "lantern[hanging=true]")
            for side in (-1, 1):  # stairs from the tunnel up to the walkway
                for i in range(1, 7):
                    f.fill(30, side * (2 + i), i, 31, side * (2 + i), i + 2, "air")
                    f.fill(30, side * (2 + i), i - 1, 31, side * (2 + i), i - 1,
                           "stone_brick_stairs[facing=%s]" % (f.right if side > 0 else f.left))

    def trim(self):
        for radius in (55, 54.3):  # pilasters around the outside, a fire on each
            for x, z, _ in self.around(12, radius):
                self.fill(x, 0, z, x, TOP + 1, z, DARK)
        for x, z, _ in self.around(12, 55):
            self.put(x, TOP + 2, z, "campfire")
        for x, z, _ in self.around(48, 53):
            self.put(x, TOP + 1, z, "torch")
        for x, z, _ in self.around(32, 28.5):
            self.put(x, 7, z, "torch")
        for i in range(32):  # torches on the inside of the arena wall
            a = 2 * math.pi * (i + 0.5) / 32
            for radius in (27.4, 27, 26.6):
                x, z = round(radius * math.cos(a)), round(radius * math.sin(a))
                wall = [d for d in NAMES if math.hypot(x, z) <= FLOOR < math.hypot(x + d[0], z + d[1])]
                if wall:
                    self.put(x, 3, z, "wall_torch[facing=%s]" % NAMES[(-wall[0][0], -wall[0][1])])
                    break
        # Unseen lights, so nothing spawns by itself at night: over the sand and over the seats.
        for x in range(-24, 25, 8):
            for z in range(-24, 25, 8):
                if math.hypot(x, z) <= 25:
                    self.put(x, 6, z, "light[level=15]")
        for radius in (38, 45):
            for x, z, _ in self.around(28, radius):
                self.put(x, self.seat(math.hypot(x, z)) + 3, z, "light[level=15]")
        self.put(0, 0, 0, "redstone_lamp")
        self.put(0, 1, 0, "lever[face=floor,facing=north]")

    def obstacles(self):
        """Wood on the sand: four raised decks, four barricades and a ring of posts."""
        for sx in (-1, 1):
            for sz in (-1, 1):
                x, z = 11 * sx, 11 * sz
                self.fill(x - 2, 3, z - 2, x + 2, 3, z + 2, "oak_planks")
                for px in (x - 2, x + 2):
                    for pz in (z - 2, z + 2):
                        self.fill(px, 0, pz, px, 2, pz, "oak_log")
                self.fill(x + 2 * sx, 4, z - 2, x + 2 * sx, 4, z + 2, "oak_fence")
                self.fill(x - 2, 4, z + 2 * sz, x + 2, 4, z + 2 * sz, "oak_fence")
                for i in range(3):  # steps up from the middle of the arena
                    self.put(x - (3 + i) * sx, 2 - i, z, "oak_stairs[facing=%s]" % ("east" if sx > 0 else "west"))
        for d in DIRS.values():
            f = Frame(self, d)
            f.fill(9, -3, 0, 9, 3, 1, "spruce_planks")
            for t in (-2, 0, 2):
                f.put(9, t, 1, "air")
            for t in (-3, 3):
                f.put(10, t, 0, "hay_block")
        for x, z, _ in self.around(16, 23, 0):
            if abs(x) > 3 and abs(z) > 3:  # not in front of a gate
                self.fill(x, 0, z, x, 3, z, "oak_log")
                self.put(x, 4, z, "lantern")

    def dome(self):
        """A loose iron cage over everything: twelve ribs from the rim to the top, and three hoops."""
        cells = set()
        for i in range(12):
            a = math.radians(30 * i)
            for e in range(0, 901):
                el = math.radians(e / 10)
                cells.add((round(DOME * math.cos(el) * math.cos(a)), round(DOME * math.sin(el)), round(DOME * math.cos(el) * math.sin(a))))
        for el in (30, 50, 70):
            el = math.radians(el)
            for a in range(0, 3600):
                cells.add((round(DOME * math.cos(el) * math.cos(math.radians(a / 10))), round(DOME * math.sin(el)),
                           round(DOME * math.cos(el) * math.sin(math.radians(a / 10)))))
        cells = {p for p in cells if p[1] > TOP}
        while cells:  # as few fills as it takes: the longest straight run through each block
            p = min(cells)
            best = [p]
            for axis in range(3):
                run = [p]
                while True:
                    q = list(run[-1]); q[axis] += 1; q = tuple(q)
                    if q not in cells:
                        break
                    run.append(q)
                if len(run) > len(best):
                    best = run
            cells -= set(best)
            (x1, y1, z1), (x2, y2, z2) = best[0], best[-1]
            self.fill(x1, y1, z1, x2, y2, z2, "iron_block")

    def booth(self):
        f = Frame(self, DIRS[self.main])
        f.fill(57, 8, -self.depth, 61, 21, -2, DARK)
        f.fill(57, 8, -1, 61, 21, -1, STONE)
        f.fill(58, 3, -1, 61, 7, -1, STONE)  # the way over from the causeway, past the gate tower
        f.fill(46, 9, 0, 56, 20, 5, STONE)
        f.fill(57, 9, 0, 57, 20, 5, "polished_deepslate")
        for t in (9, 20):
            f.fill(58, t, 0, 59, t, 4, STONE)
        f.fill(57, 9, 5, 60, 20, 5, "deepslate_brick_slab")
        for t in (12, 17):
            f.put(59, t, 4, "lantern[hanging=true]")
        f.put(58, 14, 3, sign("oak", f.out, "", "Level"))
        # Ten switches in a row, a light above each; the first is at the left as you face them.
        self.switches = [f.pos(58, 19 - i, 1) for i in range(10)]
        self.lamps = [f.pos(57, 19 - i, 2) for i in range(10)]
        for i in range(10):
            f.put(58, 19 - i, 1, f"lever[face=wall,facing={f.out},powered={'true' if i == 0 else 'false'}]")

    def causeway(self):
        """From the main gate's paving out over the water, on legs."""
        self.walkway(Frame(self, DIRS[self.main]), self.pier, 4)  # the first few blocks on one side open onto the booth

    def walkway(self, f, length, gap=0):
        a, b = int(PLAZA) + 1, int(PLAZA) + length
        f.fill(a, -2, -1, b, 2, -1, STONE)
        f.fill(a, -2, 0, b, -2, 0, "stone_brick_wall")
        f.fill(a + gap, 2, 0, b, 2, 0, "stone_brick_wall")
        for r in range(a + 3, b + 1, 6):
            for t in (-2, 2):
                f.fill(r, t, -self.depth, r, t, -2, DARK)
                f.put(r, t, 1, "torch")

    def shops(self):
        """A hall at the end of a walkway from each of the other gates."""
        self.stock = []  # (chest, the hidden barrel it is refilled from)
        a = int(PLAZA) + WALK + 1  # the hall's platform is r = a .. a+12, t = -6 .. 6
        for face, (name, floor, chests) in zip([d for d in DIRS if d != self.main], SHOPS):
            f = Frame(self, DIRS[face])
            self.walkway(f, WALK)
            f.fill(a, -6, 0, a + 12, 6, 9, "air")
            f.fill(a, -6, -self.depth, a + 12, 6, -2, DARK)
            f.fill(a, -6, -1, a + 12, 6, -1, STONE)
            f.fill(a + 1, -5, 0, a + 11, 5, 4, STONE)
            f.fill(a + 1, -5, 5, a + 11, 5, 5, DARK)
            f.fill(a + 2, -4, 0, a + 10, 4, 4, "air")
            f.fill(a + 2, -4, -1, a + 10, 4, -1, floor)
            for r in (a + 1, a + 11):
                for t in (-5, 5):
                    f.fill(r, t, 0, r, t, 5, DARK)
                    f.put(r, t, 6, "campfire")
            f.fill(a + 1, -1, 0, a + 1, 1, 2, "air")  # the doorway
            f.put(a, 0, 3, sign("oak", f.back, "", name))
            for t in (-5, 5):
                f.fill(a + 4, t, 2, a + 8, t, 3, "iron_bars")
            for r in (a + 4, a + 8):
                for t in (-2, 2):
                    f.put(r, t, 4, "lantern[hanging=true]")
            spots = [-1, 1] if len(chests) == 2 else [0]
            if name == "Spells":
                spots = [-4, 4]
                f.fill(a + 4, -2, 0, a + 8, 2, 1, "bookshelf")
                f.fill(a + 5, -1, 0, a + 7, 1, 1, "air")
                f.fill(a + 4, -1, 0, a + 4, 1, 1, "air")
                f.put(a + 6, 0, 0, "enchanting_table")
                f.put(a + 10, -1, 0, "brewing_stand")
                f.put(a + 10, 1, 0, "brewing_stand")
                f.put(a + 10, 0, 0, "water_cauldron[level=3]")
                f.put(a + 2, 4, 0, f"anvil[facing={f.right}]")
            elif name == "Armory":
                f.put(a + 4, -4, 0, f"anvil[facing={f.out}]")
                f.put(a + 6, -4, 0, f"grindstone[face=floor,facing={f.right}]")
                f.put(a + 8, -4, 0, "smithing_table")
                f.put(a + 6, 4, 0, "fletching_table")
                f.put(a + 4, 4, 0, "target")
            else:
                for r in (a + 4, a + 8):
                    for t in (-3, 3):
                        f.put(r, t, 0, "spruce_fence")
                        f.put(r, t, 1, "brown_carpet")
                        f.put(r - 1, t, 0, f"spruce_stairs[facing={f.back}]")
                        f.put(r + 1, t, 0, f"spruce_stairs[facing={f.out}]")
                f.put(a + 10, -3, 0, f"smoker[facing={f.back}]")
                f.put(a + 10, 3, 0, "crafting_table")
                f.put(a + 10, -4, 0, "barrel[facing=up]")
                f.put(a + 10, 4, 0, "barrel[facing=up]")
            for t, items in zip(spots, chests):
                slots = [(item, count) for item, count, stacks in items for _ in range(stacks)]
                assert len(slots) <= 27, name
                f.put(a + 10, t, 0, f"chest[facing={f.back}]")
                f.put(a + 10, t, -3, "barrel")
                chest, barrel = f.pos(a + 10, t, 0), f.pos(a + 10, t, -3)
                self.c += [f"item replace block {barrel} container.{i} with {item} {count}" for i, (item, count) in enumerate(slots)]
                self.c.append(f"data modify block {chest} Items set from block {barrel} Items")
                self.stock.append((chest, barrel))

    def machine(self):
        cx, cz, y0 = self.cx, self.cz, self.y0
        c = self.c
        c += ["kill @e[tag=arena_mob]", "kill @e[type=marker,tag=arena]"]
        for i, (x, z, _) in enumerate(self.around(SPAWNS, 18)):
            c.append("summon marker %.1f %d %.1f {Tags:[arena,arena_spawn%s]}" % (cx + x + 0.5, y0, cz + z + 0.5, ",fw" * (i % 4 == 0)))
        for d in DIRS.values():
            c.append("summon marker %.1f %d %.1f {Tags:[arena,arena_gate,%s]}" % (cx + 28 * d[0] + 0.5, y0, cz + 28 * d[1] + 0.5, "gx" if d[0] == 0 else "gz"))
        c += ["scoreboard objectives add arena dummy", "scoreboard players set #ten arena 10"]
        c += [f"scoreboard players set #{n} arena 0" for n in ("state", "wave")]

        here = "positioned %.1f %d %.1f" % (cx + 0.5, y0, cz + 0.5)
        lever = self.pos(0, 1, 0)
        on = "execute if score #state arena matches "
        bars = {"gx": "~-2 ~ ~ ~2 ~3 ~", "gz": "~ ~ ~-2 ~ ~3 ~2"}
        rack = [
            "execute store result score #mobs arena if entity @e[tag=arena_mob]",
            f"execute store result score #in arena {here} if entity @e[type=player,gamemode=!spectator,distance=..61]",
            # The level is the number of switches that are on (none counts as one).
            "scoreboard players set #level arena 0",
        ]
        rack += [f"execute if block {p} lever[powered=true] run scoreboard players add #level arena 1" for p in self.switches]
        rack += ["execute if score #level arena matches 0 run scoreboard players set #level arena 1"]
        for i, p in enumerate(self.lamps):
            rack += [f"execute if score #level arena matches {i + 1}.. run setblock {p} glowstone",
                     f"execute if score #level arena matches ..{i} run setblock {p} polished_deepslate"]
        # A fight starts: state 1 lasts one tick.
        rack += [f"{on}0 if block {lever} lever[powered=true] run scoreboard players set #state arena 1"]
        rack += [f"{on}1 at @e[tag=arena_gate,tag={g}] run fill {box} iron_bars replace air" for g, box in bars.items()]
        rack += [
            f"{on}1 at @e[tag=arena_gate] run playsound block.anvil.land block @a ~ ~ ~ 2 0.6",
            f"{on}1 store result score #var arena run random value 1..2",
            f"{on}1 run scoreboard players operation #wave arena = #level arena",
            f"{on}1 run scoreboard players operation #wave arena *= #ten arena",
            f"{on}1 run scoreboard players operation #wave arena += #var arena",
        ]
        for level, waves in LEVELS.items():
            for v, wave in enumerate(waves):
                code = "%d..%d" % (level * 10 + 1, level * 10 + 2) if len(waves) == 1 else str(level * 10 + v + 1)
                for mob, count in wave:
                    assert count <= SPAWNS
                    rack.append(f"execute if score #wave arena matches {code} at @e[tag=arena_spawn,sort=random,limit={count}] run summon {MOBS[mob]}")
        rack += [
            "scoreboard players set #wave arena 0",
        ] + [f"{on}1 run data modify block {chest} Items set from block {barrel} Items" for chest, barrel in self.stock] + [
            f"{on}1 at @e[tag=arena_mob] run particle large_smoke ~ ~1 ~ 0.3 0.8 0.3 0.02 40",
            f'{on}1 {here} run title @a[distance=..100] subtitle ["Level ",{{score:{{name:"#level",objective:arena}}}}]',
            f'{on}1 {here} run title @a[distance=..100] title {{text:"Boss Battle!",color:red,bold:true}}',
            f"{on}1 run scoreboard players set #time arena 0",
            f"{on}1 run scoreboard players set #state arena 2",
            # The fight: state 2 until it is won (3) or lost (4).
            f"{on}2 run scoreboard players add #time arena 1",
            f"{on}2 if score #time arena matches 40.. if score #mobs arena matches 0 run scoreboard players set #state arena 3",
            f"{on}2 if score #time arena matches 2.. if score #in arena matches 0 run scoreboard players set #state arena 4",
            f"{on}2 if score #time arena matches 2.. unless block {lever} lever[powered=true] run scoreboard players set #state arena 4",
            f"{on}4 as @e[tag=arena_mob] at @s run tp @s ~ -200 ~",
            f"{on}4 run kill @e[tag=arena_mob]",
            f'{on}4 {here} run title @a[distance=..100] title "Defeat"',
            f'{on}3 {here} run title @a[distance=..100] title "Victory"',
            f"{on}3 {here} run playsound ui.toast.challenge_complete master @a[distance=..100]",
            f"{on}3 at @e[tag=fw] run summon firework_rocket ~ ~1 ~ " +
            "{LifeTime:25,FireworksItem:{id:firework_rocket,components:{fireworks:{explosions:[{shape:star,colors:[I;16755200]}]}}}}",
        ]
        rack += [f"{on}3.. at @e[tag=arena_gate,tag={g}] run fill {box} air replace iron_bars" for g, box in bars.items()]
        rack += [
            f"{on}3.. run setblock {lever} lever[face=floor,facing=north]",
            f"{on}3.. run scoreboard players set #state arena 0",
        ]
        # The rack: one chain under the sand, sixteen to a row, turning at the end of each.
        width = 16
        self.fill(-8, -4, -4, 7, -3, 3, DARK)  # whatever rack was there before
        for i, command in enumerate(rack):
            row, col = divmod(i, width)
            x = -8 + (col if row % 2 == 0 else width - 1 - col)
            facing = "south" if col == width - 1 else "east" if row % 2 == 0 else "west"
            kind = "chain_command_block" if i else "repeating_command_block"
            assert "'" not in command
            c.append(f"setblock {self.pos(x, -3, row - 4)} {kind}[facing={facing}]")
            c.append("data merge block %s {%sCommand:'%s'}" % (self.pos(x, -3, row - 4), "auto:1b," if i else "", command))
        # The first block runs every tick while powered; the power goes in last, so it notices.
        c.append(f"setblock {self.pos(-8, -4, -4)} redstone_block")
        c.append("gamerule command_block_output false")
        # A rebuild knocks the old fittings off the walls: sweep them up.
        c += ["execute %s run kill @e[type=item,distance=..90,nbt={Item:{id:\"minecraft:%s\"}}]" % (here, i)
              for i in ("torch", "red_banner", "oak_sign", "lantern", "lever", "brown_carpet")]

    def commands(self, only=()):
        """Everything, or just the named parts (the machine needs the booth's positions either way)."""
        parts = [self.shell, self.gates, self.trim, self.obstacles, self.dome, self.booth] + [self.causeway] * bool(self.pier) + [self.shops, self.machine]
        assert all(a in [p.__name__ for p in parts] for a in only), "parts are: " + ", ".join(p.__name__ for p in parts)
        out = []
        for part in parts:
            self.c = []
            part()
            if not only or part.__name__ in only:
                out += self.c
        return out


class Frame:
    """Coordinates along one gate's axis: r out from the centre, t to the right of that."""

    def __init__(self, s, d):
        self.s, self.d, self.p = s, d, (-d[1], d[0])
        self.out, self.right, self.left = NAMES[d], NAMES[self.p], NAMES[(-self.p[0], -self.p[1])]
        self.back = NAMES[(-d[0], -d[1])]

    def at(self, r, t):
        return self.d[0] * r + self.p[0] * t, self.d[1] * r + self.p[1] * t

    def fill(self, r1, t1, y1, r2, t2, y2, block):
        (x1, z1), (x2, z2) = self.at(r1, t1), self.at(r2, t2)
        self.s.fill(x1, y1, z1, x2, y2, z2, block)

    def put(self, r, t, y, block):
        x, z = self.at(r, t)
        self.s.put(x, y, z, block)

    def pos(self, r, t, y):
        x, z = self.at(r, t)
        return self.s.pos(x, y, z)


def sign(wood, facing, *lines):
    text = ",".join('"%s"' % t for t in (list(lines) + [""] * 4)[:4])
    return "%s_wall_sign[facing=%s]{front_text:{has_glowing_text:1b,messages:[%s]}}" % (wood, facing, text)


def path():
    """From the end of the causeway along the shore to the foot of West Shore station's stairs."""
    c = []
    for box, y, block in [
        ((443, 455, 455, 457), 70, STONE), ((452, 458, 454, 462), 70, STONE),
        ((452, 463, 454, 463), 70, "stone_brick_stairs[facing=north]"), ((452, 464, 459, 466), 69, STONE),
    ]:
        x1, z1, x2, z2 = box
        c += [f"fill {x1} {y - 6} {z1} {x2} {y - 1} {z2} {STONE} replace #replaceable",
              f"fill {x1} {y + 1} {z1} {x2} {y + 3} {z2} air", f"fill {x1} {y} {z1} {x2} {y} {z2} {block}"]
    return c


def main():
    from mcs import MC
    cx, cz = SITE[:2]
    only = [a for a in sys.argv[1:] if not a.startswith("--")]
    c = Stadium(*SITE).commands(only) + ([] if only else path())
    assert max(map(len, c)) <= 256, "a command is too long for the game: " + max(c, key=len)
    print(f"{len(c)} commands")
    if "--dry" in sys.argv:
        return
    m = MC()
    area = "%d %d %d %d" % (cx - 85, cz - 85, cx + 100, cz + 85)  # kept loaded while building, so it works from anywhere
    m.call("run_commands", {"commands": ["forceload add " + area], "quiet": True, "stop_on_error": False})
    bad = 0
    for i in range(0, len(c), 40):
        r = m.call("run_commands", {"commands": c[i:i + 40], "quiet": True, "stop_on_error": False, "timeout_ms": 700})
        for x in r["results"]:
            out = str(x.get("output"))
            if not x["success"] and not any(ok in out for ok in ("No blocks were filled", "Could not set the block", "No entity was found", "already")):
                bad += 1
                print("FAILED", x["command"][:90], out[:120])
    m.call("run_commands", {"commands": ["forceload remove " + area], "quiet": True, "stop_on_error": False})
    print("built" if not bad else f"built, with {bad} failures")


if __name__ == "__main__":
    main()
