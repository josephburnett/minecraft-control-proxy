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
  High     For long distances: 12 blocks out of the station the line leaves the viaduct and
  line     climbs to a level three times as high, where it is two bare tracks on slabs
           with a pillar every 32 blocks. It comes down the same way at the far end.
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
    "Badlands": (190, -297, 70),
}
LINES = [
    # lower station, its face, higher station, its face, and how far from the lower one the slope starts.
    # The faces either look at each other or are at right angles, which gives the line one turn.
    ("Home", "E", "East Shore", "W", 98),
    ("Home", "S", "West Shore", "E", 20),
    # A sixth value makes it a high line: the level of its track bed, which it climbs to soon after
    # leaving each station. Three times a station's height (18 above the ground) is the usual choice.
    ("Home", "N", "Badlands", "E", 0, 87),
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
    c.append(f"kill @e[type=minecart,x={cx-6},y={g-2},z={cz-6},dx=12,dy={RISE-2},dz=12]")  # any that fell during the rebuild
    if name == "Home":  # Joe's oak planks, which bring the dip at the foot of these stairs level with the ground
        c.append(f"fill {cx-5} {g+1} {cz+6} {cx-3} {g+1} {cz+12} oak_planks replace air")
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


def profile(first, last, start, steps):
    """The support block's y under the rail at each t, and whether the rail there is flat, up or down.

    `steps` lists (t, level): from that t the track climbs or falls one block per block to that level.
    """
    h, kind, base, cur = {}, {}, {}, start
    for t in range(first, last + 1):
        h[t], kind[t], base[t] = cur, "flat", cur
    for foot, target in steps:
        n = abs(target - cur)
        assert first <= foot and foot + n <= last, "a slope does not fit on its arm"
        for k in range(n):
            t = foot + k
            kind[t] = "up" if target > cur else "down"
            h[t] = cur + k if target > cur else cur - k - 1
            base[t] = min(cur, target)
        for t in range(foot + n, last + 1):
            h[t] = base[t] = target
        cur = target
    return h, kind, base


def runs(ts, key):
    """Group consecutive t with the same key into (t1, t2, key)."""
    out = []
    for t in ts:
        if out and out[-1][1] == t - 1 and out[-1][2] == key(t):
            out[-1][1] = t
        else:
            out.append([t, t, key(t)])
    return out


def arm(f, first, last, start, steps, high=None):
    """A straight double track in frame f from t=first to t=last.

    It is a stone viaduct, except from t=high[0] to t=high[1], where it is the high line:
    two bare tracks on slabs with a pillar every 32 blocks.
    """
    h, kind, base = profile(first, last, start, steps)
    slim = lambda t: high is not None and high[0] <= t <= high[1]
    rail = "rail[shape=%s]" % f.axis
    c = []
    for t in range(first, last + 1, 16):  # clear the way, trees and hilltops included
        u = min(t + 15, last)
        ys = [h[v] for v in range(t, u + 1)]
        c.append(f.fill(t, -3, min(ys) + 1, u, 3, max(ys) + 7, "air"))
    for t1, t2, (flat, thin, y) in runs(range(first, last + 1), lambda t: (kind[t] == "flat", slim(t), h[t])):
        if flat and thin:
            for s in (-1, 1):
                c += [f.fill(t1, s, y, t2, s, y, "deepslate_brick_slab[type=top]"), f.fill(t1, s, y + 1, t2, s, y + 1, rail)]
        elif flat:
            c += [
                f.fill(t1, -2, y, t2, 2, y, "stone_bricks"),
                f.fill(t1, 0, y, t2, 0, y, "spruce_planks"),
                f.fill(t1, -2, y + 1, t2, -2, y + 1, "stone_brick_slab"),
                f.fill(t1, 2, y + 1, t2, 2, y + 1, "stone_brick_slab"),
                f.fill(t1, -1, y + 1, t2, -1, y + 1, rail),
                f.fill(t1, 1, y + 1, t2, 1, y + 1, rail),
            ]
    for t in range(first, last + 1):
        y = h[t]
        if kind[t] != "flat":  # a slope: every rail powered, from a redstone block every fourth
            uphill = f.out if kind[t] == "up" else f.back
            if slim(t):
                under = "redstone_block" if t % 4 == 0 else "deepslate_bricks"
            else:
                under = "redstone_block"
                c.append(f.fill(t, -2, base[t], t, 2, y, "stone_bricks"))
                for s in (-2, 0, 2):
                    c.append(f.set(t, s, y + 1, "stone_brick_stairs[facing=%s]" % uphill))
            for s in (-1, 1):
                c += [f.set(t, s, y, under), f.set(t, s, y + 1, "powered_rail[shape=ascending_%s,powered=true]" % uphill)]
        elif t % 8 == 0:
            for s in (-1, 1):
                c += [
                    f.set(t, s, y, "redstone_block"),
                    f.set(t, s, y + 1, "powered_rail[shape=%s,powered=true]" % f.axis),
                ]
        if slim(t) and t % 32 == 12:  # a pillar with a crossbeam and two braces
            c += [
                f.fill(t, 0, 25, t, 0, y - 1, "deepslate_bricks " + SOFT),
                f.set(t, 0, y, "deepslate_bricks"),
                f.set(t, 1, y - 1, "deepslate_brick_stairs[half=top,facing=%s]" % f.left),
                f.set(t, -1, y - 1, "deepslate_brick_stairs[half=top,facing=%s]" % f.right),
            ]
            if kind[t] == "flat":
                c += [f.set(t, s, y, "deepslate_bricks") for s in (-1, 1)]
        if not slim(t) and kind[t] == "flat" and t % 8 == 4:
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


def corner(cx, cz, fa, fb, y, slim=False):
    """The 5x5 turn where the arms from two stations meet. Cell (i, j) is i toward a's station, j toward b's."""
    a, b = (-fa.d[0], -fa.d[1]), (-fb.d[0], -fb.d[1])

    def at(i, j, yy):
        return "%d %d %d" % (cx + i * a[0] + j * b[0], yy, cz + i * a[1] + j * b[1])

    def fill(i1, j1, y1, i2, j2, y2, block):
        p, q = [int(v) for v in at(i1, j1, y1).split()], [int(v) for v in at(i2, j2, y2).split()]
        return "fill %d %d %d %d %d %d %s" % (*[min(u, v) for u, v in zip(p, q)], *[max(u, v) for u, v in zip(p, q)], block)

    ns, ew = sorted((NAMES[a], NAMES[b]), key=lambda n: n in ("east", "west"))
    c = [fill(-3, -3, y + 1, 2, 2, y + 7, "air")]
    if slim:
        c += [fill(-1, -1, y, 1, 1, y, "deepslate_bricks"), fill(0, 0, 25, 0, 0, y - 1, "deepslate_bricks " + SOFT)]
        c += ["setblock %s deepslate_brick_slab[type=top]" % at(i, j, y) for i, j in ((2, 1), (2, -1), (1, 2), (-1, 2))]
    else:
        c += [
            fill(-2, -2, y, 2, 2, y, "stone_bricks"),
            fill(0, 0, y, 2, 0, y, "spruce_planks"),
            fill(0, 0, y, 0, 2, y, "spruce_planks"),
            fill(-2, -2, y + 1, -2, 2, y + 1, "stone_brick_slab"),
            fill(-2, -2, y + 1, 2, -2, y + 1, "stone_brick_slab"),
            "setblock %s stone_brick_slab" % at(2, 2, y + 1),
            fill(-2, -2, 25, -2, -2, y - 1, "stone_bricks " + SOFT),
            fill(2, 2, 25, 2, 2, y - 1, "stone_bricks " + SOFT),
            "setblock %s stone_brick_wall" % at(-2, -2, y + 1),
            "setblock %s lantern" % at(-2, -2, y + 2),
        ]
    c += [
        fill(-1, -1, y + 1, 2, -1, y + 1, "rail[shape=%s]" % fa.axis),  # outer track
        fill(-1, -1, y + 1, -1, 2, y + 1, "rail[shape=%s]" % fb.axis),
        "setblock %s rail[shape=%s_%s]" % (at(-1, -1, y + 1), ns, ew),
        "setblock %s rail[shape=%s]" % (at(2, 1, y + 1), fa.axis),  # inner track
        "setblock %s rail[shape=%s]" % (at(1, 2, y + 1), fb.axis),
        "setblock %s rail[shape=%s_%s]" % (at(1, 1, y + 1), ns, ew),
    ]
    return c


LEAD = 12  # a high line leaves its station as a viaduct for this many blocks before it climbs


def line(a, face_a, b, face_b, foot, top=None):
    """Commands for a line from the lower station to the higher: straight, or with one right-angle turn.

    With `top`, it is a high line: it climbs to that level soon after each station and stays there.
    """
    (ax, az, ag), (bx, bz, bg) = STATIONS[a], STATIONS[b]
    assert ag <= bg, "name the lower station first"
    fa, fb = Frame(ax, az, face_a), Frame(bx, bz, face_b)
    low, high = ag + RISE, bg + RISE
    if fa.d == (-fb.d[0], -fb.d[1]):
        length = (bx - ax) * fa.d[0] + (bz - az) * fa.d[1]
        assert length > 12 and fa.at(length, 0, 0) == (bx, 0, bz), "these two faces do not look at each other"
        if top is None:
            return arm(fa, 6, length - 6, low, [(foot, high)])
        down = length - LEAD - (top - high) + 1
        return arm(fa, 6, length - 6, low, [(LEAD, top), (down, high)], (LEAD, length - LEAD))
    assert fa.d[0] * fb.d[0] + fa.d[1] * fb.d[1] == 0, "the two faces must be opposite or at right angles"
    cx, cz = (ax, bz) if fa.d[0] == 0 else (bx, az)
    la = (cx - ax) * fa.d[0] + (cz - az) * fa.d[1]
    lb = (cx - bx) * fb.d[0] + (cz - bz) * fb.d[1]
    assert la > 12 and lb > 12, "the turn does not lie in front of both faces"
    if top is None:
        return arm(fa, 6, la - 3, low, [(foot, high)]) + arm(fb, 6, lb - 3, high, []) + corner(cx, cz, fa, fb, high)
    return (arm(fa, 6, la - 3, low, [(LEAD, top)], (LEAD, la)) + arm(fb, 6, lb - 3, high, [(LEAD, top)], (LEAD, lb))
            + corner(cx, cz, fa, fb, top, slim=True))


def chunks(only=()):
    """Areas to keep loaded while building, so it can be done from anywhere: one per station and per arm."""
    names = [n for n in STATIONS if not only or n in only]
    spans = [(STATIONS[n][:2], STATIONS[n][:2]) for n in names]
    for a, fa, b, *_ in LINES:
        if a in names and b in names:
            (ax, az, _), (bx, bz, _) = STATIONS[a], STATIONS[b]
            turn = (ax, bz) if DIRS[fa][0] == 0 else (bx, az)
            spans += [((ax, az), turn), (turn, (bx, bz))]
    return ["%d %d %d %d" % (min(p[0], q[0]) - 16, min(p[1], q[1]) - 16, max(p[0], q[0]) + 16, max(p[1], q[1]) + 16)
            for p, q in spans]


def commands(only=()):
    """Everything, or just the named stations and the lines that run between them."""
    faces = {name: {} for name in STATIONS}
    for a, fa, b, fb, *_ in LINES:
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
    assert all(x["success"] or "No chunks were marked" in str(x.get("output")) for x in loaded["results"]), \
        "could not keep the building site loaded"
    bad = 0
    for i in range(0, len(c), 40):
        r = m.call("run_commands", {"commands": c[i:i + 40], "quiet": True, "stop_on_error": False, "timeout_ms": 700})
        for x in r["results"]:
            out = str(x.get("output"))
            if not x["success"] and not any(ok in out for ok in ("No blocks were filled", "Could not set the block", "No entity was found")):
                bad += 1
                print("FAILED", x["command"][:90], out[:120])
    if "--keep-loaded" not in sys.argv:
        # The Control Room's racks sit beside Home station and must stay loaded: put them back.
        m.call("run_commands", {"commands": ["forceload remove " + a for a in chunks(only)] + ["forceload add 588 290 598 297"],
                                "quiet": True, "stop_on_error": False})
    print("built" if not bad else f"built, with {bad} failures")


if __name__ == "__main__":
    main()
