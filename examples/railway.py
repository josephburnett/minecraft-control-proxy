#!/usr/bin/env python3
"""Build the elevated minecart railway: stations and the double-track lines between them.

    make script NAME=railway              build every station and line below
    make script NAME=railway ARGS=--dry   count the commands without running them
    make script NAME=railway ARGS='Home "West Shore"'
                                          build only those stations and the line between them

To extend the network, add a station to STATIONS and a line to LINES, then run it
again: building is repeatable, and what is already there is simply rebuilt.

The pattern
  Station  An 11x11 roofed concourse whose floor is 6 blocks above the ground, with
           stairs down from its south-west corner. Each of its four faces (N, E, S, W)
           can take one line.
  Line     Straight or with one right-angle turn, 5 wide: kerb, track, walkway, track,
           kerb. Carts keep right.
           A powered rail sits on a redstone block every 8 blocks, a pier stands
           every 8 blocks, and a lamp every 16. Where the two stations differ in
           height the line climbs one block per block on powered rails.
  Carts    Each face has a departure bay and an arrival pocket, run by four command
           blocks under the floor. A cart always waits in the bay; sitting in it
           powers the rail under it and it leaves, and a new cart appears once it is
           clear. On arrival an activator rail sets the rider down and the empty
           cart is removed. Nothing outside the world takes part.
"""
import sys

from mcs import MC

STATIONS = {
    # name: centre x, centre z, y of the ground's top block
    "Home": (613, 311, 63),
    "East Shore": (770, 311, 71),
    "West Shore": (462, 452, 69),
}
LINES = [
    # lower station, its face, higher station, its face, and how far from the lower one the slope starts.
    # The faces either look at each other or are at right angles, which gives the line one turn.
    ("Home", "E", "East Shore", "W", 98),
    ("Home", "S", "West Shore", "E", 20),
]

RISE = 6  # the floor block is this far above the ground block
DIRS = {"E": (1, 0), "W": (-1, 0), "S": (0, 1), "N": (0, -1)}
NAMES = {(1, 0): "east", (-1, 0): "west", (0, 1): "south", (0, -1): "north"}
SOFT = "replace #minecraft:replaceable"


class Frame:
    """Coordinates measured from a station's centre: t outward along a face, s to the right."""

    def __init__(self, cx, cz, face):
        self.cx, self.cz = cx, cz
        self.d = DIRS[face]
        self.r = (-self.d[1], self.d[0])
        self.out, self.back = NAMES[self.d], NAMES[(-self.d[0], -self.d[1])]
        self.right, self.left = NAMES[self.r], NAMES[(-self.r[0], -self.r[1])]
        self.axis = "east_west" if self.d[1] == 0 else "north_south"

    def at(self, t, s, y):
        return (self.cx + self.d[0] * t + self.r[0] * s, y, self.cz + self.d[1] * t + self.r[1] * s)

    def set(self, t, s, y, block):
        return "setblock %d %d %d %s" % (*self.at(t, s, y), block)

    def fill(self, t1, s1, y1, t2, s2, y2, block):
        a, b = self.at(t1, s1, y1), self.at(t2, s2, y2)
        lo, hi = [min(p, q) for p, q in zip(a, b)], [max(p, q) for p, q in zip(a, b)]
        return "fill %d %d %d %d %d %d %s" % (*lo, *hi, block)

    def box(self, t1, t2, s, y):
        """An entity selector volume over the rail blocks t1..t2 of the track at s."""
        a, b = self.at(t1, s, y), self.at(t2, s, y)
        x, z = min(a[0], b[0]), min(a[2], b[2])
        return "x=%d,y=%d,z=%d,dx=%d,dy=0,dz=%d" % (x, y, z, abs(a[0] - b[0]), abs(a[2] - b[2]))


def station(name, faces):
    """Commands for one station. `faces` maps each face in use to the name of the station it leads to."""
    cx, cz, g = STATIONS[name]
    d = g + RISE  # floor block; people and rails are at d + 1
    c = [
        f"kill @e[type=minecart,x={cx-6},y={g-2},z={cz-6},dx=12,dy={RISE+4},dz=12]",  # the old waiting carts
        f"fill {cx-5} {g+1} {cz-5} {cx+5} {d+3} {cz+5} air",
        f"fill {cx-6} {d+4} {cz-6} {cx+6} {d+8} {cz+6} air",
        f"fill {cx-5} {g+1} {cz+6} {cx-3} {d+3} {cz+12} air",
        # floor, keel beam for the command blocks, legs
        f"fill {cx-5} {d} {cz-5} {cx+5} {d} {cz+5} stone_bricks",
        f"fill {cx-4} {d} {cz-4} {cx+4} {d} {cz+4} spruce_planks",
        f"fill {cx-4} {d-1} {cz-1} {cx+4} {d-1} {cz+1} stone_bricks",
        f"fill {cx-1} {d-1} {cz-4} {cx+1} {d-1} {cz+4} stone_bricks",
        f"fill {cx-4} {d-2} {cz} {cx+4} {d-2} {cz} stone_bricks",
        f"fill {cx} {d-2} {cz-4} {cx} {d-2} {cz+4} stone_bricks",
    ]
    for sx in (-5, 5):
        for sz in (-5, 5):
            x, z = cx + sx, cz + sz
            c += [
                f"fill {x} {g-4} {z} {x} {d-1} {z} stone_bricks {SOFT}",
                f"fill {x} {d+1} {z} {x} {d+4} {z} spruce_log",
                f"setblock {x - sx // 5} {d-1} {z} stone_brick_stairs[half=top,facing={'east' if sx > 0 else 'west'}]",
                f"setblock {x} {d-1} {z - sz // 5} stone_brick_stairs[half=top,facing={'south' if sz > 0 else 'north'}]",
            ]
    # roof, lamps, the name pillar
    c += [
        f"fill {cx-6} {d+5} {cz-6} {cx+6} {d+5} {cz+6} dark_oak_slab[type=top]",
        f"fill {cx-4} {d+6} {cz-4} {cx+4} {d+6} {cz+4} dark_oak_slab",
        f"fill {cx-2} {d+6} {cz-2} {cx+2} {d+6} {cz+2} dark_oak_planks",
        f"fill {cx-1} {d+7} {cz-1} {cx+1} {d+7} {cz+1} dark_oak_slab",
        f"setblock {cx} {d+1} {cz} stone_bricks",
        f"setblock {cx} {d+2} {cz} chiseled_stone_bricks",
        f"fill {cx} {d+3} {cz} {cx} {d+4} {cz} stone_brick_wall",
    ]
    for sx in (-3, 3):
        for sz in (-3, 3):
            c.append(f"setblock {cx+sx} {d+4} {cz+sz} lantern[hanging=true]")
    for sx, sz in ((-4, 0), (4, 0), (0, -4), (0, 4)):
        c.append(f"setblock {cx+sx} {d-3} {cz+sz} lantern[hanging=true]")
    # stairs down to the south from the south-west corner
    for k in range(1, RISE + 1):
        y, z = d + 1 - k, cz + 5 + k
        c += [
            f"fill {cx-4} {g-3} {z} {cx-3} {y-1} {z} stone_bricks {SOFT}",
            f"fill {cx-4} {y} {z} {cx-3} {y} {z} stone_brick_stairs[facing=north]",
        ]
    for face in DIRS:
        f = Frame(cx, cz, face)
        sign = '%s_wall_sign[facing=%s]{front_text:{messages:["","%s","Station",""]}}'
        c.append(f.set(1, 0, d + 2, sign % ("spruce", f.out, name)))
        gaps = {-1, 0, 1} if face in faces else set()
        if face == "S":
            gaps |= {3, 4}
        for s in range(-4, 5):
            if s in gaps:
                continue
            if face in faces and abs(s) == 2:
                c += [f.set(5, s, d + 1, "stone_brick_wall"), f.set(5, s, d + 2, "lantern")]
            else:
                c.append(f.set(5, s, d + 1, "spruce_fence"))
        if face in faces:
            c += bays(f, d, faces[face])
    return c


def bays(f, d, dest):
    """The departure bay (right-hand track) and arrival pocket (left-hand track) of one face."""
    rail = "powered_rail[shape=%s,powered=%%s]" % f.axis
    c = [f.fill(2, s, d, 5, s, d, "stone_bricks") for s in (-1, 1)]
    for s in (-1, 1):
        c += [f.fill(2, s, d + 1, 2, s, d + 2, "stone_bricks"), f.set(2, s, d + 3, "lantern")]
    # departure: the cart waits on an unpowered rail against the buffer
    c += [
        f.set(3, 1, d + 1, rail % "false"),
        f.set(4, 1, d + 1, "rail[shape=%s]" % f.axis),
        f.set(5, 1, d, "redstone_block"),
        f.set(5, 1, d + 1, rail % "true"),
    ]
    text = '{front_text:{messages:["To","%s","","Sit in the cart"]}}' % dest
    c += [
        f.set(2, 2, d + 2, "spruce_wall_sign[facing=%s]%s" % (f.right, text)),
        f.set(2, 0, d + 2, "spruce_wall_sign[facing=%s]%s" % (f.left, text)),
    ]
    # arrival: the activator rail sets the rider down, two unpowered rails stop the cart
    c += [
        f.set(5, -1, d, "redstone_block"),
        f.set(5, -1, d + 1, "activator_rail[shape=%s,powered=true]" % f.axis),
        f.fill(3, -1, d + 1, 4, -1, d + 1, rail % "false"),
    ]
    # the four command blocks, under the floor between the tracks, running inward
    bay, clear, pocket = f.box(3, 3, 1, d + 1), f.box(3, 6, 1, d + 1), f.box(3, 4, -1, d + 1)
    seat, under = f.at(3, 1, d + 1), "%d %d %d" % f.at(3, 1, d)
    chain = [
        "execute unless entity @e[type=minecart,%s] run summon minecart %.1f %d %.1f {Invulnerable:1b}"
        % (clear, seat[0] + 0.5, seat[1], seat[2] + 0.5),
        f"execute as @e[type=minecart,{bay}] unless data entity @s Passengers run setblock {under} stone_bricks",
        f"execute as @e[type=minecart,{bay}] on passengers run setblock {under} redstone_block",
        f"execute as @e[type=minecart,{pocket}] unless data entity @s Passengers run kill @s",
    ]
    for i, cmd in enumerate(chain):
        kind = "repeating_command_block" if i == 0 else "chain_command_block"
        c.append(f.set(4 - i, 0, d - 1, "%s[facing=%s]{Command:'%s',auto:1b}" % (kind, f.back, cmd)))
    return c


def level(t, low, high, foot):
    return min(high, max(low, low + t - foot))


def arm(f, first, last, low, high, foot):
    """A straight double track in frame f from t=first to t=last, climbing from low to high at t=foot."""
    top = foot + high - low  # first t on the high level
    c = []
    for t in range(first, last + 1, 16):  # clear the way, trees and hilltops included
        u = min(t + 15, last)
        c.append(f.fill(t, -3, level(t, low, high, foot) + 1, u, 3, level(u, low, high, foot) + 7, "air"))
    for t1, t2, y in [(first, last, low)] if high == low else [(first, foot, low), (top, last, high)]:
        c += [
            f.fill(t1, -2, y, t2, 2, y, "stone_bricks"),
            f.fill(t1, 0, y, t2, 0, y, "spruce_planks"),
            f.fill(t1, -2, y + 1, t2, -2, y + 1, "stone_brick_slab"),
            f.fill(t1, 2, y + 1, t2, 2, y + 1, "stone_brick_slab"),
            f.fill(t1, -1, y + 1, t2, -1, y + 1, "rail[shape=%s]" % f.axis),
            f.fill(t1, 1, y + 1, t2, 1, y + 1, "rail[shape=%s]" % f.axis),
        ]
    for k in range(high - low):  # the slope: every rail powered
        t, y = foot + k, low + k
        c.append(f.fill(t, -2, low, t, 2, y, "stone_bricks"))
        for s in (-2, 0, 2):
            c.append(f.set(t, s, y + 1, "stone_brick_stairs[facing=%s]" % f.out))
        for s in (-1, 1):
            c += [
                f.set(t, s, y, "redstone_block"),
                f.set(t, s, y + 1, "powered_rail[shape=ascending_%s,powered=true]" % f.out),
            ]
    for t in range(first, last + 1):
        if foot <= t < top:
            continue
        y = level(t, low, high, foot)
        if t % 8 == 0:
            for s in (-1, 1):
                c += [
                    f.set(t, s, y, "redstone_block"),
                    f.set(t, s, y + 1, "powered_rail[shape=%s,powered=true]" % f.axis),
                ]
        if t % 8 == 4:
            c += [
                f.fill(t, -2, 25, t, -2, y - 1, "stone_bricks " + SOFT),
                f.fill(t, 2, 25, t, 2, y - 1, "stone_bricks " + SOFT),
                f.fill(t, -1, y - 1, t, 1, y - 1, "stone_bricks"),
            ]
            for s in (-2, 2):
                c += [
                    f.set(t - 1, s, y - 1, "stone_brick_stairs[half=top,facing=%s]" % f.out),
                    f.set(t + 1, s, y - 1, "stone_brick_stairs[half=top,facing=%s]" % f.back),
                ]
            s = 2 if t % 16 == 4 else -2
            c += [f.set(t, s, y + 1, "stone_brick_wall"), f.set(t, s, y + 2, "lantern")]
    return c


def corner(cx, cz, fa, fb, y):
    """The 5x5 turn where the arms from two stations meet. Cell (i, j) is i toward a's station, j toward b's."""
    a, b = (-fa.d[0], -fa.d[1]), (-fb.d[0], -fb.d[1])

    def at(i, j, yy):
        return "%d %d %d" % (cx + i * a[0] + j * b[0], yy, cz + i * a[1] + j * b[1])

    def fill(i1, j1, y1, i2, j2, y2, block):
        p, q = [int(v) for v in at(i1, j1, y1).split()], [int(v) for v in at(i2, j2, y2).split()]
        return "fill %d %d %d %d %d %d %s" % (*[min(u, v) for u, v in zip(p, q)], *[max(u, v) for u, v in zip(p, q)], block)

    ns, ew = sorted((NAMES[a], NAMES[b]), key=lambda n: n in ("east", "west"))
    c = [
        fill(-3, -3, y + 1, 2, 2, y + 7, "air"),
        fill(-2, -2, y, 2, 2, y, "stone_bricks"),
        fill(0, 0, y, 2, 0, y, "spruce_planks"),
        fill(0, 0, y, 0, 2, y, "spruce_planks"),
        fill(-2, -2, y + 1, -2, 2, y + 1, "stone_brick_slab"),
        fill(-2, -2, y + 1, 2, -2, y + 1, "stone_brick_slab"),
        "setblock %s stone_brick_slab" % at(2, 2, y + 1),
        fill(-1, -1, y + 1, 2, -1, y + 1, "rail[shape=%s]" % fa.axis),  # outer track
        fill(-1, -1, y + 1, -1, 2, y + 1, "rail[shape=%s]" % fb.axis),
        "setblock %s rail[shape=%s_%s]" % (at(-1, -1, y + 1), ns, ew),
        "setblock %s rail[shape=%s]" % (at(2, 1, y + 1), fa.axis),  # inner track
        "setblock %s rail[shape=%s]" % (at(1, 2, y + 1), fb.axis),
        "setblock %s rail[shape=%s_%s]" % (at(1, 1, y + 1), ns, ew),
        fill(-2, -2, 25, -2, -2, y - 1, "stone_bricks " + SOFT),
        fill(2, 2, 25, 2, 2, y - 1, "stone_bricks " + SOFT),
        "setblock %s stone_brick_wall" % at(-2, -2, y + 1),
        "setblock %s lantern" % at(-2, -2, y + 2),
    ]
    return c


def line(a, face_a, b, face_b, foot):
    """Commands for a line from the lower station to the higher: straight, or with one right-angle turn."""
    (ax, az, ag), (bx, bz, bg) = STATIONS[a], STATIONS[b]
    assert ag <= bg, "name the lower station first"
    fa, fb = Frame(ax, az, face_a), Frame(bx, bz, face_b)
    low, high = ag + RISE, bg + RISE
    if fa.d == (-fb.d[0], -fb.d[1]):
        length = (bx - ax) * fa.d[0] + (bz - az) * fa.d[1]
        assert length > 12 and fa.at(length, 0, 0) == (bx, 0, bz), "these two faces do not look at each other"
        return arm(fa, 6, length - 6, low, high, foot)
    assert fa.d[0] * fb.d[0] + fa.d[1] * fb.d[1] == 0, "the two faces must be opposite or at right angles"
    cx, cz = (ax, bz) if fa.d[0] == 0 else (bx, az)
    la = (cx - ax) * fa.d[0] + (cz - az) * fa.d[1]
    lb = (cx - bx) * fb.d[0] + (cz - bz) * fb.d[1]
    assert la > 12 and lb > 12 and foot + high - low < la - 3, "the turn does not lie in front of both faces"
    return arm(fa, 6, la - 3, low, high, foot) + arm(fb, 6, lb - 3, high, high, 0) + corner(cx, cz, fa, fb, high)


def chunks(only=()):
    """Areas to keep loaded while building, so it can be done from anywhere: one per station and per arm."""
    names = [n for n in STATIONS if not only or n in only]
    spans = [(STATIONS[n][:2], STATIONS[n][:2]) for n in names]
    for a, fa, b, _, _ in LINES:
        if a in names and b in names:
            (ax, az, _), (bx, bz, _) = STATIONS[a], STATIONS[b]
            turn = (ax, bz) if DIRS[fa][0] == 0 else (bx, az)
            spans += [((ax, az), turn), (turn, (bx, bz))]
    return ["%d %d %d %d" % (min(p[0], q[0]) - 16, min(p[1], q[1]) - 16, max(p[0], q[0]) + 16, max(p[1], q[1]) + 16)
            for p, q in spans]


def commands(only=()):
    """Everything, or just the named stations and the lines that run between them."""
    faces = {name: {} for name in STATIONS}
    for a, fa, b, fb, _ in LINES:
        faces[a][fa], faces[b][fb] = b, a
    c = []
    for ln in LINES:
        if not only or (ln[0] in only and ln[2] in only):
            c += line(*ln)
    for name in STATIONS:
        if not only or name in only:
            c += station(name, faces[name])
    return c


def main():
    only = [a for a in sys.argv[1:] if not a.startswith("--")]
    assert all(a in STATIONS for a in only), "stations are: " + ", ".join(STATIONS)
    c = commands(only)
    assert max(map(len, c)) <= 256, "a command is too long for the game"
    print(f"{len(c)} commands")
    if "--dry" in sys.argv:
        return
    m = MC()
    loaded = m.call("run_commands", {"commands": ["forceload add " + a for a in chunks(only)], "quiet": True, "stop_on_error": False})
    assert all(x["success"] for x in loaded["results"]), "could not keep the building site loaded"
    bad = 0
    for i in range(0, len(c), 40):
        r = m.call("run_commands", {"commands": c[i:i + 40], "quiet": True, "stop_on_error": False, "timeout_ms": 700})
        for x in r["results"]:
            out = str(x.get("output"))
            if not x["success"] and "No blocks were filled" not in out and "Could not set the block" not in out:
                bad += 1
                print("FAILED", x["command"][:90], out[:120])
    if "--keep-loaded" not in sys.argv:
        m.call("run_commands", {"commands": ["forceload remove " + a for a in chunks(only)], "quiet": True, "stop_on_error": False})
    print("built" if not bad else f"built, with {bad} failures")


if __name__ == "__main__":
    main()
