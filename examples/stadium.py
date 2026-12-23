#!/usr/bin/env python3
"""Build the West Shore Arena: a round battle stadium that runs itself.

    make script NAME=stadium              build it (again)
    make script NAME=stadium ARGS=--dry   count the commands without running them

Walk in through any of the four gates and pull the lever in the middle. The gates slam
shut and a wave of mobs appears. Kill them all and the gates open; die, leave the sand
or push the lever back, and the mobs vanish and the gates open. Either way it is ready
for the next fight.

The booth beside the main gate sets the level: two buttons and a gauge of ten lights.
Level 1 is one zombie; level 10 is three wardens. Most levels pick one of two waves.

It stands in the sea west of West Shore station; a causeway from the main gate and a
path along the shore lead to the foot of the station's stairs. Stairs off each gate
tunnel climb to the stands. The command blocks are under the sand.
A rebuild ends any fight in progress and keeps the level.
"""
import math
import sys

SITE = (390, 456, 71, "E")  # centre x and z, the level you walk on, and the side the main gate and booth face
DEPTH, PIER = 25, 23  # how far down the foundation goes (to the sea bed), and the length of the causeway to the shore
NAME = ("West Shore", "Arena")
FLOOR, WALL, RIM, PLAZA = 13.5, 15, 27, 30  # radii: the sand, the arena wall, the outside, the paving
TIERS = 5  # rings of seating, each two wide and one higher than the last
DIRS = {"N": (0, -1), "E": (1, 0), "S": (0, 1), "W": (-1, 0)}
NAMES = {(0, -1): "north", (1, 0): "east", (0, 1): "south", (-1, 0): "west"}
STONE, DARK, SEAT = "stone_bricks", "deepslate_bricks", "polished_andesite"

HELMET = "head:{id:iron_helmet}"  # so the sun does not burn them under the open roof
MOBS = {
    "zombie": "zombie ~ ~ ~ {Tags:[arena_mob],equipment:{%s}}" % HELMET,
    "skeleton": "skeleton ~ ~ ~ {Tags:[arena_mob],equipment:{%s,mainhand:{id:bow}}}" % HELMET,
    "husk": "husk ~ ~ ~ {Tags:[arena_mob]}",
    "vindicator": "vindicator ~ ~ ~ {Tags:[arena_mob],equipment:{mainhand:{id:iron_axe}}}",
    "pillager": "pillager ~ ~ ~ {Tags:[arena_mob],equipment:{mainhand:{id:crossbow}}}",
    "wither_skeleton": "wither_skeleton ~ ~ ~ {Tags:[arena_mob],equipment:{mainhand:{id:stone_sword}}}",
    "witch": "witch ~ ~ ~ {Tags:[arena_mob]}",
    "ravager": "ravager ~ ~ ~ {Tags:[arena_mob]}",
    # Without this memory a summoned warden digs itself away at once.
    "warden": 'warden ~ ~ ~ {Tags:[arena_mob],Brain:{memories:{"minecraft:dig_cooldown":{value:{},ttl:2400L}}}}',
}
# Level -> its waves (one is picked at random); a wave is (mob, how many) pairs. No mob here
# explodes, teleports, flies or splits, so the stadium and the count of what is left stay whole.
LEVELS = {
    1: [[("zombie", 1)]],
    2: [[("zombie", 3)], [("skeleton", 2)]],
    3: [[("zombie", 5)], [("husk", 3), ("skeleton", 2)]],
    4: [[("zombie", 8)], [("husk", 4), ("skeleton", 3)]],
    5: [[("vindicator", 3), ("pillager", 3)], [("wither_skeleton", 4)]],
    6: [[("ravager", 1), ("pillager", 4)], [("witch", 2), ("zombie", 6)]],
    7: [[("ravager", 2), ("vindicator", 4)], [("wither_skeleton", 8)]],
    8: [[("warden", 1)]],
    9: [[("warden", 2)]],
    10: [[("warden", 3)]],
}
SPAWNS = 8  # places on the sand where mobs appear
ORDER = [0, 4, 2, 6, 1, 5, 3, 7]  # so that the first few of them are spread around the ring


def runs(cells):
    """Consecutive integers as (first, last) pairs."""
    out = []
    for v in cells:
        if out and out[-1][1] == v - 1:
            out[-1][1] = v
        else:
            out.append([v, v])
    return tuple(map(tuple, out))


class Stadium:
    def __init__(self, cx, cz, y0, main, depth=DEPTH, pier=PIER):
        self.cx, self.cz, self.y0, self.main, self.depth, self.pier = cx, cz, y0, main, depth, pier
        self.c = []

    # -- placing blocks: x and z are measured from the centre, y from the level you walk on

    def fill(self, x1, y1, z1, x2, y2, z2, block):
        x1, x2, y1, y2, z1, z2 = *sorted((x1, x2)), *sorted((y1, y2)), *sorted((z1, z2))
        slab = (x2 - x1 + 1) * (y2 - y1 + 1)
        step = max(1, 32768 // slab)  # the game fills at most 32768 blocks at once
        for z in range(z1, z2 + 1, step):
            self.c.append("fill %d %d %d %d %d %d %s" % (
                self.cx + x1, self.y0 + y1, self.cz + z, self.cx + x2, self.y0 + y2, self.cz + min(z + step - 1, z2), block))

    def put(self, x, y, z, block):
        self.c.append("setblock %d %d %d %s" % (self.cx + x, self.y0 + y, self.cz + z, block))

    def pos(self, x, y, z):
        return "%d %d %d" % (self.cx + x, self.y0 + y, self.cz + z)

    def ring(self, inner, outer, y1, y2, block):
        """Every column further than `inner` from the centre and no further than `outer`."""
        n = int(outer)
        rows = {z: runs([x for x in range(-n, n + 1) if inner < math.hypot(x, z) <= outer]) for z in range(-n, n + 1)}
        z = -n
        while z <= n:
            last = z
            while last < n and rows[last + 1] == rows[z]:
                last += 1
            for a, b in rows[z]:
                self.fill(a, y1, z, b, y2, last, block)
            z = last + 1

    def disc(self, outer, y1, y2, block):
        self.ring(-1, outer, y1, y2, block)

    def around(self, count, radius, offset=0.5):
        """`count` columns spaced evenly around the centre, as (x, z, angle)."""
        for i in range(count):
            a = 2 * math.pi * (i + offset) / count
            yield round(radius * math.cos(a)), round(radius * math.sin(a)), a

    # -- the building

    def shell(self):
        top = 4 + TIERS  # the rim's top block: a parapet two above the highest seats
        self.disc(PLAZA, 0, 24, "air")
        self.disc(PLAZA, -self.depth, -2, DARK)
        self.disc(PLAZA, -1, -1, STONE)
        self.disc(RIM, 0, top, STONE)
        for k in range(TIERS):
            self.disc(WALL + 2 * k + 2, 3 + k, 3 + k, SEAT)
        for k in range(TIERS - 1):
            self.disc(WALL + 2 * k + 2, 4 + k, 4 + k, "air")
        self.disc(RIM - 2, 3 + TIERS, top, "air")
        self.ring(FLOOR, WALL, 0, 3, "polished_deepslate")
        self.ring(FLOOR, WALL, 4, 4, "deepslate_tiles")
        self.disc(FLOOR, 0, 4, "air")
        self.disc(FLOOR, -1, -1, "sand")
        self.ring(8.5, 9.5, -1, -1, "red_sand")
        self.disc(2.5, -1, -1, "polished_blackstone")

    def gates(self):
        for face, d in DIRS.items():
            f = Frame(self, d)
            f.fill(14, -1, 0, 29, 1, 2, "air")
            f.fill(14, -1, -1, 30, 1, -1, SEAT)
            for t in (-4, 4):  # a tower each side, with a fire on top
                f.fill(26, t - 1, 0, 29, t + 1, 12, DARK)
                f.fill(26, t - 1, 13, 29, t + 1, 13, "deepslate_brick_wall")
                f.fill(27, t, 13, 28, t, 13, "campfire")
                f.put(30, t, 10, f"red_wall_banner[facing={f.out}]")
            f.fill(26, -2, 3, 29, 2, 6, DARK)
            for t in (-2, 2):
                f.fill(27, t, 0, 29, t, 2, DARK)
            f.put(30, 0, 5, f"red_wall_banner[facing={f.out}]")
            if face == self.main:
                f.put(30, 0, 3, sign("oak", f.out, *NAME))
            for r in (18, 24):
                f.put(r, 0, 2, "lantern[hanging=true]")
            for side in (-1, 1):  # stairs from the tunnel up to the stands
                for i in range(1, 8):
                    f.fill(20, side * (1 + i), i, 21, side * (1 + i), i + 2, "air")
                    f.fill(20, side * (1 + i), i - 1, 21, side * (1 + i), i - 1,
                           "stone_brick_stairs[facing=%s]" % (f.right if side > 0 else f.left))

    def trim(self):
        for x, z, _ in self.around(12, 28):  # pilasters around the outside, a fire on each
            self.fill(x, 0, z, x, 10, z, DARK)
            self.put(x, 11, z, "campfire")
        for x, z, a in self.around(12, 27.3):
            self.fill(x, 0, z, x, 10, z, DARK)
        for x, z, _ in self.around(24, 26):
            self.put(x, 5 + TIERS, z, "torch")
        for x, z, _ in self.around(16, 14.3):
            self.put(x, 5, z, "torch")
        for i in range(16):  # torches on the inside of the arena wall
            a = 2 * math.pi * (i + 0.5) / 16
            for radius in (13.4, 13, 12.6):
                x, z = round(radius * math.cos(a)), round(radius * math.sin(a))
                wall = [d for d in NAMES if math.hypot(x, z) <= FLOOR < math.hypot(x + d[0], z + d[1])]
                if wall:
                    self.put(x, 2, z, "wall_torch[facing=%s]" % NAMES[(-wall[0][0], -wall[0][1])])
                    break
        for x, z in [(0, 0), (6, 6), (6, -6), (-6, 6), (-6, -6), (9, 0), (-9, 0), (0, 9), (0, -9)]:
            self.put(x, 4, z, "light[level=15]")  # unseen lights, so nothing spawns on the sand at night
        self.put(0, 0, 0, "redstone_lamp")
        self.put(0, 1, 0, "lever[face=floor,facing=north]")

    def booth(self):
        f = Frame(self, DIRS[self.main])
        f.fill(29, 3, 0, 33, 14, 6, "air")
        f.fill(29, 3, -self.depth, 33, 14, -2, DARK)
        f.fill(29, 3, -1, 33, 14, -1, STONE)
        f.fill(23, 7, 0, 28, 13, 5, STONE)
        f.fill(29, 7, 0, 29, 13, 5, "polished_deepslate")
        for t in (7, 13):
            f.fill(30, t, 0, 31, t, 4, STONE)
        f.fill(29, 7, 5, 32, 13, 5, "deepslate_brick_slab")
        f.put(31, 10, 4, "lantern[hanging=true]")
        f.put(30, 8, 1, f"stone_button[face=wall,facing={f.out}]")
        f.put(30, 12, 1, f"stone_button[face=wall,facing={f.out}]")
        f.put(30, 8, 2, sign("oak", f.out, "", "Harder"))
        f.put(30, 12, 2, sign("oak", f.out, "", "Easier"))
        self.up, self.down, self.level_sign = f.pos(30, 8, 1), f.pos(30, 12, 1), f.pos(30, 10, 2)
        f.put(30, 10, 2, sign("oak", f.out, "", "Level"))
        self.lamps = [f.pos(29, 12 - i % 5, 3 + i // 5) for i in range(10)]  # level 1 first

    def causeway(self):
        """From the main gate's paving out over the water, on legs."""
        f = Frame(self, DIRS[self.main])
        a, b = int(PLAZA) + 1, int(PLAZA) + self.pier
        f.fill(a, -2, -1, b, 2, -1, STONE)
        f.fill(a, -2, 0, b, -2, 0, "stone_brick_wall")
        f.fill(a + 3, 2, 0, b, 2, 0, "stone_brick_wall")  # the first few blocks on this side open onto the booth
        for r in range(a + 3, b + 1, 6):
            for t in (-2, 2):
                f.fill(r, t, -self.depth, r, t, -2, DARK)
                f.put(r, t, 1, "torch")

    def machine(self):
        cx, cz, y0 = self.cx, self.cz, self.y0
        c = self.c
        c += ["kill @e[tag=arena_mob]", "kill @e[type=marker,tag=arena]"]
        for i, (x, z, _) in enumerate(self.around(SPAWNS, 9)):
            j = ORDER.index(i)
            tags = ["arena", "arena_spawn"] + [f"q{k}" for k in range(j + 1, SPAWNS + 1)] + [f"r{k}" for k in range(SPAWNS - j, SPAWNS + 1)]
            c.append("summon marker %.1f %d %.1f {Tags:[%s]}" % (cx + x + 0.5, y0, cz + z + 0.5, ",".join(tags)))
        for d in DIRS.values():
            c.append("summon marker %.1f %d %.1f {Tags:[arena,arena_gate,%s]}" % (cx + 14 * d[0] + 0.5, y0, cz + 14 * d[1] + 0.5, "gx" if d[0] == 0 else "gz"))
        c += ["scoreboard objectives add arena dummy", "scoreboard players set #ten arena 10"]
        c += [f"scoreboard players set #{n} arena 0" for n in ("state", "wave", "up", "down")]
        c += ["execute unless score #level arena matches 1..10 run scoreboard players set #level arena 1"]

        here = "positioned %.1f %d %.1f" % (cx + 0.5, y0, cz + 0.5)
        lever = self.pos(0, 1, 0)
        on = "execute if score #state arena matches "
        bars = {"gx": "~-1 ~ ~ ~1 ~2 ~", "gz": "~ ~ ~-1 ~ ~2 ~1"}
        rack = [
            "execute store result score #mobs arena if entity @e[tag=arena_mob]",
            f"execute store result score #in arena {here} if entity @e[type=player,gamemode=!spectator,distance=..14]",
            f"execute if block {self.up} stone_button[powered=true] if score #up arena matches 0 if score #level arena matches ..9 run scoreboard players add #level arena 1",
            f"execute store result score #up arena if block {self.up} stone_button[powered=true]",
            f"execute if block {self.down} stone_button[powered=true] if score #down arena matches 0 if score #level arena matches 2.. run scoreboard players remove #level arena 1",
            f"execute store result score #down arena if block {self.down} stone_button[powered=true]",
        ]
        rack += [f'execute if score #level arena matches {n} run data modify block {self.level_sign} front_text.messages[2] set value "{n}"'
                 for n in LEVELS]
        for i, p in enumerate(self.lamps):
            rack += [f"execute if score #level arena matches {i + 1}.. run setblock {p} glowstone",
                     f"execute if score #level arena matches ..{i} run setblock {p} polished_deepslate"]
        # A fight starts: state 1 lasts one tick.
        rack += [f"{on}0 if block {lever} lever[powered=true] run scoreboard players set #state arena 1"]
        rack += [f"{on}1 at @e[tag=arena_gate,tag={g}] run fill {box} iron_bars replace air" for g, box in bars.items()]
        rack += [
            f"{on}1 at @e[tag=arena_gate] run playsound block.anvil.land block @a ~ ~ ~ 2 0.6",
            f"{on}1 store result score #var arena run random value 1..2",
            f"{on}1 run scoreboard players operation #wave arena = #level arena",
            f"{on}1 run scoreboard players operation #wave arena *= #ten arena",
            f"{on}1 run scoreboard players operation #wave arena += #var arena",
        ]
        for level, waves in LEVELS.items():
            for v, wave in enumerate(waves):
                code = "%d..%d" % (level * 10 + 1, level * 10 + 2) if len(waves) == 1 else str(level * 10 + v + 1)
                for (mob, count), set_ in zip(wave, "qr"):
                    rack.append(f"execute if score #wave arena matches {code} at @e[tag=arena_spawn,tag={set_}{count}] run summon {MOBS[mob]}")
        rack += [
            "scoreboard players set #wave arena 0",
            f"{on}1 at @e[tag=arena_mob] run particle large_smoke ~ ~1 ~ 0.3 0.8 0.3 0.02 40",
            f'{on}1 {here} run title @a[distance=..48] title ["Level ",{{score:{{name:"#level",objective:arena}}}}]',
            f"{on}1 run scoreboard players set #time arena 0",
            f"{on}1 run scoreboard players set #state arena 2",
            # The fight: state 2 until it is won (3) or lost (4).
            f"{on}2 run scoreboard players add #time arena 1",
            f"{on}2 if score #time arena matches 40.. if score #mobs arena matches 0 run scoreboard players set #state arena 3",
            f"{on}2 if score #time arena matches 2.. if score #in arena matches 0 run scoreboard players set #state arena 4",
            f"{on}2 if score #time arena matches 2.. unless block {lever} lever[powered=true] run scoreboard players set #state arena 4",
            f"{on}4 as @e[tag=arena_mob] at @s run tp @s ~ -200 ~",
            f"{on}4 run kill @e[tag=arena_mob]",
            f'{on}4 {here} run title @a[distance=..64] title "Defeat"',
            f'{on}3 {here} run title @a[distance=..64] title "Victory"',
            f"{on}3 {here} run playsound ui.toast.challenge_complete master @a[distance=..64]",
            f"{on}3 at @e[tag=q4] run summon firework_rocket ~ ~1 ~ " +
            "{LifeTime:25,FireworksItem:{id:firework_rocket,components:{fireworks:{explosions:[{shape:star,colors:[I;16755200]}]}}}}",
        ]
        rack += [f"{on}3.. at @e[tag=arena_gate,tag={g}] run fill {box} air replace iron_bars" for g, box in bars.items()]
        rack += [
            f"{on}3.. run setblock {lever} lever[face=floor,facing=north]",
            f"{on}3.. run scoreboard players set #state arena 0",
        ]
        # The rack: one chain under the sand, sixteen to a row, turning at the end of each.
        width = 16
        for i, command in enumerate(rack):
            row, col = divmod(i, width)
            x = -8 + (col if row % 2 == 0 else width - 1 - col)
            facing = "south" if col == width - 1 else "east" if row % 2 == 0 else "west"
            kind = "chain_command_block" if i else "repeating_command_block"
            assert "'" not in command
            c.append(f"setblock {self.pos(x, -3, row - 4)} {kind}[facing={facing}]")
            c.append("data merge block %s {%sCommand:'%s'}" % (self.pos(x, -3, row - 4), "auto:1b," if i else "", command))
        # The first block runs every tick while powered; the power goes in last, so it notices.
        c.append(f"setblock {self.pos(-8, -4, -4)} redstone_block")
        c.append("gamerule command_block_output false")
        # A rebuild knocks the old fittings off the walls: sweep them up.
        c += ["execute %s run kill @e[type=item,distance=..45,nbt={Item:{id:\"minecraft:%s\"}}]" % (here, i)
              for i in ("torch", "red_banner", "stone_button", "oak_sign", "lantern", "lever")]

    def commands(self):
        self.shell()
        self.gates()
        self.trim()
        self.booth()
        if self.pier:
            self.causeway()
        self.machine()
        return self.c


class Frame:
    """Coordinates along one gate's axis: r out from the centre, t to the right of that."""

    def __init__(self, s, d):
        self.s, self.d, self.p = s, d, (-d[1], d[0])
        self.out, self.right, self.left = NAMES[d], NAMES[self.p], NAMES[(-self.p[0], -self.p[1])]

    def at(self, r, t):
        return self.d[0] * r + self.p[0] * t, self.d[1] * r + self.p[1] * t

    def fill(self, r1, t1, y1, r2, t2, y2, block):
        (x1, z1), (x2, z2) = self.at(r1, t1), self.at(r2, t2)
        self.s.fill(x1, y1, z1, x2, y2, z2, block)

    def put(self, r, t, y, block):
        x, z = self.at(r, t)
        self.s.put(x, y, z, block)

    def pos(self, r, t, y):
        x, z = self.at(r, t)
        return self.s.pos(x, y, z)


def sign(wood, facing, *lines):
    text = ",".join('"%s"' % t for t in (list(lines) + [""] * 4)[:4])
    return "%s_wall_sign[facing=%s]{front_text:{has_glowing_text:1b,messages:[%s]}}" % (wood, facing, text)


def path():
    """From the end of the causeway along the shore to the foot of West Shore station's stairs."""
    c = []
    for box, y, block in [
        ((443, 455, 455, 457), 70, STONE), ((452, 458, 454, 462), 70, STONE),
        ((452, 463, 454, 463), 70, "stone_brick_stairs[facing=north]"), ((452, 464, 459, 466), 69, STONE),
    ]:
        x1, z1, x2, z2 = box
        c += [f"fill {x1} {y - 6} {z1} {x2} {y - 1} {z2} {STONE} replace #replaceable",
              f"fill {x1} {y + 1} {z1} {x2} {y + 3} {z2} air", f"fill {x1} {y} {z1} {x2} {y} {z2} {block}"]
    return c


def main():
    from mcs import MC
    cx, cz = SITE[:2]
    c = Stadium(*SITE).commands() + path()
    assert max(map(len, c)) <= 256, "a command is too long for the game: " + max(c, key=len)
    print(f"{len(c)} commands")
    if "--dry" in sys.argv:
        return
    m = MC()
    area = "%d %d %d %d" % (cx - 36, cz - 36, cx + 75, cz + 36)  # kept loaded while building, so it works from anywhere
    m.call("run_commands", {"commands": ["forceload add " + area], "quiet": True, "stop_on_error": False})
    bad = 0
    for i in range(0, len(c), 40):
        r = m.call("run_commands", {"commands": c[i:i + 40], "quiet": True, "stop_on_error": False, "timeout_ms": 700})
        for x in r["results"]:
            out = str(x.get("output"))
            if not x["success"] and not any(ok in out for ok in ("No blocks were filled", "Could not set the block", "No entity was found", "already")):
                bad += 1
                print("FAILED", x["command"][:90], out[:120])
    m.call("run_commands", {"commands": ["forceload remove " + area], "quiet": True, "stop_on_error": False})
    print("built" if not bad else f"built, with {bad} failures")


if __name__ == "__main__":
    main()
