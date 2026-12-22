"""Refill the timber house's chests, barrels and brewing stands to their standard stock.

Only tops up: an empty slot gets its item, a slot holding the same item with fewer is
refilled, and a slot holding anything else is left alone.
"""
import re

from mcs import MC


def ench(**levels):
    return "[enchantments={" + ",".join(f'"minecraft:{k}":{v}' for k, v in levels.items()) + "}]"


def potion(name):
    return f'potion[potion_contents={{potion:"minecraft:{name}"}}]'


ARMOR = ench(protection=4, unbreaking=3, mending=1)
STOCK = {
    "armor and weapons chest": ((591, 66, 313), [
        ("diamond_helmet" + ARMOR, 1), ("diamond_chestplate" + ARMOR, 1), ("diamond_leggings" + ARMOR, 1),
        ("diamond_boots" + ench(protection=4, unbreaking=3, mending=1, feather_falling=4), 1),
        ("diamond_sword" + ench(sharpness=5, looting=3, unbreaking=3, mending=1), 1),
        ("bow" + ench(power=5, infinity=1, unbreaking=3), 1), ("arrow", 64), ("shield" + ench(unbreaking=3), 1),
        ("diamond_axe" + ench(sharpness=5, efficiency=5, unbreaking=3), 1),
        ("trident" + ench(loyalty=3, impaling=5, unbreaking=3), 1),
        ("iron_helmet", 1), ("iron_chestplate", 1), ("iron_leggings", 1), ("iron_boots", 1), ("iron_sword", 1),
        ("totem_of_undying", 1)]),
    "food chest": ((593, 66, 313), [
        ("cooked_beef", 64), ("cooked_beef", 64), ("golden_carrot", 64), ("bread", 64), ("baked_potato", 64),
        ("cooked_chicken", 64), ("pumpkin_pie", 16), ("golden_apple", 8), ("enchanted_golden_apple", 2),
        ("cake", 1), ("milk_bucket", 1), ("honey_bottle", 8)]),
    "tools barrel": ((587, 66, 316), [
        ("diamond_pickaxe" + ench(efficiency=5, fortune=3, unbreaking=3, mending=1), 1),
        ("diamond_pickaxe" + ench(efficiency=5, silk_touch=1, unbreaking=3, mending=1), 1),
        ("diamond_shovel" + ench(efficiency=5, unbreaking=3, mending=1), 1),
        ("diamond_hoe" + ench(efficiency=5, unbreaking=3), 1), ("shears", 1), ("flint_and_steel", 1),
        ("fishing_rod" + ench(luck_of_the_sea=3, lure=3, unbreaking=3), 1), ("water_bucket", 1), ("bucket", 2),
        ("compass", 1), ("clock", 1), ("spyglass", 1), ("oak_boat", 1), ("ender_pearl", 16), ("lead", 4), ("saddle", 1)]),
    "building barrel": ((587, 66, 317), [
        ("torch", 64), ("torch", 64), ("oak_log", 64), ("oak_planks", 64), ("cobblestone", 64), ("cobblestone", 64),
        ("stone_bricks", 64), ("glass", 64), ("ladder", 64), ("lantern", 16), ("oak_door", 4), ("scaffolding", 64),
        ("iron_ingot", 64), ("coal", 64), ("redstone", 64), ("diamond", 16)]),
    "farming barrel": ((587, 66, 318), [
        ("wheat_seeds", 64), ("carrot", 32), ("potato", 32), ("beetroot_seeds", 32), ("melon_seeds", 8),
        ("pumpkin_seeds", 8), ("bone_meal", 64), ("oak_sapling", 16), ("sugar_cane", 16), ("wheat", 64),
        ("egg", 16), ("experience_bottle", 64), ("book", 16), ("name_tag", 4)]),
    "brewing stand 1": ((594, 75, 314), [
        (potion("strength"), 1), (potion("swiftness"), 1), (potion("healing"), 1), ("nether_wart", 16), ("blaze_powder", 16)]),
    "brewing stand 2": ((595, 75, 314), [
        (potion("night_vision"), 1), (potion("fire_resistance"), 1), (potion("regeneration"), 1),
        ("glowstone_dust", 16), ("blaze_powder", 16)]),
    "reagents barrel": ((588, 74, 314), [
        ("nether_wart", 64), ("blaze_powder", 32), ("glass_bottle", 64), ("redstone", 64), ("glowstone_dust", 64),
        ("gunpowder", 32), ("spider_eye", 16), ("fermented_spider_eye", 16), ("ghast_tear", 8), ("magma_cream", 16),
        ("sugar", 32), ("rabbit_foot", 8), ("glistering_melon_slice", 16), ("phantom_membrane", 8),
        ("golden_carrot", 16), ("pufferfish", 8), ("dragon_breath", 8), ("lapis_lazuli", 64), ("book", 32)]),
}

m = MC()
for label, ((x, y, z), items) in STOCK.items():
    out = m.call("run_commands", {"commands": [f"data get block {x} {y} {z} Items"], "quiet": True})["results"][0]
    if not out["success"]:
        print(f"{label}: not there, skipped ({out.get('output')})")
        continue
    have = {int(s): (i, int(c)) for s, i, c in re.findall(r'Slot: (\d+)b, id: "minecraft:(\w+)", count: (\d+)', " ".join(out["output"]))}
    cmds, kept = [], 0
    for slot, (item, count) in enumerate(items):
        name = item.split("[")[0]
        if slot in have and have[slot][0] != name:
            kept += 1  # something else was put here
        elif slot not in have or have[slot][1] < count:
            cmds.append(f"item replace block {x} {y} {z} container.{slot} with minecraft:{item} {count}")
    failed = 0
    if cmds:
        r = m.call("run_commands", {"commands": cmds, "quiet": True, "stop_on_error": False, "timeout_ms": 1000})
        failed = r["summary"]["failed"]
    print(f"{label}: refilled {len(cmds) - failed} of {len(items)} slots" + (f", left {kept} holding other items" if kept else "") + (f", {failed} FAILED" if failed else ""))
