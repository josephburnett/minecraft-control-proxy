#!/usr/bin/env python3
"""Build the Badlands test range: an observation bunker, a control room under it, and a launch pad.

    make script NAME=bunker              build it (again)
    make script NAME=bunker ARGS=--dry   count the commands without running them

The bunker is a pit one block deep that you step down into from the south, with a roofed
front and a window looking north over the plain, away from the station. On its console is
the one FIRE lever, a light that is lit when something is armed, and a sign naming it.

Stairs in the pit's east side go down to the control room. Its north wall has a row of
setup levers, one per thing that can be set up. Turning one on sets that thing up and arms
it (and turns any other off); turning it off takes it away. FIRE then sets it off, and both
levers switch themselves back off when it is over.

The first setup is a rocket on the pad, forty blocks north. It is made of display entities,
so it flies smoothly and breaks nothing: a countdown, liftoff, and an explosion high up.
To add a setup: give it a slot in SETUPS and its commands in machine().
"""
import sys

X, Z, G = 184, -438, 70  # the middle of the bunker, and the ground block there (you stand on it at G + 1)
PAD = (184, 72, -482)  # the launch pad's centre block (its top)
SETUPS = {0: "Rocket"}  # slot (0-4, west to east on the control room's wall) -> name; the number armed is slot + 1
DARK, FLOOR = "deepslate_tiles", "polished_andesite"
c = []


def fill(x1, y1, z1, x2, y2, z2, block):
    c.append(f"fill {X+x1} {G+y1} {Z+z1} {X+x2} {G+y2} {Z+z2} {block}")


def put(x, y, z, block):
    c.append(f"setblock {X+x} {G+y} {Z+z} {block}")


def pos(x, y, z):
    return f"{X+x} {G+y} {Z+z}"


def sign(x, y, z, facing, *lines):
    text = ",".join('"%s"' % t for t in (list(lines) + [""] * 4)[:4])
    put(x, y, z, "oak_wall_sign[facing=%s]{front_text:{has_glowing_text:1b,messages:[%s]}}" % (facing, text))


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
    c.append(f"fill {x-8} {y+1} {z-8} {x+8} {y+24} {z+8} air")
    c.append(f"fill {x-6} {y-5} {z-6} {x+6} {y-1} {z+6} stone replace #minecraft:replaceable")
    c.append(f"fill {x-6} {y} {z-6} {x+6} {y} {z+6} smooth_stone")
    for i in range(-6, 7):
        tint = ("yellow" if i % 2 else "black") + "_concrete"
        c.extend(f"setblock {px} {y} {pz} {tint}" for px, pz in ((x + i, z - 6), (x + i, z + 6), (x - 6, z + i), (x + 6, z + i)))
    c.extend(f"setblock {x+dx} {y} {z+dz} sea_lantern" for dx in (-4, 4) for dz in (-4, 4))
    c.append(f"fill {x-4} {y+1} {z} {x-4} {y+12} {z} iron_bars")  # a gantry beside the rocket
    c.append(f"fill {x-3} {y+9} {z} {x-2} {y+9} {z} iron_bars")
    c.append(f"setblock {x-4} {y+13} {z} lantern")
    # The rocket: blocks shown as display entities, all standing on one spot and moved together.
    # Each is (tag, block, size x y z, offset x y z); it waits out of sight, deep under the pad.
    parts = [
        ("engine", "polished_blackstone", (1.4, 1, 1.4), (-0.7, 0, -0.7)), ("body", "white_concrete", (2, 9, 2), (-1, 1, -1)),
        ("band", "red_concrete", (2.1, 1, 2.1), (-1.05, 6, -1.05)), ("nose", "red_concrete", (1.5, 1.5, 1.5), (-0.75, 10, -0.75)),
        ("cone", "red_concrete", (0.9, 1.2, 0.9), (-0.45, 11.5, -0.45)), ("tip", "iron_block", (0.3, 1, 0.3), (-0.15, 12.7, -0.15)),
        ("port", "light_blue_stained_glass", (0.8, 0.8, 0.1), (-0.4, 7.5, 1)),
        ("fin1", "red_concrete", (0.3, 3, 1.2), (-0.15, 0, 1)), ("fin2", "red_concrete", (0.3, 3, 1.2), (-0.15, 0, -2.2)),
        ("fin3", "red_concrete", (1.2, 3, 0.3), (1, 0, -0.15)), ("fin4", "red_concrete", (1.2, 3, 0.3), (-2.2, 0, -0.15)),
    ]
    c.append("kill @e[type=block_display,tag=rocket]")
    for tag, block, (sx, sy, sz), (tx, ty, tz) in parts:
        c.append(f"summon block_display {x}.5 -50 {z}.5 {{Tags:[rocket,rocket_{tag}]}}")
        c.append("data merge entity @e[tag=rocket_%s,limit=1] {teleport_duration:2,view_range:6f,brightness:{sky:15,block:15},block_state:\"minecraft:%s\","
                 "transformation:[%sf,0f,0f,%sf,0f,%sf,0f,%sf,0f,0f,%sf,%sf,0f,0f,0f,1f]}" % (tag, block, sx, tx, sy, ty, sz, tz))


def machine():
    """The command blocks: one chain behind the control room's north wall, running every tick."""
    x, y, z = PAD
    home, away = f"{x}.5 {y+1} {z}.5", f"{x}.5 -50 {z}.5"
    fire, light, armed = pos(*FIRE), pos(*LIGHT), pos(*ARMED)
    s = {slot: pos(*lever(slot)) for slot in range(5)}
    here = f"positioned {X} {G} {Z}"
    fly = "execute if score #fly range matches "
    is_ = "execute if score #armed range matches "
    off = "lever[face=wall,facing=south]"
    chain = []
    for slot in SETUPS:  # a setup lever on, with nothing armed and nothing flying: set it up; any other lever goes off
        chain.append(f"execute if block {s[slot]} lever[powered=true] if score #armed range matches 0 if score #fly range matches 0 run scoreboard players set #setup range {slot + 1}")
    for slot in range(5):
        chain.append(f"execute if score #setup range matches 1.. unless score #setup range matches {slot + 1} run setblock {s[slot]} {off}")
    chain += [
        # setup 1: the rocket comes back to the pad
        f"execute if score #setup range matches 1 run tp @e[tag=rocket] {home}",
        "execute if score #setup range matches 1.. run scoreboard players operation #armed range = #setup range",
        "scoreboard players set #setup range 0",
        # its lever turned off again before firing: take it away
        f"{is_}1 if score #fly range matches 0 unless block {s[0]} lever[powered=true] run tp @e[tag=rocket] {away}",
        f"{is_}1 if score #fly range matches 0 unless block {s[0]} lever[powered=true] run scoreboard players set #armed range 0",
        # the bunker's light and sign
        f"{is_}1.. run setblock {light} sea_lantern",
        f"{is_}0 run setblock {light} polished_deepslate",
        f'{is_}0 run data modify block {armed} front_text.messages[1] set value "nothing"',
    ]
    chain += [f'{is_}{slot + 1} run data modify block {armed} front_text.messages[1] set value "{name}"' for slot, name in SETUPS.items()]
    chain += [
        # FIRE: with nothing armed it just clicks back
        f"{is_}0 if score #fly range matches 0 run setblock {fire} lever[face=floor,facing=north]",
        f"{is_}1 if score #fly range matches 0 if block {fire} lever[powered=true] run scoreboard players set #fly range 1",
        # the rocket's flight, by the tick: 3, 2, 1, liftoff, faster, faster, gone
        f"{fly}1.. run scoreboard players add #fly range 1",
        f'{fly}2 {here} run title @a[distance=..120] title "3"',
        f'{fly}22 {here} run title @a[distance=..120] title "2"',
        f'{fly}42 {here} run title @a[distance=..120] title "1"',
        f'{fly}62 {here} run title @a[distance=..120] title {{text:"Liftoff",color:"gold"}}',
        f"{fly}42..130 at @e[tag=rocket_engine] run particle campfire_cosy_smoke ~ ~ ~ 1.2 0.3 1.2 0.02 8 force",
        f"{fly}42.. at @e[tag=rocket_engine] run particle flame ~ ~-0.8 ~ 0.4 0.7 0.4 0.02 40 force",
        f"{fly}62 as @a[distance=..300] at @s run playsound entity.generic.explode master @s ~ ~ ~ 1 0.5",
        f"{fly}62..99 as @e[tag=rocket] at @s run tp @s ~ ~0.25 ~",
        f"{fly}100..139 as @e[tag=rocket] at @s run tp @s ~ ~0.6 ~",
        f"{fly}140..219 as @e[tag=rocket] at @s run tp @s ~ ~1.4 ~",
        f"{fly}220 at @e[tag=rocket_engine] run particle explosion_emitter ~ ~6 ~ 5 5 5 0 14 force",
        f"{fly}220 at @e[tag=rocket_engine] run particle firework ~ ~6 ~ 6 6 6 0.4 600 force",
        f"{fly}220 as @a[distance=..300] at @s run playsound entity.generic.explode master @s ~ ~ ~ 1 0.6",
        f"{fly}220 as @a[distance=..300] at @s run playsound entity.firework_rocket.large_blast_far master @s ~ ~ ~ 1 0.8",
        f"{fly}220 run tp @e[tag=rocket] {away}",
        f"{fly}220 run setblock {s[0]} {off}",
        f"{fly}220 run setblock {fire} lever[face=floor,facing=north]",
        f"{fly}220 run scoreboard players set #armed range 0",
        f"{fly}220.. run scoreboard players set #fly range 0",
    ]
    c.append("scoreboard objectives add range dummy")
    c.extend(f"scoreboard players set #{n} range 0" for n in ("armed", "fly", "setup"))
    width = 12
    fill(-6, -8, -15, -6 + width - 1, -6, -11, "deepslate")
    for i, command in enumerate(chain):
        row, col = divmod(i, width)
        assert row < 5 and "'" not in command
        px = -6 + (col if row % 2 == 0 else width - 1 - col)
        facing = "north" if col == width - 1 else "east" if row % 2 == 0 else "west"
        put(px, -7, -11 - row, ("chain_command_block" if i else "repeating_command_block") + f"[facing={facing}]")
        c.append("data merge block %s {%sCommand:'%s'}" % (pos(px, -7, -11 - row), "auto:1b," if i else "", command))
    put(-6, -8, -11, "redstone_block")  # power for the first block, put in last so that it notices
    c.append("gamerule command_block_output false")


PARTS = [bunker, pad, machine]


def main():
    from mcs import MC
    only = [a for a in sys.argv[1:] if not a.startswith("--")]
    assert all(a in [p.__name__ for p in PARTS] for a in only), "parts are: " + ", ".join(p.__name__ for p in PARTS)
    for part in PARTS:
        if not only or part.__name__ in only:
            part()
    assert max(map(len, c)) <= 256, "a command is too long for the game: " + max(c, key=len)
    print(f"{len(c)} commands")
    if "--dry" in sys.argv:
        return
    m = MC()
    area = f"{X-20} {PAD[2]-12} {X+20} {Z+12}"  # kept loaded while building, so it works from anywhere
    m.call("run_commands", {"commands": ["forceload add " + area], "quiet": True, "stop_on_error": False})
    bad = 0
    for i in range(0, len(c), 40):
        r = m.call("run_commands", {"commands": c[i:i + 40], "quiet": True, "stop_on_error": False, "timeout_ms": 1500})
        for x in r["results"]:
            out = str(x.get("output"))
            if not x["success"] and not any(ok in out for ok in ("No blocks were filled", "Could not set the block", "No entity was found", "already")):
                bad += 1
                print("FAILED", x["command"][:100], out[:120])
    m.call("run_commands", {"commands": ["forceload remove " + area], "quiet": True, "stop_on_error": False})
    print("built" if not bad else f"built, with {bad} failures")


if __name__ == "__main__":
    main()
