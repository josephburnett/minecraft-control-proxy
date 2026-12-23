#!/usr/bin/env python3
"""Build the dungeon: five dark mazes of netherite, one under the other, sealed in barrier.

    make script NAME=dungeon                build it (again)
    make script NAME=dungeon ARGS=--dry     count the commands without running them
    make script NAME=dungeon ARGS=machine   one part only: shell, levels, machine

Each level is a maze of two-wide corridors with loops in it, so following a wall does not
solve it, around a middle room with a surprise of its own. Somewhere in or behind that room
is a pit; whoever drops into it arrives in a corner of the level below. The pit under the
fifth level leads out.

A level that someone has been in is put back as it was the moment nobody is in it: torches
gone, walls mended, doors shut, mobs and litter removed. So there is no going back up to a
level you knew. The levels can be dug through (slowly: it is netherite); the case of barrier
round the whole and between the levels cannot, and is never seen from inside.

To change a maze, change its seed in SEEDS; to change a room, change its function below.
"""
import random
import kit

X, Y, Z = 1000, 60, 1000  # the north-west corner of the first level's floor
N = 17  # cells along a side; a cell is two blocks wide with a wall of one between
W = 3 * N + 1  # so a level is this many blocks along a side, its outer walls included
LEVELS, PITCH = 5, 6  # a level is a floor, three of air and a ceiling, with one layer of barrier above
ROOM = range(6, 11)  # the cells the middle room takes, each way
R0, R1 = 1 + 3 * ROOM[0], 2 + 3 * ROOM[-1]  # the room's blocks, each way: 19..32
SEEDS = [11, 22, 33, 44, 55]
STARTS = [(0, 8), (16, 16), (0, 0), (16, 0), (0, 16)]  # the cell where you arrive on each level
STORE = -(LEVELS * PITCH)  # each level's untouched copy is kept this far below it
RACK = STORE - (LEVELS - 1) * PITCH - 3  # the command blocks' layer, under the copies
EXIT = (X + W + 4, Y - (LEVELS - 1) * PITCH + 1, Z + W // 2)  # where the last pit lets you out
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
            summons = {"zombies": [f"summon zombie {spot(0, 0)}", f"summon zombie {spot(1, 1)}"], "skeleton": [f"summon skeleton {spot(0, 0)} {BOW}"],
                       "bats": [f"summon bat {spot(dx, dz)}" for dx in (0, 1) for dz in (0, 1, 2)]}[kind]
            chain += once(flag, opened, summons)
    return chain, flags


BOW = '{equipment:{mainhand:{id:"minecraft:bow"}}}'
doors_room.ok = lambda rc, oc: rc[1] >= ROOM[0] + 2 and oc[1] >= ROOM[0] + 2  # no doorway into the closets at the north end


def treasure_room(lv, i, rnd, doors, to, name):
    """A lit chest on a block of gold. Taking the golden apples brings lava from the ceiling and opens the way down."""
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
    return chain, ["t1"]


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
    mobs = [f"summon zombie {spot(1, 1)} {{Tags:[maze_mob]}}", f"summon zombie {spot(12, 12)} {{Tags:[maze_mob]}}", f"summon zombie {spot(1, 12)} {{Tags:[maze_mob]}}",
            f"summon skeleton {spot(12, 1)} {{Tags:[maze_mob],equipment:{{mainhand:{{id:\"minecraft:bow\"}}}}}}", f"summon spider {spot(6, 1)} {{Tags:[maze_mob]}}"]
    room = who(box(lv, R0, 0, R0, R1, 4, R1))
    chain += once("t3", "if entity " + who(box(lv, MID - 2, 0, MID - 2, MID + 3, 4, MID + 3)),
                  [b % "iron_bars" for b in bars] + mobs + [f'title {room} title {{text:"Ambush!",color:"red"}}',
                                                            f"execute as {room} at @s run playsound block.iron_door.close master @s ~ ~ ~ 1 0.5"])
    won = "execute if score #t3 maze matches 1 unless entity @e[tag=maze_mob] run "
    chain += [won + b % "air" for b in bars] + [won + f"fill {lv.pos(MID, 0, MID)} {lv.pos(MID + 1, 0, MID + 1)} air",
                                                  won + f"execute as {room} at @s run playsound entity.player.levelup master @s ~ ~ ~ 1 1", won + "scoreboard players set #t3 maze 2"]
    return chain, ["t3"]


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
                "mobs": [f"summon zombie {near(1, 1)}", f"summon zombie {near(-1, 1)}", f"summon zombie {near(1, -1)}"],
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
    # the way in: a doorway through the first level's west wall and the case, at its first cell
    a, b = STARTS[0]
    site.fill(-1, 1, 1 + 3 * b, 0, 3, 2 + 3 * b, "air")
    c.append(f"clone {site.pos(0, 0, 0)} {site.pos(W - 1, 4, W - 1)} {site.pos(0, STORE, 0)}")


def machine():
    """The command blocks, under everything: the rooms' surprises, the pits, and putting back a level nobody is in."""
    if not BUILT:
        saved = len(c)
        levels()
        del c[saved:]
    chain = []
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


PARTS = [shell, levels, machine]

if __name__ == "__main__":
    kit.build(PARTS, c, timeout=1500, load=[f"{X-2} {Z-2} {X+W+8} {Z+W+1}"])
