"""Fit out the timber house's attic (see house.py) as a mad scientist's laboratory.

Brewing bench, tesla coils, a specimen tank, a redstone console, an enchanting corner, and
reagents in the first attic barrel. `python3 examples/attic_lab.py dry` compiles only.
"""
import json
import sys

from mcs import MC

Y = 74  # attic floor level (the floor blocks are at 73)
pts = []


def put(x, y, z, block):
    pts.append({"pos": {"x": x, "y": y, "z": z}, "block": block})


# brewing bench along the north slope
put(593, Y, 314, "water_cauldron[level=3]")
for x in (594, 595, 596, 597):
    put(x, Y, 314, "polished_blackstone")
put(598, Y, 314, "lava_cauldron")
put(594, Y + 1, 314, "brewing_stand")
put(595, Y + 1, 314, "brewing_stand")
put(596, Y + 1, 314, "skeleton_skull[rotation=0]")
put(597, Y + 1, 314, "potted_crimson_fungus")
# tesla coils either side of the aisle
for z in (316, 318):
    put(597, Y, z, "waxed_copper_block")
    put(597, Y + 1, z, "waxed_chiseled_copper")
    put(597, Y + 2, z, "lightning_rod")
    put(597, Y + 3, z, "end_rod[facing=up]")
# redstone console along the south slope
put(595, Y, 320, "redstone_lamp")
put(596, Y, 320, "redstone_block")
put(597, Y, 320, "redstone_lamp")
put(598, Y, 320, "waxed_copper_bulb[lit=true]")
put(595, Y + 1, 320, "redstone_torch")
put(596, Y + 1, 320, "daylight_detector")
put(597, Y + 1, 320, "potted_warped_fungus")
# specimen tank, lit from below
for x in (591, 592, 593):
    for z in (318, 319, 320):
        if (x, z) != (592, 319):
            put(x, Y, z, "glass")
put(592, Y + 1, 319, "glass")
put(592, Y - 1, 319, "verdant_froglight")
# enchanting corner at the west gable
put(587, Y, 315, "bookshelf")
put(587, Y + 1, 315, "bookshelf")
put(587, Y, 316, "enchanting_table")
put(587, Y, 318, "lectern[facing=east]")
put(588, Y, 316, "candle[candles=3,lit=true]")
# mood: soul light and cobwebs
put(590, 78, 317, "soul_lantern[hanging=true]")
put(596, 78, 317, "soul_lantern[hanging=true]")
for x, y, z in [(587, 76, 319), (599, 76, 315), (599, 75, 320), (592, 76, 315)]:
    put(x, y, z, "cobweb")

potion = lambda p: f'potion[potion_contents={{potion:"minecraft:{p}"}}]'
stock = {
    (594, Y + 1, 314): [potion("strength"), potion("swiftness"), potion("healing"), "nether_wart 16", "blaze_powder 16"],
    (595, Y + 1, 314): [potion("night_vision"), potion("fire_resistance"), potion("regeneration"), "glowstone_dust 16", "blaze_powder 16"],
    (588, Y, 314): ["nether_wart 64", "blaze_powder 32", "glass_bottle 64", "redstone 64", "glowstone_dust 64",
                    "gunpowder 32", "spider_eye 16", "fermented_spider_eye 16", "ghast_tear 8", "magma_cream 16",
                    "sugar 32", "rabbit_foot 8", "glistering_melon_slice 16", "phantom_membrane 8",
                    "golden_carrot 16", "pufferfish 8", "dragon_breath 8", "lapis_lazuli 64", "book 32"],
}
specimen = ('summon minecraft:slime 592.5 74 319.5 {Size:0,NoAI:1b,PersistenceRequired:1b,Silent:1b,'
            'CustomName:"Specimen 7",Tags:["specimen"]}')

m = MC()
dry = len(sys.argv) > 1
r = m.call("build", {"shapes": [{"shape": "blocks", "blocks": pts}], "verify": True, "dry_run": dry})
r.pop("commands", None)
print(json.dumps(r))
if not dry:
    cmds = ["kill @e[tag=specimen]", specimen]
    for (x, y, z), items in stock.items():
        cmds += [f"item replace block {x} {y} {z} container.{i} with minecraft:{it}" for i, it in enumerate(items)]
    r = m.call("run_commands", {"commands": cmds, "quiet": True, "stop_on_error": False, "timeout_ms": 1000})
    print(r["summary"])
    for c in r["results"]:
        if not c["success"]:
            print("  FAILED", c["command"][:90], c.get("output"))
