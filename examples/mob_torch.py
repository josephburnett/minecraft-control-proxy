"""Set hostile mobs near the player on fire: every half second, ignite any within RADIUS.

    python3 examples/mob_torch.py [radius]

Needs operator rights. Stop it with Ctrl-C.

It sets each mob's own burn timer, as if it had walked through fire; no fire blocks are
placed, so buildings are safe. Mobs that are immune to fire (blazes, ghasts, magma cubes,
wither skeletons) and mobs standing in water or rain will not burn. Neutral mobs such as
endermen and zombified piglins are left alone, and so is anything tagged `specimen`.
"""
import sys
import time

from mcs import MC

RADIUS = int(sys.argv[1]) if len(sys.argv) > 1 else 16
BURN_TICKS = 200  # ten seconds per ignition
REIGNITE_SECONDS = 5  # so a mob in range keeps burning until it dies
HOSTILE = {
    "minecraft:" + kind
    for kind in """
    zombie husk drowned zombie_villager skeleton stray bogged parched creeper spider cave_spider
    witch slime phantom silverfish endermite pillager vindicator evoker ravager vex guardian
    elder_guardian breeze warden hoglin zoglin piglin_brute shulker creaking
    """.split()
}

m = MC()
last = {}  # kind -> when it was last ignited
total = 0
while True:
    e = m.call("entities", {"radius": RADIUS})
    near = [x for x in (e.get("entities", []) if isinstance(e, dict) else []) if x["kind"] in HOSTILE]
    now = time.monotonic()
    due = sorted({x["kind"] for x in near if now - last.get(x["kind"], 0) >= REIGNITE_SECONDS})
    for kind in due:
        m.call("run_commands", {"quiet": True, "timeout_ms": 300, "commands": [
            f"execute as @e[type={kind},tag=!specimen,distance=..{RADIUS + 2}] run data merge entity @s {{Fire:{BURN_TICKS}s}}"]})
        last[kind] = now
    if due:
        lit = [x for x in near if x["kind"] in due]
        total += len(lit)
        print(time.strftime("%H:%M:%S"), "ignited", len(lit), ", ".join(k.split(":")[1] for k in due), flush=True)
    time.sleep(0.5)
