"""Kill hostile mobs near the player: every half second, any within RADIUS dies.

    python3 examples/mob_guard.py [radius]

Needs operator rights. Stop it with Ctrl-C.

Mobs die as if by /kill, so they drop their usual loot but no experience. Neutral mobs
such as endermen and zombified piglins are left alone, and so is anything tagged `specimen`.
"""
import sys
import time

from mcs import MC

RADIUS = int(sys.argv[1]) if len(sys.argv) > 1 else 16
HOSTILE = {
    "minecraft:" + kind
    for kind in """
    zombie husk drowned zombie_villager skeleton stray bogged parched creeper spider cave_spider
    witch slime phantom silverfish endermite pillager vindicator evoker ravager vex guardian
    elder_guardian breeze warden hoglin zoglin piglin_brute shulker creaking blaze ghast
    magma_cube wither_skeleton
    """.split()
}

m = MC()
while True:
    e = m.call("entities", {"radius": RADIUS})
    near = [x for x in (e.get("entities", []) if isinstance(e, dict) else []) if x["kind"] in HOSTILE]
    kinds = sorted({x["kind"] for x in near})
    if kinds:
        r = m.call("run_commands", {"quiet": True, "timeout_ms": 300, "stop_on_error": False, "commands": [
            f"kill @e[type={kind},tag=!specimen,distance=..{RADIUS + 2}]" for kind in kinds]})
        if any(c["success"] for c in r.get("results", [])):
            print(time.strftime("%H:%M:%S"), "killed", ", ".join(k.split(":")[1] for k in kinds), flush=True)
    time.sleep(0.5)
