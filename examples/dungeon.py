#!/usr/bin/env python3
"""Build the dungeon: five dark mazes of netherite, one under the other, sealed in barrier.

    make script NAME=dungeon                build it (again)
    make script NAME=dungeon ARGS=--dry     count the commands without running them
    make script NAME=dungeon ARGS=machine   one part only: shell, levels, way_in, path, way_out, machine

The way in is hidden: a dirt path leaves the foot of West Shore station's stairs, climbs the hill to the north and
becomes a ledge one block wide round the hill's north-west face, to an iron door in the sheer north cliff (a stone
button beside it). Inside, round two corners, are a chest of torches and a pit. The way out is a small room under the
West Shore with a pool in its floor: a flooded passage leads from it up through the sea bed.

Each level is a maze of two-wide corridors with loops in it, so following a wall does not
solve it, around a middle room with a surprise of its own. Somewhere in or behind that room
is a pit; whoever drops into it arrives in a corner of the level below. The pit under the
fifth level leads to the room with the pool. Nothing but the pits joins the levels, the way in and the way out.

A level that someone has been in is put back as it was the moment nobody is in it: torches
gone, walls mended, doors shut, mobs and litter removed. So there is no going back up to a
level you knew. The levels can be dug through (slowly: it is netherite); the case of barrier
round the whole and between the levels cannot, and is never seen from inside.

To change a maze, change its seed in SEEDS; to change a room, change its function below.
"""
import random
import kit

X, Y, Z = 493, 36, 361  # the north-west corner of the first level's floor: under the hill west of the village, below the sea bed
N = 17  # cells along a side; a cell is two blocks wide with a wall of one between
W = 3 * N + 1  # so a level is this many blocks along a side, its outer walls included
LEVELS, PITCH = 5, 6  # a level is a floor, three of air and a ceiling, with one layer of barrier above
ROOM = range(6, 11)  # the cells the middle room takes, each way
R0, R1 = 1 + 3 * ROOM[0], 2 + 3 * ROOM[-1]  # the room's blocks, each way: 19..32
SEEDS = [11, 22, 33, 44, 55]
STARTS = [(0, 8), (16, 16), (0, 0), (16, 0), (0, 16)]  # the cell where you arrive on each level
STORE = -(LEVELS * PITCH)  # each level's untouched copy is kept this far below it
RACK = STORE - (LEVELS - 1) * PITCH - 3  # the command blocks' layer, under the copies
EXIT = (446, 44, 430)  # where the last pit lets you out: the room under the West Shore
SEA = (434, 47, 430)  # the sea bed where the flooded passage comes up, at its least x and z
LEDGE_Y, DOOR = 83, (501, 351)  # the ledge's blocks are at this height; the door is in the cliff at this x and z, above it
# The dirt path, from the station to the ledge: the ground blocks that become path. Found by a search over the terrain.
PATH = [(458, 70, 464), (457, 70, 464), (456, 70, 464), (455, 69, 464), (454, 68, 464), (454, 69, 463), (454, 70, 462), (454, 70, 461), (454, 71, 460), (454, 70, 459), (454, 70, 458), (454, 70, 457), (454, 70, 456), (454, 70, 455), (454, 70, 454), (454, 70, 453), (454, 69, 452), (454, 69, 451), (454, 70, 450), (454, 70, 449), (454, 70, 448), (454, 70, 447), (454, 70, 446), (454, 70, 445), (454, 70, 444), (454, 71, 443), (454, 71, 442), (454, 72, 441), (454, 73, 440), (455, 74, 440), (455, 75, 439), (455, 76, 438), (455, 77, 437), (455, 77, 436), (455, 77, 435), (455, 78, 434), (455, 78, 433), (455, 78, 432), (455, 78, 431), (455, 78, 430), (455, 78, 429), (455, 78, 428), (455, 78, 427), (455, 78, 426), (455, 79, 425), (455, 79, 424), (455, 79, 423), (455, 79, 422), (455, 79, 421), (455, 79, 420), (455, 80, 419), (455, 81, 418), (455, 82, 417), (455, 82, 416), (455, 83, 415), (455, 84, 414), (455, 85, 413), (455, 85, 412), (455, 85, 411), (455, 86, 410), (455, 86, 409), (455, 86, 408), (455, 86, 407), (455, 86, 406), (455, 87, 405), (455, 87, 404), (455, 87, 403), (455, 87, 402), (455, 87, 401), (455, 87, 400), (455, 86, 399), (455, 85, 398), (455, 84, 397), (455, 83, 396)]
# The ledge's blocks, with what the cliff beside each is made of. Between them the way is the cliff's own outcrops.
LEDGE = [(455, 395, 'dirt'), (455, 394, 'dirt'), (456, 393, 'dirt'), (456, 392, 'dirt'), (457, 390, 'stone'), (457, 387, 'dirt'), (457, 386, 'dirt'), (458, 386, 'dirt'), (458, 385, 'dirt'), (473, 378, 'dirt'), (474, 377, 'stone'), (474, 376, 'dirt'), (475, 375, 'dirt'), (475, 374, 'dirt'), (476, 373, 'dirt'), (476, 372, 'dirt'), (476, 371, 'dirt'), (475, 371, 'dirt'), (475, 370, 'dirt'), (474, 369, 'dirt'), (474, 367, 'dirt'), (475, 365, 'dirt'), (477, 364, 'dirt'), (478, 363, 'dirt'), (479, 362, 'dirt'), (480, 362, 'dirt'), (481, 361, 'dirt'), (482, 360, 'stone'), (482, 359, 'stone'), (483, 359, 'dirt'), (483, 358, 'dirt'), (484, 358, 'dirt'), (485, 358, 'dirt'), (486, 358, 'dirt'), (487, 358, 'stone'), (488, 358, 'stone'), (489, 358, 'dirt'), (489, 357, 'dirt'), (490, 356, 'dirt'), (490, 355, 'dirt'), (491, 354, 'dirt'), (492, 354, 'dirt'), (493, 353, 'dirt'), (494, 353, 'dirt'), (494, 352, 'dirt'), (495, 351, 'dirt'), (496, 350, 'dirt'), (497, 350, 'dirt'), (498, 350, 'dirt'), (499, 350, 'stone'), (500, 350, 'dirt'), (501, 350, 'dirt')]
PLAYERS = "@a"  # who the machine watches; a test without players watches stand-ins instead

site = kit.Site(X, Y, Z)
c = site.c
DIRS = ((1, 0), (-1, 0), (0, 1), (0, -1))


def who(sel=""):
    return f"{PLAYERS}[{sel}]" if PLAYERS == "@a" else f"{PLAYERS[:-1]},{sel}]"


def level(i):
    """Level i's own Site, its origin at the north-west corner of its floor."""
    lv = kit.Site(X, Y - PITCH * i, Z)
    lv.c = c
    return lv


def box(lv, x1, y1, z1, x2, y2, z2):
    """A selector's volume for these blocks of a level."""
    x, y, z = lv.at(x1, y1, z1)
    return f"x={x},y={y},z={z},dx={x2-x1},dy={y2-y1},dz={z2-z1}"


def maze(seed, start, door_ok):
    """A maze over the cells, with the middle room as one place in it: the walls opened, as pairs of neighbouring
    cells, and those of them that are the room's doorways. door_ok says where the room may have a doorway."""
    rnd = random.Random(seed)
    room = {(i, j) for i in ROOM for j in ROOM}
    node = lambda cell: "room" if cell in room else cell
    inside = lambda cell: 0 <= cell[0] < N and 0 <= cell[1] < N

    def ways(n):  # the walls that lead from this place to another
        cells = room if n == "room" else [n]
        out = [(a, (a[0] + dx, a[1] + dy)) for a in sorted(cells) for dx, dy in DIRS]
        return [(a, b) for a, b in out if inside(b) and node(b) != n and (node(a) != "room" and node(b) != "room" or door_ok(*((a, b) if a in room else (b, a))))]

    seen, stack, open_ = {start}, [start], []
    while stack:  # a depth-first walk gives long winding corridors
        new = [(a, b) for a, b in ways(stack[-1]) if node(b) not in seen]
        if not new:
            stack.pop()
            continue
        a, b = rnd.choice(new)
        open_.append((a, b))
        seen.add(node(b))
        stack.append(node(b))
    assert len(seen) == N * N - len(room) + 1, "the room's doorways leave part of the maze cut off"
    for i in range(N):  # then some more walls are opened, which makes the loops
        for j in range(N):
            for b in ((i + 1, j), (i, j + 1)):
                a = (i, j)
                if inside(b) and (a, b) not in open_ and (b, a) not in open_ and rnd.random() < (0.3 if "room" in (node(a), node(b)) else 0.1):
                    if node(a) != node(b) and ("room" not in (node(a), node(b)) or door_ok(*((a, b) if a in room else (b, a)))):
                        open_.append((a, b))
    doors = [(a, b) if a in room else (b, a) for a, b in open_ if (a in room) != (b in room)]
    return open_, doors


def gap(a, b):
    """The blocks of the wall between two neighbouring cells: x1, z1, x2, z2."""
    (i, j), (k, l) = sorted((a, b))
    return (3 * k, 1 + 3 * j, 3 * k, 2 + 3 * j) if k > i else (1 + 3 * i, 3 * l, 2 + 3 * i, 3 * l)


def carve(lv, open_):
    lv.fill(0, 0, 0, W - 1, 4, W - 1, "netherite_block")
    lv.fill(R0, 1, R0, R1, 3, R1, "air")
    opened = {frozenset(p) for p in open_}
    in_room = lambda i, j: i in ROOM and j in ROOM
    for j in range(N):  # each row's corridors in as few fills as may be
        i = 0
        while i < N:
            k = i
            while k + 1 < N and frozenset(((k, j), (k + 1, j))) in opened and not in_room(k, j) and not in_room(k + 1, j):
                k += 1
            if not in_room(i, j):
                lv.fill(1 + 3 * i, 1, 1 + 3 * j, 2 + 3 * k, 3, 2 + 3 * j, "air")
            i = k + 1
    for a, b in open_:
        x1, z1, x2, z2 = gap(a, b)
        if x1 != x2 or in_room(*a) != in_room(*b):  # the rest: north-south openings and the room's doorways
            lv.fill(x1, 1, z1, x2, 3, z2, "air")


def pit(lv, x1, z1, x2, z2, to, name, is_open=True):
    """A pit in the floor, open or still shut under a lid, and the commands that send whoever is in it on."""
    lv.fill(x1, 0, z1, x2, 0, z2, "air" if is_open else "gilded_blackstone")
    x, y, z = lv.at(x1, 0, z1)
    inside = who(f"x={x},y={y-1},z={z},dx={x2-x1},dy=0.7,dz={z2-z1}")
    return [f'title {inside} title "{name}"', f"execute as {inside} at @s run playsound block.portal.travel master @s ~ ~ ~ 0.3 1.5", f"tp {inside} {to}"]


def once(flag, when, commands):
    """Commands for the rack that run once, when the condition comes true: the flag keeps it to once, until the level is put back."""
    go = f"execute if score #{flag} maze matches 0 {when} run "
    return [go + q for q in commands] + [go + f"scoreboard players set #{flag} maze 1"]


# The middle rooms. Each builds itself in its level and gives back (commands for the rack, the flags it uses, where
# its doorways may be). Rooms are measured from the level's corner; the room is the blocks R0..R1 each way.
MID = (R0 + R1) // 2  # 25: the room's middle is between this block and the next


def doors_room(lv, i, rnd, doors, to, name):
    """Five doors in a row. Behind them: the way down, a chest, and three kinds of company."""
    lv.fill(R0, 1, R0 + 3, R1, 3, R0 + 3, "netherite_block")
    chain, flags = [], []
    kinds = ["pit", "zombies", "chest", "bats", "skeleton"]
    rnd.shuffle(kinds)
    for k, kind in enumerate(kinds):
        x = R0 + 3 * k
        if k:
            lv.fill(x - 1, 1, R0, x - 1, 3, R0 + 2, "netherite_block")
        lv.put(x, 1, R0 + 3, "dark_oak_door[facing=north,half=lower]")
        lv.put(x, 2, R0 + 3, "dark_oak_door[facing=north,half=upper]")
        opened = f"if block {lv.pos(x, 1, R0 + 3)} dark_oak_door[open=true]"
        spot = lambda dx, dz: kit.centre(*lv.at(x + dx, 1, R0 + dz))
        if kind == "pit":
            chain += pit(lv, x, R0, x + 1, R0 + 1, to, name)
        elif kind == "chest":
            lv.put(x, 1, R0, "chest[facing=south]")
            c.extend(f"item replace block {lv.pos(x, 1, R0)} container.{n} with {item}" for n, item in enumerate(("torch 32", "bread 8", "cooked_beef 4")))
        else:
            flag = f"a{k}"
            flags.append(flag)
            summons = {"zombies": [f"summon zombie {spot(0, 0)} {KEPT}", f"summon zombie {spot(1, 1)} {KEPT}"], "skeleton": [f"summon skeleton {spot(0, 0)} {BOW}"],
                       "bats": [f"summon bat {spot(dx, dz)}" for dx in (0, 1) for dz in (0, 1, 2)]}[kind]
            chain += once(flag, opened, summons)
    return chain, flags


# The Control Room's mob guard kills hostile mobs near anyone in a diamond helmet, but spares those tagged `specimen`:
# the dungeon's mobs are, or its surprises would vanish as they appeared.
KEPT = "{Tags:[specimen]}"
BOW = '{Tags:[specimen],equipment:{mainhand:{id:"minecraft:bow"}}}'
doors_room.ok = lambda rc, oc: rc[1] >= ROOM[0] + 2 and oc[1] >= ROOM[0] + 2  # no doorway into the closets at the north end


def treasure_room(lv, i, rnd, doors, to, name):
    """A lit chest on a block of gold. Taking the golden apples brings lava from the ceiling, for a while, and opens the way down."""
    lv.put(MID, 1, MID, "gold_block")
    lv.put(MID, 2, MID, "chest[facing=south]")
    lv.put(MID, 3, MID, "lantern[hanging=true]")
    chest = lv.pos(MID, 2, MID)
    c.extend(f"item replace block {chest} container.{n} with {item}" for n, item in ((13, "golden_apple 2"), (12, "torch 32"), (14, "cooked_beef 8"), (4, "emerald 3")))
    chain = pit(lv, R1 - 1, R1 - 1, R1, R1, to, name, is_open=False)
    lava = [f"setblock {lv.pos(MID + dx, 3, MID + dz)} lava" for dx, dz in ((3, 0), (-3, 0), (0, 3), (0, -3), (2, 2), (-2, 2), (2, -2), (-2, -2))]
    room = who(box(lv, R0, 0, R0, R1, 4, R1))
    chain += once("t1", f"unless data block {chest} Items[{{Slot:13b}}]",
                  lava + [f"fill {lv.pos(R1 - 1, 0, R1 - 1)} {lv.pos(R1, 0, R1)} air", f'title {room} title {{text:"Run!",color:"red"}}',
                          f"execute as {room} at @s run playsound entity.blaze.shoot master @s ~ ~ ~ 1 0.5"])
    # the lava runs for ten seconds and is then gone, so that the way down in the corner can be reached
    chain += ["execute if score #t1 maze matches 1 run scoreboard players add #lava maze 1",
              f"execute if score #lava maze matches 200.. run fill {lv.pos(R0, 1, R0)} {lv.pos(R1, 3, R1)} air replace lava"]
    return chain, ["t1", "lava"]


treasure_room.lit = True  # its lantern keeps mobs from spawning, and lava cannot flow where the dim light is


def glass_room(lv, i, rnd, doors, to, name):
    """A little maze of glass, hard to see in the dark, with the way down in the middle of it."""
    lv.fill(R0, 1, R0, R1 - 1, 3, R1 - 1, "glass")
    cell = lambda a, b: (R0 + 1 + 2 * a, R0 + 1 + 2 * b)
    seen, stack, n = {(2, 3)}, [(2, 3)], 6
    while stack:
        a, b = stack[-1]
        new = [(a + dx, b + dy) for dx, dy in DIRS if 0 <= a + dx < n and 0 <= b + dy < n and (a + dx, b + dy) not in seen]
        if not new:
            stack.pop()
            continue
        nxt = rnd.choice(new)
        (x1, z1), (x2, z2) = cell(a, b), cell(*nxt)
        lv.fill(x1, 1, z1, x2, 3, z2, "air")
        seen.add(nxt)
        stack.append(nxt)
    for x, z in ((R1 - 1, cell(0, rnd.randrange(n))[1]), (cell(rnd.randrange(n), 0)[0], R1 - 1)):  # two ways in, from the east and the south
        lv.fill(x, 1, z, x, 3, z, "air")
    x, z = cell(2, 3)
    return pit(lv, x, z, x, z, to, name), []


glass_room.ok = lambda rc, oc: oc[0] > ROOM[-1] or oc[1] > ROOM[-1]  # doorways only on the sides the glass leaves open


def ambush_room(lv, i, rnd, doors, to, name):
    """An empty hall with four pillars. Walk to the middle and the doorways are barred until what comes is dead."""
    for x in (R0 + 3, R1 - 4):
        for z in (R0 + 3, R1 - 4):
            lv.fill(x, 1, z, x + 1, 3, z + 1, "netherite_block")
    chain = pit(lv, MID, MID, MID + 1, MID + 1, to, name, is_open=False)
    bars = [f"fill {lv.pos(x1, 1, z1)} {lv.pos(x2, 3, z2)} %s" for x1, z1, x2, z2 in (gap(a, b) for a, b in doors)]
    spot = lambda dx, dz: kit.centre(*lv.at(R0 + dx, 1, R0 + dz))
    mobs = [f"summon zombie {spot(1, 1)} {{Tags:[maze_mob,specimen]}}", f"summon zombie {spot(12, 12)} {{Tags:[maze_mob,specimen]}}", f"summon zombie {spot(1, 12)} {{Tags:[maze_mob,specimen]}}",
            f"summon skeleton {spot(12, 1)} {{Tags:[maze_mob,specimen],equipment:{{mainhand:{{id:\"minecraft:bow\"}}}}}}", f"summon spider {spot(6, 1)} {{Tags:[maze_mob,specimen]}}"]
    room = who(box(lv, R0, 0, R0, R1, 4, R1))
    chain += once("t3", "if entity " + who(box(lv, MID - 2, 0, MID - 2, MID + 3, 4, MID + 3)),
                  [b % "iron_bars" for b in bars] + mobs + [f'title {room} title {{text:"Ambush!",color:"red"}}',
                                                            f"execute as {room} at @s run playsound block.iron_door.close master @s ~ ~ ~ 1 0.5"])
    # the way down opens when they are all dead, and never in the first three seconds
    chain.append("execute if score #t3 maze matches 1 run scoreboard players add #amb maze 1")
    chain.append("execute if score #t3 maze matches 1 if score #amb maze matches 60.. unless entity @e[tag=maze_mob] run scoreboard players set #t3 maze 2")
    won = "execute if score #t3 maze matches 2 run "
    chain += [won + b % "air" for b in bars] + [won + f"fill {lv.pos(MID, 0, MID)} {lv.pos(MID + 1, 0, MID + 1)} air",
                                                  won + f"execute as {room} at @s run playsound entity.player.levelup master @s ~ ~ ~ 1 1", won + "scoreboard players set #t3 maze 3"]
    return chain, ["t3", "amb"]


def lever_room(lv, i, rnd, doors, to, name):
    """Four levers. One opens the way down; the others do other things."""
    chain = pit(lv, MID, MID, MID + 1, MID + 1, to, name, is_open=False)
    kinds = ["open", "mobs", "dark", "tnt"]
    rnd.shuffle(kinds)
    room = who(box(lv, R0, 0, R0, R1, 4, R1))
    for k, (kind, (x, z)) in enumerate(zip(kinds, ((R0 + 2, R0 + 2), (R1 - 2, R0 + 2), (R0 + 2, R1 - 2), (R1 - 2, R1 - 2)))):
        lv.put(x, 1, z, "polished_blackstone")
        lv.put(x, 2, z, "lever[face=floor,facing=north]")
        near = lambda dx, dz: kit.centre(*lv.at(x + dx, 1, z + dz))
        does = {"open": [f"fill {lv.pos(MID, 0, MID)} {lv.pos(MID + 1, 0, MID + 1)} air", f"execute as {room} at @s run playsound entity.player.levelup master @s ~ ~ ~ 1 1"],
                "mobs": [f"summon zombie {near(1, 1)} {KEPT}", f"summon zombie {near(-1, 1)} {KEPT}", f"summon zombie {near(1, -1)} {KEPT}"],
                "dark": [f"effect give {room} darkness 20", f"summon bat {near(1, 0)}", f"summon bat {near(0, 1)}", f"summon bat {near(-1, 0)}", f"summon bat {near(0, -1)}"],
                "tnt": [f"summon tnt {kit.centre(*lv.at(x + 1, 1, z))} {{fuse:60}}"]}[kind]
        chain += once(f"l{k}", f"if block {lv.pos(x, 2, z)} lever[powered=true]", does)
    return chain, [f"l{k}" for k in range(4)]


ROOMS = [doors_room, treasure_room, glass_room, ambush_room, lever_room]
BUILT = []  # per level, once levels() has run: (its room's commands, its flags)


def arrive(i):
    """Where you land on level i, or outside after the last."""
    if i == LEVELS:
        return kit.centre(*EXIT)
    a, b = STARTS[i]
    return kit.centre(*level(i).at(1 + 3 * a, 1, 1 + 3 * b))


def shell():
    """The case of barrier: round the whole, over the top, under the bottom, and between the levels."""
    lo, hi = RACK - 2, 5
    for x1, z1, x2, z2 in ((-1, -1, -1, W), (W, -1, W, W), (-1, -1, W, -1), (-1, W, W, W)):
        site.fill(x1, lo, z1, x2, hi, z2, "barrier")
    for y in [hi, lo] + [-PITCH * i - 1 for i in range(LEVELS)]:
        site.fill(-1, y, -1, W, y, W, "barrier")
    # where a cave or water touches the case, rock covers it, so that nothing shows through
    faces = [(-2, y1, -2, -2, y2, W + 1) for y1, y2 in ((lo, -Y - 1), (-Y, hi))] + [(W + 1, y1, -2, W + 1, y2, W + 1) for y1, y2 in ((lo, -Y - 1), (-Y, hi))]
    faces += [(-1, y1, z, W, y2, z) for z in (-2, W + 1) for y1, y2 in ((lo, -Y - 1), (-Y, hi))] + [(-1, y, -1, W, y, W) for y in (lo - 1, hi + 1)]
    for x1, y1, z1, x2, y2, z2 in faces:
        for hole in ("#minecraft:air", "water", "lava"):
            site.fill(x1, y1, z1, x2, y2, z2, f"{'deepslate' if Y + y2 < 0 else 'stone'} replace {hole}")


def levels():
    for i in range(LEVELS):
        lv, room, rnd = level(i), ROOMS[i], random.Random(SEEDS[i] + 1000)
        open_, doors = maze(SEEDS[i], STARTS[i], getattr(room, "ok", lambda rc, oc: True))
        carve(lv, open_)
        BUILT.append(room(lv, i, rnd, doors, arrive(i + 1), f"Level {i + 2}" if i + 1 < LEVELS else "Out"))
        lv.fill(0, 1, 0, W - 1, 1, W - 1, "light[level=1] replace air")  # too dim to see by, but nothing spawns in it
        if getattr(room, "lit", False):
            lv.fill(R0, 1, R0, R1, 1, R1, "air replace light")
        c.append(f"kill @e[type=item,{box(lv, 0, 0, 0, W - 1, 4, W - 1)}]")
        c.append(f"clone {lv.pos(0, 0, 0)} {lv.pos(W - 1, 4, W - 1)} {lv.pos(0, STORE, 0)}")  # its untouched copy


def tp_pit(x, y, z, x2, z2, to, name):
    """The commands that send on whoever stands in a pit whose bottom air is these blocks."""
    inside = who(f"x={x},y={y},z={z},dx={x2-x},dy=0.7,dz={z2-z}")
    return [f'title {inside} title "{name}"', f"execute as {inside} at @s run playsound block.portal.travel master @s ~ ~ ~ 0.3 1.5", f"tp {inside} {to}"]


def way_in():
    """The ledge round the hill, the iron door in the north cliff, and behind it the torches and the first pit."""
    L, (x, z) = LEDGE_Y, DOOR
    c.extend(f"execute if block {lx} {L} {lz} #minecraft:replaceable run setblock {lx} {L} {lz} {block}" for lx, lz, block in LEDGE)
    # the passage: south from the door, east, south again; the torch is round both corners, so no light reaches the door
    for x1, z1, x2, z2 in ((x, z + 1, x, z + 6), (x + 1, z + 6, x + 6, z + 6), (x + 6, z + 7, x + 6, z + 14), (x + 7, z + 9, x + 7, z + 10)):
        c.extend(kit.fills(x1, L + 1, z1, x2, L + 2, z2, "air"))
    c.extend(kit.fills(x, L + 1, z + 1, x, L + 1, z + 3, "light[level=1]"))  # the stretch the torch does not reach: nothing spawns in it
    c.extend(kit.fills(x + 6, L - 1, z + 13, x + 6, L, z + 14, "air"))  # the pit
    c.extend([f"setblock {x} {L + 1} {z} iron_door[facing=south,half=lower]", f"setblock {x} {L + 2} {z} iron_door[facing=south,half=upper]",
          f"setblock {x + 1} {L + 2} {z - 1} stone_button[face=wall,facing=north]",  # outside, on the cliff beside the door
          f"setblock {x} {L + 2} {z + 1} stone_button[face=ceiling,facing=north]",  # inside, overhead
          f"setblock {x + 7} {L + 1} {z + 9} chest[facing=west]", f"setblock {x + 7} {L + 1} {z + 10} torch",
          f"setblock {x + 7} {L + 2} {z + 9} " + kit.sign("west", "You will", "need these", glow=False)])
    c.extend(f"item replace block {x + 7} {L + 1} {z + 9} container.{n} with torch 64" for n in range(27))


def path():
    """The path of coarse dirt from the station to the ledge. A block becomes path only if it is the ground's surface, at the
    height the search found or one off it, so that ground someone has levelled since is followed and nothing built is touched."""
    for x, y, z in PATH:
        for h in (y - 1, y, y + 1):
            c.append(f"execute unless block {x} {h} {z} #minecraft:replaceable if block {x} {h + 1} {z} #minecraft:replaceable run setblock {x} {h} {z} coarse_dirt")  # darker than the dry grass, and one colour all the way
        c.append(f"fill {x} {y} {z} {x} {y + 2} {z} air replace #minecraft:replaceable")


def way_out():
    """The room under the West Shore where the last pit lets you out, and the flooded passage from its pool to the sea bed."""
    x, y, z = EXIT
    sx, sy, sz = SEA
    for q in (f"fill {x - 5} {y - 1} {z - 2} {x + 2} {y + 3} {z + 3} stone", f"fill {x - 4} {y} {z - 1} {x + 1} {y + 2} {z + 2} air",
              f"setblock {x + 1} {y + 2} {z} lantern[hanging=true]",
              f"fill {sx - 1} {y - 4} {z - 1} {x - 2} {y - 1} {z + 2} stone", f"fill {sx - 1} {y - 4} {sz - 1} {sx + 2} {sy} {sz + 2} stone replace #minecraft:replaceable",
              f"fill {sx} {y - 3} {z} {x - 3} {y - 2} {z + 1} water", f"fill {x - 4} {y - 3} {z} {x - 3} {y - 1} {z + 1} water", f"fill {sx} {y - 3} {sz} {sx + 1} {sy} {sz + 1} water"):
        c.append(q)


def machine():
    """The command blocks, under everything: the rooms' surprises, the pits, and putting back a level nobody is in."""
    if not BUILT:
        saved = len(c)
        levels()
        del c[saved:]
    L, (x, z) = LEDGE_Y, DOOR
    chain = tp_pit(x + 6, L - 1, z + 13, x + 6, z + 14, arrive(0), "Level 1")
    for i, (room, flags) in enumerate(BUILT):
        lv = level(i)
        space = box(lv, 0, 0, 0, W - 1, 4, W - 1)
        chain += room
        chain.append(f"execute if entity {who(space)} run scoreboard players set #d{i} maze 1")
        back = f"execute if score #d{i} maze matches 1 unless entity {who(space)} run "
        chain += [back + f"execute as @e[type=!player,tag=!mf,{space}] at @s run tp @s ~ -300 ~",  # out of sight first, so nothing is dropped here
                  back + "kill @e[type=!player,tag=!mf,y=-400,dy=150]",
                  back + f"clone {lv.pos(0, STORE, 0)} {lv.pos(W - 1, STORE + 4, W - 1)} {lv.pos(0, 0, 0)}"]
        chain += [back + f"scoreboard players set #{f} maze 0" for f in flags] + [back + f"scoreboard players set #d{i} maze 0"]
    c.append("scoreboard objectives add maze dummy")
    names = [f for _, flags in BUILT for f in flags] + [f"d{i}" for i in range(LEVELS)]
    c.extend(f"scoreboard players set #{f} maze 0" for f in names)
    site.fill(0, RACK - 1, 0, W - 1, RACK + 1, W - 1, "air")
    site.rack(chain, (1, RACK, 1), "east", "south", 24, power=True)
    c.append("gamerule command_block_output false")


PARTS = [shell, levels, way_in, path, way_out, machine]

if __name__ == "__main__":
    kit.build(PARTS, c, timeout=1500, load=["430 349 548 465"])
