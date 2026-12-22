"""Install the mob guard in the world: hostile mobs die within RADIUS blocks of anyone wearing a diamond helmet.

    make script NAME=mob_guard                install it (or reinstall after changing this file)
    make script NAME=mob_guard ARGS=remove    take it out again

Needs operator rights and command blocks enabled on the server. Once installed it runs
on the server by itself, for every player, whether or not the proxy is running: it is a
buried column of command blocks in a chunk that is kept loaded.

Mobs die as if by /kill, so they drop their usual loot but no experience. Neutral mobs
such as endermen and zombified piglins are left alone, and so is anything tagged `specimen`.
"""
import sys

from mcs import MC

RADIUS = 16
X, Y, Z = 610, 5, 306  # the bottom of the column, deep under Home station
HOSTILE = """
    zombie husk drowned zombie_villager skeleton stray bogged parched creeper spider cave_spider
    witch slime phantom silverfish endermite pillager vindicator evoker ravager vex guardian
    elder_guardian breeze warden hoglin zoglin piglin_brute shulker creaking blaze ghast
    magma_cube wither_skeleton
    """.split()

chain = [
    "tag @a remove mob_guard",
    "execute as @a if items entity @s armor.head minecraft:diamond_helmet run tag @s add mob_guard",
] + [f"execute at @a[tag=mob_guard] run kill @e[type={kind},tag=!specimen,distance=..{RADIUS}]" for kind in HOSTILE]
top = Y + len(chain) - 1

if "remove" in sys.argv[1:]:
    commands = [f"fill {X} {Y} {Z} {X} {top} {Z} stone", f"forceload remove {X} {Z}", "tag @a remove mob_guard"]
else:
    commands = [f"forceload add {X} {Z}", f"fill {X - 1} {Y - 1} {Z - 1} {X + 1} {top + 1} {Z + 1} stone"]
    for i, command in enumerate(chain):
        kind = "repeating_command_block" if i == 0 else "chain_command_block"
        commands.append(f"setblock {X} {Y + i} {Z} {kind}[facing=up]{{Command:'{command}',auto:1b}}")
    commands.append("gamerule command_block_output false")

r = MC().call("run_commands", {"commands": commands, "quiet": True, "stop_on_error": False, "timeout_ms": 700})
bad = [c for c in r["results"] if not c["success"] and not any(ok in str(c.get("output")) for ok in ("does not have this tag", "already set", "No chunks were"))]
for c in bad:
    print("FAILED", c["command"][:90], c.get("output"))
print("removed" if "remove" in sys.argv[1:] else f"installed: {len(chain)} command blocks at {X} {Y}..{top} {Z}")
sys.exit(1 if bad else 0)
