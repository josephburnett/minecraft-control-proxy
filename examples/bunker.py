#!/usr/bin/env python3
"""Build the Badlands test range: an observation bunker, a control room under it, and a launch pad.

    make script NAME=bunker              build it (again)
    make script NAME=bunker ARGS=--dry   count the commands without running them
    make script NAME=bunker ARGS=pad     rebuild only that part (parts: bunker, pad, volcano, breach, floor, machine)

The bunker is a pit one block deep that you step down into from the south, with a roofed
front and a window looking north over the plain, away from the station. On its console is
the one FIRE lever, a light that is lit when something is armed, and a sign naming it.

Stairs in the pit's east side go down to the control room. Its north wall has a row of
setup levers, one per thing that can be set up. Turning one on sets that thing up and arms
it (and turns any other off); turning it off takes it away. FIRE then sets it off, and both
levers switch themselves back off when it is over.

The first setup is a rocket on the pad, forty blocks north. It is made of display entities,
so it flies smoothly and breaks nothing: a countdown, liftoff, and an explosion high up.
The second is the volcano, east of the pad. The third is the orbital cannon: every pull of FIRE
rains TNT on all the ground beyond the bunker, as often as you like. The ground is copied when
the cannon is armed and put back when its lever is switched off. The fourth is the Kaiju: a crater
ringed with fangs, west of the pad. FIRE brings a random hostile mob up out of it, sixteen times
its size and strength and twice as fast; up to three at once. Its lever off takes them away.
To add a setup: give it a slot in SETUPS and its commands in machine().
"""
import math
import random

import kit

X, Z, G = 184, -438, 70  # the middle of the bunker, and the ground block there (you stand on it at G + 1)
PAD = (184, 72, -482)  # the launch pad's centre block (its top)
SETUPS = {0: "Rocket", 1: "Volcano", 2: "Orbital cannon", 3: "Kaiju"}  # slot (0-4, west to east on the control room's wall) -> name; the number armed is slot + 1
DARK, FLOOR = "deepslate_tiles", "polished_andesite"
site = kit.Site(X, G, Z)  # the bunker and its control room are measured from its middle; the pad and volcano are in world coordinates
c, fill, put, pos, sign = site.c, site.fill, site.put, site.pos, site.sign


FIRE, LIGHT, ARMED = (0, 1, -3), (1, 0, -3), (-1, 0, -2)  # on the bunker's console: the lever, the light, the sign


def lever(slot):
    return (-5 + 2 * slot, -6, -8)


def bunker():
    # the control room first: a box of deepslate under where the pit will be
    fill(-7, -8, -9, 5, -3, 2, "deepslate_bricks hollow")
    fill(-6, -8, -8, 4, -8, 1, FLOOR)
    for x in (-4, 0):
        for z in (-6, -1):
            put(x, -3, z, "sea_lantern")
    fill(-7, -2, -9, 5, -2, 2, DARK)
    # the pit: one deep, open to the south, roofed at the front, a window in the north wall
    fill(-6, 1, -6, 6, 5, 5, "air")
    fill(-5, 0, -4, 5, 0, 5, "air")
    fill(-5, -1, -4, 5, -1, 4, DARK)
    fill(-4, -1, -3, 4, -1, 4, FLOOR)
    for x in (-5, 5):
        fill(x, 0, -4, x, 2, 4, DARK)
        fill(x, 1, 0, x, 1, 2, "glass")
    fill(-5, 0, -4, 5, 2, -4, DARK)
    fill(-4, 1, -4, 4, 2, -4, "glass")
    fill(-5, 3, -4, 5, 3, 0, "polished_deepslate")
    for x in range(-5, 6):
        put(x, 3, -5, ("yellow" if x % 2 else "black") + "_concrete")  # a hazard stripe along the roof's lip
    fill(-7, 1, -9, 7, 4, -5, "air")  # the ground in front, so that nothing stands in the window
    fill(-7, 0, -9, 7, 0, -6, "red_sand replace air")
    for x in (-3, 3):
        put(x, 2, -1, "lantern[hanging=true]")
    # an unseen case of barrier over the front, the sides and the roof: what comes from the range stops there
    fill(-6, 1, -6, 6, 4, -6, "barrier")
    for x in (-6, 6):
        fill(x, 1, -6, x, 4, 4, "barrier")
    fill(-6, 4, -6, 6, 4, 0, "barrier")
    # the console
    fill(-1, 0, -3, 1, 0, -3, "polished_deepslate")
    put(0, 0, -3, "red_concrete")  # the lever stands on the one red block, over its sign
    put(*FIRE, "lever[face=floor,facing=north]")
    sign(*ARMED, "south", "Armed:", "nothing")
    sign(0, 0, -2, "south", "", "FIRE")
    # stairs down the east side, into the control room
    for i in range(1, 7):
        fill(4, -1 - i + 1, 2 - i, 4, -1 - i + 3, 2 - i, "air")
        fill(4, -7, 2 - i, 4, -1 - i - 1, 2 - i, "deepslate_bricks")
        put(4, -1 - i, 2 - i, "deepslate_brick_stairs[facing=south]")
    # the setup levers, on the control room's north wall
    for slot in range(5):
        x, y, z = lever(slot)
        put(x, y, z, "lever[face=wall,facing=south]")
        sign(x, y + 1, z, "south", str(slot + 1), SETUPS.get(slot, "spare"))


def pad():
    x, y, z = PAD
    c.append(f"fill {x-8} {y+1} {z-8} {x+8} {y+CABIN+12} {z+8} air")
    c.append(f"fill {x-6} {y-5} {z-6} {x+6} {y-1} {z+6} stone replace #minecraft:replaceable")
    c.append(f"fill {x-6} {y} {z-6} {x+6} {y} {z+6} smooth_stone")
    for i in range(-6, 7):
        tint = ("yellow" if i % 2 else "black") + "_concrete"
        c.extend(f"setblock {px} {y} {pz} {tint}" for px, pz in ((x + i, z - 6), (x + i, z + 6), (x - 6, z + i), (x + 6, z + i)))
    c.extend(f"setblock {x+dx} {y} {z+dz} sea_lantern" for dx in (-4, 4) for dz in (-4, 4))
    # the gantry: a scaffolding tower to climb, and a bridge to the cabin door
    c.append(f"fill {x-4} {y+1} {z} {x-4} {y+CABIN} {z} scaffolding")
    c.append(f"fill {x-3} {y+CABIN} {z} {x-2} {y+CABIN} {z} scaffolding")
    c.append(f"setblock {x-4} {y+CABIN+1} {z+1} lantern")
    c.append(f"setblock {x-4} {y+CABIN} {z+1} scaffolding")
    # The rocket: blocks shown as display entities, all standing on one spot and moved together.
    # Each is (tag, block, size x y z, offset x y z); it waits out of sight, deep under the pad.
    # The cabin's walls are also real blocks while it stands on the pad (see CABIN_ON), with their displays hidden inside.
    k, e = CABIN, 0.004
    parts = [
        ("engine", "polished_blackstone", (1.2, 2, 1.2), (-0.6, 0, -0.6)), ("body", "white_concrete", (3, k - 2, 3), (-1.5, 2, -1.5)),
        ("engine1", "polished_blackstone", (1, 2, 1), (-1.5, 0, -1.5)), ("engine2", "polished_blackstone", (1, 2, 1), (0.5, 0, -1.5)),
        ("engine3", "polished_blackstone", (1, 2, 1), (-1.5, 0, 0.5)), ("engine4", "polished_blackstone", (1, 2, 1), (0.5, 0, 0.5)),
        ("stripe1", "black_concrete", (3.06, 1, 3.06), (-1.53, 7, -1.53)), ("stripe2", "black_concrete", (3.06, 1, 3.06), (-1.53, k - 3, -1.53)),
        ("stripe3", "red_concrete", (3.06, 2, 3.06), (-1.53, 12, -1.53)),
        ("band", "red_concrete", (3.1, 1, 3.1), (-1.55, k + 2, -1.55)), ("top", "white_concrete", (3, 1, 3), (-1.5, k + 3, -1.5)),
        ("nose", "red_concrete", (2.2, 1.5, 2.2), (-1.1, k + 4, -1.1)), ("cone", "red_concrete", (1.4, 1.3, 1.4), (-0.7, k + 5.5, -0.7)),
        ("tip", "iron_block", (0.3, 1.2, 0.3), (-0.15, k + 6.8, -0.15)),
        ("fin1", "red_concrete", (0.3, 4, 1.5), (-0.15, 0.5, 1.5)), ("fin2", "red_concrete", (0.3, 4, 1.5), (-0.15, 0.5, -3)),
        ("fin3", "red_concrete", (1.5, 4, 0.3), (1.5, 0.5, -0.15)), ("fin4", "red_concrete", (1.5, 4, 0.3), (-3, 0.5, -0.15)),
        ("fin5", "red_concrete", (0.3, 3, 0.8), (-0.15, 4.5, 1.5)), ("fin6", "red_concrete", (0.3, 3, 0.8), (-0.15, 4.5, -2.3)),
        ("fin7", "red_concrete", (0.8, 3, 0.3), (1.5, 4.5, -0.15)), ("fin8", "red_concrete", (0.8, 3, 0.3), (-2.3, 4.5, -0.15)),
        ("door1", "birch_door[facing=east,half=lower]", (1 - 2 * e, 1, 1 - 2 * e), (-1.5 + e, k, -0.5 + e)),
        ("door2", "birch_door[facing=east,half=upper]", (1 - 2 * e, 1, 1 - 2 * e), (-1.5 + e, k + 1, -0.5 + e)),
    ]
    for n, (dx, dz) in enumerate(((-1.5, -1.5), (0.5, -1.5), (-1.5, 0.5), (0.5, 0.5))):
        parts.append((f"post{n}", "white_concrete", (1 - 2 * e, 2, 1 - 2 * e), (dx + e, k, dz + e)))
    for n, (dx, dz) in enumerate(((-0.5, -1.5), (0.5, -0.5), (-0.5, 0.5))):
        parts.append((f"wall{n}", "white_concrete", (1 - 2 * e, 1, 1 - 2 * e), (dx + e, k, dz + e)))
        parts.append((f"pane{n}", "glass", (1 - 2 * e, 1 - e, 1 - 2 * e), (dx + e, k + 1, dz + e)))
    # the parachute, which is not there until the capsule comes down
    chute = [("chute", "white_wool", (11, 0.8, 11), (-5.5, k + 17, -5.5)), ("chute2", "red_wool", (8, 0.8, 8), (-4, k + 17.8, -4)),
             ("chute3", "white_wool", (4, 0.8, 4), (-2, k + 18.6, -2))]
    chute += [(f"line{n}", "white_wool", (0.08, 10, 0.08), (dx, k + 7, dz)) for n, (dx, dz) in enumerate(((-1.3, -1.3), (1.22, -1.3), (-1.3, 1.22), (1.22, 1.22)))]
    c.append("kill @e[type=block_display,tag=rocket]")
    c.append("kill @e[type=block_display,tag=capsule]")
    for tag, block, (sx, sy, sz), (tx, ty, tz) in parts + chute:
        stage = "stage" if tag == "body" or tag[:3] in ("fin", "eng", "str") else "capsule"  # what falls away, what comes home
        tags = f"rocket_{tag},{stage}" + ("" if (tag, block, (sx, sy, sz), (tx, ty, tz)) in chute else ",rocket")
        c.append(f"summon block_display {kit.centre(x, -50, z)} {{Tags:[{tags}],teleport_duration:2,view_range:6f}}")
        c.append("data merge entity @e[tag=rocket_%s,limit=1] {brightness:{sky:15,block:15},block_state:%s,"
                 "transformation:[%sf,0f,0f,%sf,0f,%sf,0f,%sf,0f,0f,%sf,%sf,0f,0f,0f,1f]}" % (tag, kit.state(block), sx, round(tx, 3), sy, round(ty, 3), sz, round(tz, 3)))
    c.append("kill @e[tag=rocket_seat]")
    c.append(SEAT_NEW)


CABIN = 21  # the cabin's floor, in blocks above the pad
SEAT = 0.3  # a rider sits a little below what they ride; this puts their eyes at the windows
# What the pilot rides. A pilot who leaves the game while riding takes it with them, so arming makes another if it is gone.
SEAT_NEW = f"summon block_display {kit.centre(PAD[0], -50, PAD[2])} {{Tags:[rocket,rocket_seat,capsule],teleport_duration:2}}"
RISE = [(62, 0.25), (100, 0.6), (140, 1.4), (220, 2.0)]  # the climb: from this tick of the flight on, this many blocks a tick
SEP = 340  # the tick at which the lower stage is let go
CLIMB = sum(v * (b - a) for (a, v), (b, _) in zip(RISE, RISE[1:] + [(SEP, 0)]))  # how far the rocket goes up
SINK = 0.5  # the capsule's fall under its parachute, in blocks a tick
DOWN = SEP + int((CLIMB + CABIN) / SINK)  # the tick at which the capsule, coming down, has its floor on the pad
assert (CLIMB + CABIN) / SINK == int((CLIMB + CABIN) / SINK)


def cabin(on, up=CABIN):
    """The cabin's real blocks, there only while it stands still: a floor, walls, three windows and a door.
    up is its floor's height over the pad: CABIN on the rocket, 0 when the capsule has landed (the pad is its floor)."""
    x, y, z = PAD
    y += up
    if not on:
        return [f"fill {x-1} {y+(0 if up else 1)} {z-1} {x+1} {y+2} {z+1} air"]
    return [f"fill {x-1} {y+(0 if up else 1)} {z-1} {x+1} {y+2} {z+1} white_concrete", f"fill {x} {y+1} {z} {x} {y+2} {z} air",
            f"setblock {x} {y+2} {z-1} glass", f"setblock {x+1} {y+2} {z} glass", f"setblock {x} {y+2} {z+1} glass",
            f"setblock {x-1} {y+1} {z} birch_door[facing=east,half=lower]", f"setblock {x-1} {y+2} {z} birch_door[facing=east,half=upper]"]


# The volcano: its middle, the height of its foot and of its rim, and the box that is put back each time it is armed.
VX, VZ, VB, VTOP = 215, -492, 70, 86
BOX = (196, 60, -516, 246, 91, -452)
DEEP = -120  # the box's untouched copy is kept this far below it
ROCK = ["basalt"] * 4 + ["blackstone"] * 3 + ["smooth_basalt"] * 3 + ["cobbled_deepslate"]


def lane(z):
    """The height of the road that runs south from the volcano through the village: it drops one block in every four."""
    return VB - 1 - max(0, z - (VZ + 14)) // 4


def hut(x0, z0, door):
    y = lane(z0) + 1
    f = lambda x1, y1, z1, x2, y2, z2, b: c.append(f"fill {x0+x1} {y+y1} {z0+z1} {x0+x2} {y+y2} {z0+z2} {b}")
    f(0, -3, 0, 4, 0, 4, "cobblestone")
    f(0, 0, 0, 4, 0, 4, "spruce_planks")
    f(0, 1, 0, 4, 3, 4, "oak_planks")
    f(1, 1, 1, 3, 3, 3, "air")
    for dx in (0, 4):
        for dz in (0, 4):
            f(dx, 1, dz, dx, 3, dz, "stripped_spruce_log")
    f(-1, 4, -1, 5, 4, 5, "spruce_slab")
    f(0, 4, 0, 4, 4, 4, "spruce_planks")
    f(1, 5, 1, 3, 5, 3, "spruce_slab")
    dx, facing = (4, "west") if door == "east" else (0, "east")
    f(dx, 1, 2, dx, 1, 2, f"oak_door[facing={facing},half=lower]")
    f(dx, 2, 2, dx, 2, 2, f"oak_door[facing={facing},half=upper]")
    f(4 - dx, 2, 2, 4 - dx, 2, 2, "glass_pane")
    f(2, 2, 0, 2, 2, 0, "glass_pane")
    f(2, 2, 4, 2, 2, 4, "glass_pane")
    f(1 if dx else 3, 1, 1, 1 if dx else 3, 1, 1, "crafting_table")
    f(2, 1, 3, 2, 1, 3, "hay_block")
    f(2, 3, 2, 2, 3, 2, "lantern[hanging=true]")


def volcano():
    rnd = random.Random(7)
    # the village's ground: terraces stepping down to the south, with a sunken road down the middle
    for z in range(VZ + 8, -456):
        f = lane(z)
        c.append(f"fill {VX-10} {f-5} {z} {VX+10} {f} {z} dirt")
        c.append(f"fill {VX-10} {f+1} {z} {VX+10} {f+1} {z} grass_block")
        c.append(f"fill {VX-10} {f+2} {z} {VX+10} {f+14} {z} air")
        c.append(f"fill {VX-1} {f+1} {z} {VX+1} {f+1} {z} air")
        c.append(f"fill {VX-1} {f} {z} {VX+1} {f} {z} coarse_dirt")
    # the cone: a skirt down to the lake bed, then rings of rock shrinking to the rim
    for y in range(63, VTOP + 1):
        r = 14 + (VB - y) if y < VB else 14 - (y - VB) * 10.5 / (VTOP - VB)
        for dz in range(-int(r), int(r) + 1):
            w = int(math.sqrt(r * r - dz * dz))
            if y < VB:
                c.append(f"fill {VX-w} {y} {VZ+dz} {VX+w} {y} {VZ+dz} basalt replace #minecraft:replaceable")
                continue
            x = -w
            while x <= w:
                n = min(rnd.randint(1, 4), w - x + 1)
                rock = "smooth_basalt" if y >= VTOP - 3 else rnd.choice(ROCK)
                c.append(f"fill {VX+x} {y} {VZ+dz} {VX+x+n-1} {y} {VZ+dz} {rock}")
                x += n
    c.append(f"fill {VX-2} {VTOP-3} {VZ-2} {VX+2} {VTOP+6} {VZ+2} air")  # the crater
    c.append(f"fill {VX-1} {VTOP-3} {VZ-2} {VX+1} {VTOP+6} {VZ+2} air")
    c.extend(f"fill {VX+dx} {VTOP-3} {VZ+dz} {VX+dx} {VTOP} {VZ+dz} smooth_basalt" for dx in (-2, 2) for dz in (-2, 2))
    c.append(f"fill {VX-2} {VTOP-4} {VZ-2} {VX+2} {VTOP-4} {VZ+2} magma_block")
    # the village
    for x0, z0, door in ((VX - 7, VZ + 17, "east"), (VX + 3, VZ + 19, "west"), (VX - 7, VZ + 24, "east"), (VX + 3, VZ + 26, "west")):
        hut(x0, z0, door)
    for x, z, block in ((VX - 4, VZ + 31, "hay_block"), (VX - 5, VZ + 31, "hay_block"), (VX - 4, VZ + 32, "hay_block"), (VX + 3, VZ + 33, "oak_fence"),
                        (VX + 4, VZ + 33, "oak_fence"), (VX + 5, VZ + 33, "oak_fence"), (VX - 3, VZ + 22, "oak_fence"), (VX + 3, VZ + 17, "poppy"),
                        (VX + 5, VZ + 16, "dandelion"), (VX - 8, VZ + 23, "poppy"), (VX + 8, VZ + 25, "cornflower"), (VX - 3, VZ + 30, "oxeye_daisy")):
        c.append(f"setblock {x} {lane(z)+2} {z} {block}")
    c.append(f"setblock {VX-3} {lane(VZ+22)+3} {VZ+22} lantern")
    c.append(f"setblock {VX+3} {lane(VZ+33)+3} {VZ+33} lantern")
    # keep a copy of all of it deep underground, to put back each time the volcano is armed
    c.append(f"kill @e[type=item,{BOXSEL}]")
    c.extend(copy(DEEP, 0))


BOXSEL = f"x={BOX[0]},y={BOX[1]},z={BOX[2]},dx={BOX[3]-BOX[0]},dy={BOX[4]-BOX[1]+20},dz={BOX[5]-BOX[2]}"


def copy(to, back):
    """Commands that copy the volcano's box, eight layers at a time: down to its store (to=DEEP) or back (back=DEEP)."""
    x1, y1, z1, x2, y2, z2 = BOX
    assert (x2 - x1 + 1) * (z2 - z1 + 1) * 8 <= 32768
    return [f"clone {x1} {y+back} {z1} {x2} {min(y+7, y2)+back} {z2} {x1} {y+to} {z1}" for y in range(y1, y2 + 1, 8)]


# The orbital cannon's ground: everything beyond the bunker, the pad and the volcano included. While the cannon is armed
# a copy of it is kept LOW blocks down; disarming puts the copy back. Barrier under it (the part `floor`) is as deep
# as bombing can dig, so the copy holds all that can be lost.
BREACH = (146, 70, -486)  # the Kaiju's crater: its middle, and its floor (the block you stand on)
# What can come out of it: the mob, and what it is summoned with. None that needs more room than the fangs leave.
KAIJU = [("zombie", ""), ("husk", ""), ("skeleton", ",equipment:{mainhand:{id:bow}}"), ("stray", ",equipment:{mainhand:{id:bow}}"),
         ("spider", ""), ("witch", ""), ("vindicator", ",equipment:{mainhand:{id:iron_axe}}"), ("wither_skeleton", ",equipment:{mainhand:{id:stone_sword}}"),
         ("zoglin", ""), ("piglin_brute", ",IsImmuneToZombification:1b,equipment:{mainhand:{id:golden_axe}}"), ("warden", ""), ("blaze", ""),
         ("enderman", ""), ("bogged", ",equipment:{mainhand:{id:bow}}"), ("breeze", "")]
FANGS = [a for a in range(0, 360, 24) if not 25 < a < 105]  # where the fangs stand, in degrees from east through south: none towards the bunker


def breach():
    """The Kaiju's crater: a round floor cut into the hill, sculk and magma about a glowing middle, in a ring of fangs."""
    bx, by, bz = BREACH
    rnd = random.Random(11)
    R = 24
    c.append(f"kill @e[tag=kaiju]")
    for dz in range(-R, R + 1):
        w = int(math.sqrt(R * R - dz * dz))
        c.append(f"fill {bx-w} {by+1} {bz+dz} {bx+w} {by+45} {bz+dz} air")
        c.append(f"fill {bx-w} {by-4} {bz+dz} {bx+w} {by-1} {bz+dz} basalt")
        x = -w
        while x <= w:  # the floor: dark rock in short runs, sculk nearer the middle
            n = min(rnd.randint(1, 4), w - x + 1)
            d = math.hypot(x + n / 2, dz)
            rock = "sculk" if d < 10 + rnd.random() * 3 else rnd.choice(ROCK)
            c.append(f"fill {bx+x} {by} {bz+dz} {bx+x+n-1} {by} {bz+dz} {rock}")
            x += n
    blocks = {}
    for k in range(9):  # cracks of magma, from the sculk out to the fangs
        a = math.radians(k * 40 + 12)
        for r in range(8, R - 1):
            a += rnd.uniform(-0.05, 0.05)
            blocks[(round(r * math.cos(a)), 0, round(r * math.sin(a)))] = "magma_block"
    for dx in range(-5, 6):  # the middle: where it comes up
        for dz in range(-5, 6):
            d = math.hypot(dx, dz)
            if d <= 5.3:
                blocks[(dx, 0, dz)] = "magma_block" if d < 2.5 else "crying_obsidian" if d < 4.3 else "obsidian"
    for a in range(20, 360, 40):
        blocks[(round(7.5 * math.cos(math.radians(a))), 0, round(7.5 * math.sin(math.radians(a))))] = "sculk_catalyst"
    for deg in FANGS:  # each fang: discs of rock, thinner and further in as they go up
        a = math.radians(deg)
        high = rnd.randint(17, 24)
        for h in range(high + 1):
            t = h / high
            r = 21 - 6.5 * t * t
            cx, cz, rr = r * math.cos(a), r * math.sin(a), 2.7 * (1 - t) ** 0.8 + 0.45
            rock = None if t < 0.4 else "obsidian" if t < 0.8 else "crying_obsidian"
            for dx in range(int(cx - rr) - 1, int(cx + rr) + 2):
                for dz in range(int(cz - rr) - 1, int(cz + rr) + 2):
                    if math.hypot(dx - cx, dz - cz) <= rr:
                        blocks[(dx, h + 1, dz)] = rock or rnd.choice(("blackstone", "blackstone", "basalt", "obsidian"))
    for k in range(6):  # soul fire between the cracks
        a = math.radians(k * 60 + 35)
        dx, dz = round(14 * math.cos(a)), round(14 * math.sin(a))
        blocks[(dx, 0, dz)], blocks[(dx, 1, dz)] = "soul_soil", "soul_fire"
    for (dx, dy, dz), block in sorted(blocks.items(), key=lambda q: (q[0][1], q[0][2], q[0][0])):  # in runs along x
        if blocks.get((dx - 1, dy, dz)) == block:
            continue
        n = 1
        while blocks.get((dx + n, dy, dz)) == block:
            n += 1
        c.append(f"fill {bx+dx} {by+dy} {bz+dz} {bx+dx+n-1} {by+dy} {bz+dz} {block}")


ZONE = (124, 51, -576, 246, 110, -456)
LOW = -78
ZSEL = f"x={ZONE[0]},y={ZONE[1]},z={ZONE[2]},dx={ZONE[3]-ZONE[0]},dy=160,dz={ZONE[5]-ZONE[2]}"


def floor():
    """The barrier under the zone, and a case of it round the place the copy is kept: much of the copy is air, and
    without the case water, lava and gravel come into it from the rock around and are then put back into the sky."""
    x1, y1, z1, x2, y2, z2 = ZONE
    c.append(f"fill {x1} {y1-1} {z1} {x2} {y1-1} {z2} barrier")
    lo, hi = y1 + LOW - 1, y2 + LOW + 1
    for box in ((x1 - 1, lo, z1 - 1, x1 - 1, hi, z2 + 1), (x2 + 1, lo, z1 - 1, x2 + 1, hi, z2 + 1), (x1, lo, z1 - 1, x2, hi, z1 - 1), (x1, lo, z2 + 1, x2, hi, z2 + 1),
                (x1, lo, z1, x2, lo, z2), (x1, hi, z1, x2, hi, z2)):
        c.append("fill %d %d %d %d %d %d barrier" % box)


def slabs(to):
    """The zone two layers at a time, bottom first, as clone commands: into the copy (to=LOW) or back out of it (to=-LOW)."""
    x1, y1, z1, x2, y2, z2 = ZONE
    src = 0 if to == LOW else LOW
    return [f"clone {x1} {y+src} {z1} {x2} {y+src+1} {z2} {x1} {y+src+to} {z1}" for y in range(y1, y2, 2)]


def machine():
    """The command blocks: one chain in a wall behind the control room's north wall, running every tick."""
    x, y, z = PAD
    home, away = kit.centre(x, y + 1, z), kit.centre(x, -50, z)
    fire, light, armed = pos(*FIRE), pos(*LIGHT), pos(*ARMED)
    s = {slot: pos(*lever(slot)) for slot in range(5)}
    here = f"positioned {X} {G} {Z}"
    fly = "execute if score #fly range matches "
    vol = "execute if score #vol range matches "
    is_ = "execute if score #armed range matches "
    set_ = "execute if score #setup range matches "
    idle = "if score #busy range matches 0 "
    off = "lever[face=wall,facing=south]"
    top = kit.centre(VX, VTOP + 1, VZ)
    hear = f"execute positioned {VX} {VB} {VZ} as @a[distance=..250] at @s run playsound "
    crater = f"{VX-2} {VTOP-3} {VZ-2} {VX+2} {VTOP-1} {VZ+2}"
    rim = f"{VX-5} {VTOP-1} {VZ-5} {VX+5} {VTOP} {VZ+5}"
    spout = f"{VX-3} {VTOP-3} {VZ-3} {VX+3} {VTOP+1} {VZ+3}"
    vent = f"{VX-1} {VB+6} {VZ+10} {VX+1} {VB+6} {VZ+10}"
    bomb = f'summon falling_block {top} {{BlockState:{{id:"minecraft:magma_block"}},Time:1,DropItem:0b,Tags:[bomb,new%s]}}'
    throw = "execute as @e[tag=new%s] store result entity @s Motion[%d] double 0.01 run random value %s"
    chain = ["scoreboard players operation #busy range = #fly range", "scoreboard players operation #busy range += #vol range",
             "scoreboard players operation #busy range += #snap range", "scoreboard players operation #busy range += #rest range",
             # bombs waiting or falling keep it busy too
             "execute store success score #tnt range if entity @e[type=tnt,distance=..250]",
             "scoreboard players operation #busy range += #orb range", "scoreboard players operation #busy range += #tnt range",
             "scoreboard players operation #busy range += #kai range"]
    for slot in SETUPS:  # a setup lever on, with nothing armed and nothing going on: set it up; any other lever goes off
        chain.append(f"execute if block {s[slot]} lever[powered=true] if score #armed range matches 0 {idle}run scoreboard players set #setup range {slot + 1}")
    for slot in range(5):
        chain.append(f"{set_}1.. unless score #setup range matches {slot + 1} run setblock {s[slot]} {off}")
    # setup 1: the rocket comes back to the pad, with its cabin
    chain += [f"{set_}1 unless entity @e[tag=rocket_seat] run {SEAT_NEW}", f"{set_}1 run tp @e[tag=rocket] {home}", f"{set_}1 run tp @e[tag=rocket_seat] {kit.centre(x, y + 1 + CABIN + SEAT, z)}"]
    chain += [f"{set_}1 run {q}" for q in cabin(False, 0) + cabin(True)]  # a landed capsule's walls go first
    # setup 2: the volcano and its village are put back as they were, and the crater fills and glows
    chain += [f"{set_}2 run kill @e[type=item,{BOXSEL}]", f"{set_}2 run kill @e[type=falling_block,{BOXSEL}]"]
    chain += [f"{set_}2 run {q}" for q in copy(0, DEEP)]
    chain += [f"{set_}2 run fill {crater} lava replace air", f"{set_}2 run fill {rim} magma_block replace smooth_basalt"]
    chain.append(f"{set_}3 run scoreboard players set #snap range 1")  # setup 3: the ground is copied, over the next ticks
    chain += [f"{set_}1.. run scoreboard players operation #armed range = #setup range", "scoreboard players set #setup range 0"]
    # a setup's lever turned off again before firing: take it away
    gone = f"{is_}%d {idle}unless block %s lever[powered=true] run "
    chain += [gone % (1, s[0]) + f"tp @e[tag=rocket] {away}", gone % (1, s[0]) + f"tp @e[tag=capsule] {away}"] + [gone % (1, s[0]) + q for q in cabin(False)]
    chain += [gone % (2, s[1]) + f"fill {crater} air replace lava", gone % (2, s[1]) + f"fill {rim} smooth_basalt replace magma_block"]
    chain += [gone % (n + 1, s[n]) + "scoreboard players set #armed range 0" for n in (0, 1)]
    # the orbital cannon's lever off, once the last bomb has burst: the ground is put back, over the next ticks
    chain.append(f"{is_}3 {idle}unless block {s[2]} lever[powered=true] run scoreboard players set #rest range 1")
    # the bunker's light and sign
    chain += [f"{is_}1.. run setblock {light} sea_lantern", f"{is_}0 run setblock {light} polished_deepslate",
              f'{is_}0 run data modify block {armed} front_text.messages[1] set value "nothing"']
    chain += [f'{is_}{slot + 1} run data modify block {armed} front_text.messages[1] set value "{name}"' for slot, name in SETUPS.items()]
    chain += [
        # FIRE: with nothing armed it just clicks back
        f"{is_}0 {idle}run setblock {fire} lever[face=floor,facing=north]",
        f"{is_}1 {idle}if block {fire} lever[powered=true] run scoreboard players set #fly range 1",
        f"{is_}2 {idle}if block {fire} lever[powered=true] run scoreboard players set #vol range 1",
        # the rocket's flight, by the tick: 3, 2, 1, liftoff, faster, faster, gone. Whoever is in the cabin rides it.
        f"{fly}1.. run scoreboard players add #fly range 1",
        f'{fly}2 {here} run title @a[distance=..120] title "3"',
        f'{fly}22 {here} run title @a[distance=..120] title "2"',
        f'{fly}42 {here} run title @a[distance=..120] title "1"',
        f'{fly}62 {here} run title @a[distance=..120] title {{text:"Liftoff",color:"gold"}}',
        f"{fly}42..160 at @e[tag=rocket_engine] run particle campfire_cosy_smoke ~ ~ ~ 2.5 0.3 2.5 0.03 20 force",
        f"{fly}42..{SEP - 1} at @e[tag=rocket_engine] run particle flame ~ ~-1.5 ~ 0.7 1.5 0.7 0.03 160 force",
        f"{fly}62..{SEP - 1} at @e[tag=rocket_engine] run particle lava ~ ~-0.5 ~ 0.8 0.3 0.8 0 6 force",
        f"{fly}62..{SEP - 1} at @e[tag=rocket_engine] run particle large_smoke ~ ~-5 ~ 0.8 2 0.8 0.02 25 force",
        f"{fly}62 at @e[tag=rocket_engine] run particle explosion_emitter ~ ~ ~ 3 0.5 3 0 6 force",
        f"{fly}62 as @a[distance=..300] at @s run playsound entity.generic.explode master @s ~ ~ ~ 1 0.5",
        f"{fly}62 run tag @a[x={x},y={y+1+CABIN},z={z},dx=0,dy=1,dz=0,limit=1] add rider",
        f"{fly}62 run ride @a[tag=rider,limit=1] mount @e[tag=rocket_seat,limit=1]",
    ] + [f"{fly}62 run {q}" for q in cabin(False)] + [
        # the cabin's floor in flight is only for show, so a pilot who gets up is sat straight back down
        f"{fly}63..{DOWN - 1} run ride @a[tag=rider,limit=1] mount @e[tag=rocket_seat,limit=1]",
    ] + [f"{fly}{a}..{b - 1} as @e[tag=rocket] at @s run tp @s ~ ~{v} ~" for (a, v), (b, _) in zip(RISE, RISE[1:] + [(SEP, 0)])] + [
        # at the top the lower stage is let go and drops away; the capsule opens its parachute and comes back down to the pad
        f"{fly}{SEP} at @e[tag=rocket_engine] run particle explosion ~ ~{CABIN} ~ 1.5 0.5 1.5 0 20 force",
        f"{fly}{SEP} at @e[tag=rocket_engine] run particle large_smoke ~ ~{CABIN} ~ 2 1 2 0.1 200 force",
        f"{fly}{SEP} as @a[distance=..300] at @s run playsound entity.firework_rocket.large_blast_far master @s ~ ~ ~ 1 0.8",
        f"{fly}{SEP} at @e[tag=rocket_engine] run tp @e[tag=capsule,tag=!rocket] ~ ~ ~",
        f"{fly}{SEP}..{SEP + 59} as @e[tag=stage] at @s run tp @s ~ ~-2.5 ~",
        f"{fly}{SEP + 60} run tp @e[tag=stage] {away}",
        f"{fly}{SEP + 1}..{DOWN} as @e[tag=capsule] at @s run tp @s ~ ~-{SINK} ~",
        # landed: the parachute is cleared away; the capsule stays on the pad, with real walls and a door to step out of
        f"{fly}{DOWN} run ride @a[tag=rider,limit=1] dismount",
        f"{fly}{DOWN} run tag @a remove rider",
        f"{fly}{DOWN} run tp @e[tag=capsule,tag=!rocket] {away}",
    ] + [f"{fly}{DOWN} run {q}" for q in cabin(True, 0)] + [
        f"{fly}{DOWN} run setblock {s[0]} {off}",
        f"{fly}{DOWN} run setblock {fire} lever[face=floor,facing=north]",
        f"{fly}{DOWN} run scoreboard players set #armed range 0",
        f"{fly}{DOWN}.. run scoreboard players set #fly range 0",
        # the volcano, armed and waiting: a glow and a wisp of smoke over the crater
        f"{is_}2 run particle dust{{color:[1.0,0.35,0.0],scale:4}} {top} 1.5 0.5 1.5 0 5 force",
        f"{is_}2 run particle campfire_cosy_smoke {top} 0.8 0.3 0.8 0.01 1 force",
        f"{is_}2 run particle lava {top} 1 0.1 1 0 1 force",
        # the eruption, by the tick: a rumble, a blast, lava over the rim for two minutes, bombs most of that time
        f"{vol}1.. run scoreboard players add #vol range 1",
        "scoreboard players operation #m range = #vol range",
        "scoreboard players operation #m range %= #c20 range",
        "scoreboard players operation #n range = #vol range",
        "scoreboard players operation #n range %= #c80 range",
        f"{vol}2 run {hear}entity.lightning_bolt.thunder master @s ~ ~ ~ 1 0.5",
        f"{vol}2..60 run particle large_smoke {top} 1.5 1 1.5 0.05 15 force",
        # lava comes over the rim in three places only, and runs down from each as a stream
        f"{vol}60 run fill {VX-1} {VTOP+1} {VZ+3} {VX} {VTOP+1} {VZ+3} lava replace air",
        f"{vol}60 run setblock {VX+2} {VTOP+1} {VZ-2} lava",
        f"{vol}60 run setblock {VX-3} {VTOP+1} {VZ-1} lava",
        f"{vol}60 run particle explosion_emitter {top} 3 3 3 0 10 force",
        # a vent opens low on the south side, so the village gets its lava sooner
        f"{vol}200 run fill {vent} lava",
        f"{vol}200 run particle explosion_emitter {kit.centre(VX, VB + 7, VZ + 11)} 1 1 1 0 4 force",
        f"{vol}200 run {hear}entity.generic.explode master @s ~ ~ ~ 1 0.7",
        f"{vol}60.. if score #n range matches 0 run {hear}entity.generic.explode master @s ~ ~ ~ 1 0.5",
        f"{vol}60.. if score #n range matches 40 run {hear}entity.lightning_bolt.thunder master @s ~ ~ ~ 0.7 0.5",
        f"{vol}60.. run particle campfire_signal_smoke {kit.centre(VX, VTOP + 4, VZ)} 1.5 2 1.5 0.06 4 force",
        f"{vol}60.. run particle large_smoke {kit.centre(VX, VTOP + 2, VZ)} 2 1 2 0.1 20 force",
        f"{vol}60.. run particle lava {kit.centre(VX, VTOP + 2, VZ)} 2 1 2 0 8 force",
        f"{vol}60.. run particle flame {kit.centre(VX, VTOP + 2, VZ)} 1 1 1 0.3 20 force",
        f"{vol}60.. run particle white_ash {kit.centre(VX, VTOP, VZ)} 20 10 20 0 30 force",
        f"{vol}80..1900 if score #m range matches 0 run " + bomb % "",
        f"{vol}80..1900 if score #n range matches 30 run " + bomb % ",south",  # one in five is thrown at the village
        throw % (",tag=!south", 0, "-20..60"), throw % (",tag=!south", 2, "-50..60"),
        throw % (",tag=south", 0, "-22..22"), throw % (",tag=south", 2, "40..80"), throw % ("", 1, "95..125"),
        "tag @e[tag=new] remove new",
        # a bomb bursts where it comes down
        "scoreboard players add @e[tag=bomb] range 1",
        "execute as @e[tag=bomb,scores={range=12..}] at @s unless block ~ ~-1 ~ air run tag @s add hit",
        "execute as @e[tag=bomb,scores={range=12..}] at @s unless block ~ ~-2 ~ air run tag @s add hit",
        "execute at @e[tag=hit] run summon fireball ~ ~ ~ {ExplosionPower:2b,Motion:[0.0,-1.0,0.0]}",
        "tag @e[tag=hit] remove bomb",
        "tag @e[tag=hit] remove hit",
        "execute at @e[tag=bomb] run particle flame ~ ~ ~ 0.2 0.2 0.2 0.01 3 force",
        "execute at @e[tag=bomb] run particle large_smoke ~ ~ ~ 0.1 0.1 0.1 0.01 1 force",
        # it dies down: the lava stops rising and drains away; what it did stays until the volcano is armed again
        f"{vol}2400 run fill {spout} air replace lava",
        f"{vol}2400 run fill {vent} air replace lava",
        f"{vol}2400 run fill {rim} smooth_basalt replace magma_block",
        f"{vol}2400 run setblock {s[1]} {off}",
        f"{vol}2400 run setblock {fire} lever[face=floor,facing=north]",
        f"{vol}2400 run scoreboard players set #armed range 0",
        f"{vol}2400.. run scoreboard players set #vol range 0",
    ]
    # the orbital cannon: every pull of FIRE adds forty bombs to the queue, and the lever clicks straight back
    go = f"{is_}3 if score #snap range matches 0 if block {fire} lever[powered=true] "  # not before the copy is made
    zx, zz = (ZONE[0] + ZONE[3]) // 2, (ZONE[2] + ZONE[5]) // 2
    chain += [f"{is_}3 if block {fire} lever[powered=true] {here} as @a[distance=..150] at @s run playsound entity.wither.shoot master @s ~ ~ ~ 1 0.5",
              go + "run scoreboard players add #orb range 40",
              f"{is_}3 run setblock {fire} lever[face=floor,facing=north]",
              "execute if score #orb range matches 400.. run scoreboard players set #orb range 400"]
    for most in (1, 60, 150):  # the longer the queue, the thicker they fall
        chain += [f"execute if score #orb range matches {most}.. run summon tnt {zx} 200 {zz} {{fuse:120,Tags:[drop]}}",
                  f"execute if score #orb range matches {most}.. run scoreboard players remove #orb range 1"]
    chain += [f"execute as @e[type=tnt,tag=drop] store result entity @s Pos[0] double 1 run random value {ZONE[0]}..{ZONE[3]}",
              f"execute as @e[type=tnt,tag=drop] store result entity @s Pos[2] double 1 run random value {ZONE[2]}..{ZONE[5]}",
              "execute as @e[type=tnt,tag=drop] store result entity @s fuse short 1 run random value 112..135",
              "tag @e[type=tnt,tag=drop] remove drop",
              f"{is_}3 run kill @e[type=item,{ZSEL}]"]  # what the bombs throw up would pile up by the thousand
    chain += [f"execute if score #snap range matches {k + 1} run {q}" for k, q in enumerate(slabs(LOW))]
    chain += ["execute if score #snap range matches 1.. run scoreboard players add #snap range 1",
              f"execute if score #snap range matches {len(slabs(LOW)) + 2}.. run scoreboard players set #snap range 0",
              f"execute if score #rest range matches 1 run kill @e[type=falling_block,{ZSEL}]"]
    chain += [f"execute if score #rest range matches {k + 2} run {q}" for k, q in enumerate(slabs(-LOW))]
    last = len(slabs(LOW)) + 2
    chain += [f"execute if score #rest range matches {last} run kill @e[type=item,{ZSEL}]",
              f"execute if score #rest range matches {last} run scoreboard players set #armed range 0",
              "execute if score #rest range matches 1.. run scoreboard players add #rest range 1",
              f"execute if score #rest range matches {last + 1}.. run scoreboard players set #rest range 0"]
    # the Kaiju: FIRE, a rumble in the crater, and three seconds later something comes up out of it
    bx, by, bz = BREACH
    mid, kai = kit.centre(bx, by + 1, bz), "execute if score #kai range matches "
    roar = f"execute positioned {bx} {by} {bz} as @a[distance=..200] at @s run playsound "
    new = "execute as @e[tag=newk] run attribute @s "
    chain += ["execute store result score #kn range if entity @e[tag=kaiju]",
              f"{is_}4 {idle}if block {fire} lever[powered=true] if score #kn range matches ..2 run scoreboard players set #kai range 1",
              f"{is_}4 unless score #kai range matches 1 run setblock {fire} lever[face=floor,facing=north]",
              f"{kai}1.. run scoreboard players add #kai range 1",
              f"{kai}2 run {roar}entity.warden.emerge master @s ~ ~ ~ 1 0.6",
              f"{kai}2..60 run particle sculk_soul {mid} 3 1 3 0.08 12 force",
              f"{kai}2..60 run particle soul_fire_flame {mid} 2 2 2 0.1 30 force",
              f"{kai}2..60 run particle large_smoke {mid} 4 1 4 0.05 20 force",
              f"{kai}30..60 run particle dust{{color:[0.6,0.1,0.9],scale:4}} {mid} 4 6 4 0 40 force",
              f"{kai}25 run summon lightning_bolt {bx-12} {by+1} {bz-9}", f"{kai}40 run summon lightning_bolt {bx+3} {by+1} {bz-14}",
              f"{kai}52 run summon lightning_bolt {bx-9} {by+1} {bz+11}",
              f"{kai}60 store result score #k range run random value 1..{len(KAIJU)}",
              f"{kai}60 run particle explosion_emitter {mid} 5 4 5 0 12 force",
              f"{kai}60 run {roar}entity.ender_dragon.growl master @s ~ ~ ~ 1 0.5",
              f"{kai}60 run {roar}entity.generic.explode master @s ~ ~ ~ 1 0.5",
              f'{kai}60 positioned {bx} {by} {bz} run title @a[distance=..200] title {{text:"KAIJU",color:"dark_red"}}']
    chain += [f"execute if score #k range matches {n + 1} run summon {mob} {mid} {{Tags:[kaiju,specimen,newk],PersistenceRequired:1b{more}}}"
              for n, (mob, more) in enumerate(KAIJU)]
    chain += ["scoreboard players set #k range 0", new + "minecraft:scale base set 16", new + "minecraft:max_health modifier add k:h 15 add_multiplied_total",
              new + "minecraft:attack_damage modifier add k:a 15 add_multiplied_total", new + "minecraft:movement_speed modifier add k:s 1 add_multiplied_total",
              new + "minecraft:follow_range base set 128", new + "minecraft:knockback_resistance base set 1", new + "minecraft:step_height base set 6",
              "effect give @e[tag=newk] fire_resistance infinite 0 true",  # daylight, magma and soul fire are not to be what kills it
              "execute as @e[tag=newk] store result entity @s Health float 1 run attribute @s minecraft:max_health get",
              "tag @e[tag=newk] remove newk",
              f"{kai}80.. run scoreboard players set #kai range 0",
              # one that strays too far is brought back; the lever off takes them all away
              f"execute positioned {bx} {by} {bz} as @e[tag=kaiju,distance=160..] run tp @s {mid}",
              # armed and waiting: souls rising from the middle, and a heartbeat
              f"{is_}4 run particle sculk_soul {mid} 2 0.2 2 0.03 2 force",
              f"{is_}4 run particle dust{{color:[0.6,0.1,0.9],scale:3}} {mid} 2 0.5 2 0 4 force",
              f"{is_}4 run scoreboard players add #kb range 1",
              f"{is_}4 if score #kb range matches 40.. run {roar}entity.warden.heartbeat master @s ~ ~ ~ 1 0.6",
              "execute if score #kb range matches 40.. run scoreboard players set #kb range 0"]
    away4 = f"{is_}4 {idle}unless block {s[3]} lever[powered=true] run "
    chain += [away4 + "execute as @e[tag=kaiju] at @s run tp @s ~ -300 ~", away4 + "kill @e[tag=kaiju]", away4 + "scoreboard players set #armed range 0"]
    c.append("scoreboard objectives add range dummy")
    c.extend(f"scoreboard players set #{n} range 0" for n in ("armed", "fly", "vol", "setup", "busy", "orb", "snap", "rest", "kai", "kb", "kn"))
    c.extend(f"scoreboard players set #c{n} range {n}" for n in (20, 80))
    width = 12
    rows = -(-len(chain) // width)
    assert rows <= 24, "the wall of command blocks would come up into the control room"
    fill(-6, -8, -45, 6, -6, -12, "deepslate")  # where the blocks used to lie, flat
    fill(-7, -32, -12, 7, -30 + rows, -10, "deepslate")
    fill(-7, -8, -9, 5, -3, -9, "deepslate_bricks")  # the control room's wall again, in front of the blocks
    for slot in range(5):
        lx, ly, lz = lever(slot)
        put(lx, ly, lz, "lever[face=wall,facing=south]")
        sign(lx, ly + 1, lz, "south", str(slot + 1), SETUPS.get(slot, "spare"))
    site.rack(chain, (-6, -30, -11), "east", "up", width, power=True)
    c.append("gamerule command_block_output false")


PARTS = [bunker, pad, volcano, breach, floor, machine]

if __name__ == "__main__":
    kit.build(PARTS, c, timeout=1500, load=[f"{ZONE[0]} {ZONE[2]} {ZONE[3]} {Z+12}"])  # kept loaded while building, so it works from anywhere
