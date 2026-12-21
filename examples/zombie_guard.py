"""Keep zombies away from the player: twice a second, drop any within RADIUS into the void.

Needs operator rights. Stop it with Ctrl-C.
"""
import time
from mcs import MC

RADIUS = 16
KINDS = {"minecraft:zombie", "minecraft:husk", "minecraft:drowned", "minecraft:zombie_villager"}
m = MC()
removed = 0
while True:
    e = m.call("entities", {"radius": RADIUS})
    near = [x for x in (e.get("entities", []) if isinstance(e, dict) else []) if x["kind"] in KINDS]
    if near:
        for kind in sorted({x["kind"] for x in near}):
            m.call("run_commands", {"quiet": True, "timeout_ms": 300, "commands": [
                f"execute as @e[type={kind},distance=..{RADIUS + 2}] run tp @s ~ -300 ~"]})
        removed += len(near)
        print(time.strftime("%H:%M:%S"), "removed", len(near), "total", removed, flush=True)
    time.sleep(0.5)
