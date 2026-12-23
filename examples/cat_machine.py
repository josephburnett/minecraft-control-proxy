#!/usr/bin/env python3
"""Build the cat machine: a basement under the timber house whose command blocks turn every mob in the yard into a cat.

    make script NAME=cat_machine             build it (again)
    make script NAME=cat_machine ARGS=--dry  count the commands without running them

Anything alive that comes inside the yard fence becomes a cat where it stands, every tick,
for as long as someone is near enough for the yard to be loaded. Players, cats, tamed
animals, armour stands and Specimen 7 are left alone. Once there are CATS untamed cats in
the yard, further mobs simply vanish, so the yard cannot fill up without end.

The basement is reached by the trapdoor and ladder in the north-east corner of the ground
floor. The yard's gates are taken out, since nothing that walks in stays what it was.
"""
import sys

YARD = "x=584,y=55,z=308,dx=21,dy=40,dz=20"  # inside the fence, from under the house to over its roof
CATS = 16
ROOM = (590, 314, 598, 318)  # the basement's inside: x1, z1, x2, z2; its floor is y 60, its ceiling y 64
GATES = [(583, 68, 326), (593, 65, 329), (606, 65, 318)]

SPARED = "type=!player,type=!cat,type=!armor_stand,type=!item,type=!experience_orb,tag=!specimen"
CHAIN = [
    # items and experience have "Health" too, hence the list of types; a tamed animal has an Owner
    f"tag @e[{YARD},{SPARED}] add cat_check",
    "execute as @e[tag=cat_check] if data entity @s Health unless data entity @s Owner run tag @s add catify",
    "tag @e[tag=cat_check] remove cat_check",
    f"execute store result score #cats yard if entity @e[type=cat,{YARD}]",
    f"execute if score #cats yard matches ..{CATS - 1} at @e[tag=catify,limit=1] run summon cat ~ ~ ~",
    "execute at @e[tag=catify] run particle poof ~ ~0.5 ~ 0.3 0.4 0.3 0.02 12",
    "execute as @e[tag=catify] at @s run tp @s ~ -300 ~",  # out of sight first, so nothing is dropped in the yard
    "kill @e[tag=catify]",
]


def commands():
    x1, z1, x2, z2 = ROOM
    c = [
        f"fill {x1} 61 {z1} {x2} 63 {z2} air",
        f"fill {x1} 60 {z1} {x2} 60 {z2} polished_andesite",
        # the way down: a trapdoor in the ground floor, a ladder on the north wall
        f"fill {x2} 61 {z1} {x2} 64 {z1} ladder[facing=south]",
        f"setblock {x2} 65 {z1} spruce_trapdoor[facing=south,half=top]",
        f"setblock {x1+2} 63 {z1+2} lantern[hanging=true]",
        f"setblock {x2-2} 63 {z1+2} lantern[hanging=true]",
        "scoreboard objectives add yard dummy",
    ]
    # the machine: a row of command blocks on the floor, the first one powered from beneath
    for i, command in enumerate(CHAIN):
        p = f"{x1 + i} 61 {z2}"
        assert "'" not in command
        c.append(f"setblock {p} {'chain_command_block' if i else 'repeating_command_block'}[facing=east]")
        c.append("data merge block %s {%sCommand:'%s'}" % (p, "auto:1b," if i else "", command))
    c.append(f"setblock {x1} 60 {z2} stone")
    c.append(f"setblock {x1} 60 {z2} redstone_block")  # put in last, so that the first block notices
    c.append(f'setblock {x1} 62 {z2} oak_sign[rotation=8]{{front_text:{{has_glowing_text:1b,messages:["","Cat machine","",""]}}}}')
    c += [f"setblock {x} {y} {z} air" for x, y, z in GATES]
    c.append("gamerule command_block_output false")
    return c


def main():
    from mcs import MC
    c = commands()
    assert max(map(len, c)) <= 256, "a command is too long for the game: " + max(c, key=len)
    print(f"{len(c)} commands")
    if "--dry" in sys.argv:
        return
    r = MC().call("run_commands", {"commands": c, "quiet": True, "stop_on_error": False, "timeout_ms": 1500})
    bad = [x for x in r["results"] if not x["success"] and not any(ok in str(x.get("output")) for ok in ("No blocks were filled", "Could not set the block", "already"))]
    for x in bad:
        print("FAILED", x["command"][:100], str(x.get("output"))[:120])
    print("built" if not bad else f"built, with {len(bad)} failures")


if __name__ == "__main__":
    main()
