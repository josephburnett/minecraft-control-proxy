"""A half-timbered house: three levels, four beds, storage, workshop corner, balcony.

Written for one site (flat ground at y=64-65); move X0/X1/Z0/Z1/F to build elsewhere.
`python3 examples/house.py dry` compiles without building.
"""
import json, sys
from mcs import MC
X0, X1, Z0, Z1 = 586, 600, 312, 322      # outer walls
F = 65                                    # ground floor block level
S = []
def box(a, b, block):  S.append({"shape": "box", "from": P(*a), "to": P(*b), "block": block})
def P(x, y, z): return {"x": x, "y": y, "z": z}
pts = []
def put(x, y, z, block): pts.append({"pos": P(x, y, z), "block": block})
def flush():
    global pts
    if pts: S.append({"shape": "blocks", "blocks": pts}); pts = []

# site
box((X0, 61, Z0), (X1, 64, Z1), "stone_bricks")
box((X0 - 2, 66, Z0 - 2), (X1 + 2, 83, Z1 + 4), "air")
S.append({"shape": "hollow_box", "from": P(X0, F, Z0), "to": P(X1, 73, Z1), "block": "stone_bricks", "inner": "air"})
box((X0 + 1, F, Z0 + 1), (X1 - 1, F, Z1 - 1), "oak_planks")
box((X0 + 1, 69, Z0 + 1), (X1 - 1, 69, Z1 - 1), "spruce_planks")
box((X0 + 1, 73, Z0 + 1), (X1 - 1, 73, Z1 - 1), "spruce_planks")
# upper walls, plaster
for a, b in [((X0, 70, Z0), (X1, 72, Z0)), ((X0, 70, Z1), (X1, 72, Z1)), ((X0, 70, Z0), (X0, 72, Z1)), ((X1, 70, Z0), (X1, 72, Z1))]:
    box(a, b, "white_terracotta")
# timber frame: beams at the floor lines, posts at corners and beside the doors
for y in (69, 73):
    box((X0, y, Z0), (X1, y, Z0), "spruce_log[axis=x]"); box((X0, y, Z1), (X1, y, Z1), "spruce_log[axis=x]")
    box((X0, y, Z0), (X0, y, Z1), "spruce_log[axis=z]"); box((X1, y, Z0), (X1, y, Z1), "spruce_log[axis=z]")
for x in (X0, 590, 596, X1):
    for z in (Z0, Z1): box((x, F, z), (x, 73, z), "spruce_log")
for z in (317,):
    for x in (X0, X1): box((x, F, z), (x, 73, z), "spruce_log")
# gable ends
for i, y in enumerate(range(74, 79)):
    for x in (X0, X1): box((x, y, Z0 + 1 + i), (x, y, Z1 - 1 - i), "white_terracotta")
for x in (X0, X1): box((x, 74, 317), (x, 78, 317), "spruce_log")
# roof: ridge runs east-west, one block of overhang all round
for i in range(6):
    y = 73 + i
    box((X0 - 1, y, Z1 + 1 - i), (X1 + 1, y, Z1 + 1 - i), "spruce_stairs[facing=north]")
    box((X0 - 1, y, Z0 - 1 + i), (X1 + 1, y, Z0 - 1 + i), "spruce_stairs[facing=south]")
box((X0 - 1, 79, 317), (X1 + 1, 79, 317), "spruce_slab[type=bottom]")
# chimney
box((589, 74, 319), (589, 80, 319), "bricks")
put(589, 81, 319, "campfire[lit=true]")
# windows
gp = "glass_pane"
for x0, x1 in [(588, 589), (597, 598)]:
    box((x0, 67, Z1), (x1, 68, Z1), gp); box((x0, 71, Z1), (x1, 71, Z1), gp)
for x0, x1 in [(588, 589), (592, 594)]:
    box((x0, 67, Z0), (x1, 68, Z0), gp)
for x0, x1 in [(588, 589), (592, 594), (597, 598)]:
    box((x0, 71, Z0), (x1, 71, Z0), gp)
for z0, z1 in [(314, 315), (319, 320)]:
    box((X0, 67, z0), (X0, 68, z1), gp); box((X0, 71, z0), (X0, 71, z1), gp)
    box((X1, 67, z0), (X1, 68, z1), gp); box((X1, 71, z0), (X1, 71, z1), gp)
put(X0, 76, 316, gp); put(X0, 76, 318, gp); put(X1, 76, 316, gp); put(X1, 76, 318, gp)
# balcony over the front door, on posts
box((590, 69, Z1 + 1), (596, 69, Z1 + 3), "spruce_planks")
for x in (590, 596): box((x, F, Z1 + 3), (x, 68, Z1 + 3), "spruce_fence")
box((590, 70, Z1 + 3), (596, 70, Z1 + 3), "spruce_fence")
for x in (590, 596): box((x, 70, Z1 + 1), (x, 70, Z1 + 2), "spruce_fence")
put(590, 71, Z1 + 3, "lantern"); put(596, 71, Z1 + 3, "lantern")
put(593, 68, Z1 + 2, "lantern[hanging=true]")
# front step and doors
box((591, 62, Z1 + 1), (595, F, Z1 + 3), "stone_bricks")
box((590, F, Z1 + 3), (590, F, Z1 + 3), "stone_bricks"); box((596, F, Z1 + 3), (596, F, Z1 + 3), "stone_bricks")
box((590, 66, Z1 + 3), (590, 68, Z1 + 3), "spruce_fence"); box((596, 66, Z1 + 3), (596, 68, Z1 + 3), "spruce_fence")
box((591, F, Z1 + 4), (595, F, Z1 + 4), "stone_brick_stairs[facing=north]")
for y0 in (66, 70):
    put(593, y0, Z1, "spruce_door[facing=north,half=lower]"); put(593, y0 + 1, Z1, "spruce_door[facing=north,half=upper]")
put(593, 68, Z1, "stone_bricks"); put(593, 72, Z1, "white_terracotta")
# staircase along the north wall, bookshelves underneath
for i in range(4):
    x = 596 + i
    put(x, 66 + i, 313, "oak_stairs[facing=east]")
    for y in range(66, 66 + i): put(x, y, 313, "bookshelf")
    if i < 3: put(x, 69, 313, "air")
for x in (596, 597, 598): put(x, 70, 314, "spruce_fence")
put(595, 70, 313, "spruce_fence"); put(595, 70, 314, "spruce_fence")
# ground floor: workshop corner, storage wall, rug, lights
put(587, 66, 313, "crafting_table"); put(588, 66, 313, "furnace[facing=south]")
put(589, 66, 313, "blast_furnace[facing=south]"); put(590, 66, 313, "smoker[facing=south]")
put(591, 66, 313, "chest[facing=south]"); put(593, 66, 313, "chest[facing=south]")
box((587, 66, 316), (587, 68, 318), "barrel[facing=east]")
box((590, 66, 316), (596, 66, 319), "red_carpet")
for x, z in [(590, 317), (596, 317), (593, 314), (593, 320), (598, 320)]: put(x, 68, z, "lantern[hanging=true]")
# bedroom
for z, c in [(314, "red"), (317, "blue"), (320, "green")]:
    put(587, 70, z, f"{c}_bed[facing=west,part=head]"); put(588, 70, z, f"{c}_bed[facing=west,part=foot]")
put(599, 70, 320, "yellow_bed[facing=east,part=head]"); put(598, 70, 320, "yellow_bed[facing=east,part=foot]")
for z in (315, 316, 318, 319): put(587, 70, z, "barrel[facing=east]")
put(587, 71, 315, "lantern"); put(587, 71, 319, "lantern")
box((590, 70, 316), (595, 70, 318), "light_blue_carpet")
for x, z in [(591, 317), (597, 317), (593, 320)]: put(x, 72, z, "lantern[hanging=true]")
# attic: ladder up the east wall, storage, light
box((599, 70, 316), (599, 74, 316), "ladder[facing=west]")
box((588, 74, 314), (591, 74, 314), "barrel[facing=south]")
put(588, 74, 320, "chest[facing=north]"); put(590, 74, 320, "chest[facing=north]")
for x in (590, 596): put(x, 78, 317, "lantern[hanging=true]")
flush()
m = MC()
if len(sys.argv) > 1:
    print(m.call("run_commands", {"commands": ["difficulty"]})["results"][0]["output"])
r = m.call("build", {"shapes": S, "verify": True, "dry_run": len(sys.argv) > 1})
r.pop("commands", None)
print(json.dumps(r)[:1500])
