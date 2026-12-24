"""What the build scripts share: placing blocks from an origin, racks of command blocks, and sending it all.

A build is a list of chat commands, made by its parts and sent by run() or build():

    import kit
    site = kit.Site(600, 64, 300)  # the coordinates below are measured from here
    c, fill, put = site.c, site.fill, site.put
    def walls(): fill(0, 0, 0, 8, 4, 8, "stone_bricks hollow")
    def machine(): site.rack(["say tick"], (1, -2, 1), "east", power=True)
    kit.build([walls, machine], c)  # the parts named on the command line, or all; --dry only counts

README.md in this folder is the template in full, with what has been learned about commands.
"""
import sys

_mc = None


def mc():
    """The connection to the running proxy, opened on first use and shared."""
    global _mc
    if _mc is None:
        from mcs import MC
        _mc = MC()
    return _mc


def centre(x, y, z):
    """The middle of block column x, z at height y, for summoning and teleporting: n + 0.5, also when n is negative."""
    return f"{x + 0.5} {y} {z + 0.5}"


def state(block):
    """A block as this version of the game stores it in an entity: door[half=upper] -> {id:"minecraft:door",properties:{half:"upper"}}."""
    name, _, props = block.rstrip("]").partition("[")
    props = ",".join('%s:"%s"' % tuple(kv.split("=")) for kv in props.split(",") if kv)
    return '{id:"minecraft:%s"%s}' % (name, ",properties:{%s}" % props if props else "")


def sign(facing, *lines, wood="oak", glow=True):
    """A wall sign with up to four lines of text, as a block for put()."""
    text = ",".join('"%s"' % t for t in (list(lines) + [""] * 4)[:4])
    return "%s_wall_sign[facing=%s]{front_text:{%smessages:[%s]}}" % (wood, facing, "has_glowing_text:1b," if glow else "", text)


def fills(x1, y1, z1, x2, y2, z2, block):
    """A /fill in world coordinates, cut into slices along z when it is bigger than the game allows (32768 blocks)."""
    if (abs(x2 - x1) + 1) * (abs(y2 - y1) + 1) * (abs(z2 - z1) + 1) <= 32768:
        return [f"fill {x1} {y1} {z1} {x2} {y2} {z2} {block}"]
    x1, x2, y1, y2, z1, z2 = *sorted((x1, x2)), *sorted((y1, y2)), *sorted((z1, z2))
    step = max(1, 32768 // ((x2 - x1 + 1) * (y2 - y1 + 1)))
    return [f"fill {x1} {y1} {z} {x2} {y2} {min(z + step - 1, z2)} {block}" for z in range(z1, z2 + 1, step)]


STEP = {"east": (1, 0, 0), "west": (-1, 0, 0), "up": (0, 1, 0), "down": (0, -1, 0), "south": (0, 0, 1), "north": (0, 0, -1)}
BACK = {"east": "west", "west": "east", "up": "down", "down": "up", "south": "north", "north": "south"}


def rack(chain, start, along, then=None, width=None, first="repeating_command_block", auto=False, inline=False,
         power=False, prefix=""):
    """Command blocks that run `chain` in order, each command after `prefix`; start is the first block's world x, y, z.

    The blocks go `along` that way, `width` to a row (one row if None), every other row back the
    other way, each row one block further `then` that way. The first block is `first`; it runs by
    itself if `auto`, otherwise only while powered: `power` puts a redstone block under it, last,
    so that it notices. Each command is set by a `data merge` of its own, which leaves it the most
    room under the 256-character limit; `inline` puts it in the block's setblock instead.
    """
    out = []
    for i, command in enumerate(prefix + q for q in chain):
        assert "'" not in command, "a command block's command is written in '...': " + command
        row, col = divmod(i, width) if width else (0, i)
        k = width - 1 - col if row % 2 else col
        a, b = STEP[along], STEP[then] if then else (0, 0, 0)
        p = "%s %s %s" % tuple(s + a[j] * k + b[j] * row for j, s in enumerate(start))
        facing = then if width and col == width - 1 else BACK[along] if row % 2 else along
        kind = "chain_command_block" if i else first
        on = 1 if i or auto else 0
        if inline:
            out.append(f"setblock {p} {kind}[facing={facing}]{{Command:'{command}',auto:{on}b}}")
        else:
            out += [f"setblock {p} {kind}[facing={facing}]", "data merge block %s {%sCommand:'%s'}" % (p, "auto:1b," if on else "", command)]
    if power:
        out.append("setblock %s %s %s redstone_block" % (start[0], start[1] - 1, start[2]))
    return out


class Site:
    """Commands for one build, collected in .c, with x, y and z measured from an origin."""

    def __init__(self, x=0, y=0, z=0):
        self.x, self.y, self.z, self.c = x, y, z, []

    def at(self, x, y, z):
        return self.x + x, self.y + y, self.z + z

    def pos(self, x, y, z):
        return "%s %s %s" % self.at(x, y, z)

    def centre(self, x, y, z):
        return centre(*self.at(x, y, z))

    def fill(self, x1, y1, z1, x2, y2, z2, block):
        self.c += fills(*self.at(x1, y1, z1), *self.at(x2, y2, z2), block)

    def put(self, x, y, z, block):
        self.c.append(f"setblock {self.pos(x, y, z)} {block}")

    def sign(self, x, y, z, facing, *lines, wood="oak", glow=True):
        self.put(x, y, z, sign(facing, *lines, wood=wood, glow=glow))

    def rack(self, chain, start, along, then=None, width=None, **kw):
        """rack(), with `start` measured from the origin."""
        self.c += rack(chain, self.at(*start), along, then, width, **kw)


class Shapes:
    """Shapes for the proxy's `build` tool, which makes the fewest /fill and /setblock commands of them."""

    def __init__(self):
        self.shapes, self.blocks = [], []

    def box(self, a, b, block, shape="box", **more):
        self.shapes.append({"shape": shape, "from": xyz(*a), "to": xyz(*b), "block": block, **more})

    def put(self, x, y, z, block):
        self.blocks.append({"pos": xyz(x, y, z), "block": block})

    def build(self, dry=False):
        """Build them all (the single blocks last), check the result, and return the tool's report without its commands."""
        shapes = self.shapes + ([{"shape": "blocks", "blocks": self.blocks}] if self.blocks else [])
        r = mc().call("build", {"shapes": shapes, "verify": True, "dry_run": dry})
        r.pop("commands", None)
        return r


def xyz(x, y, z):
    return {"x": x, "y": y, "z": z}


def chosen(names, what="parts"):
    """The names given on the command line (none means all); a name not in `names` stops the script."""
    only = [a for a in sys.argv[1:] if not a.startswith("--")]
    assert all(a in names for a in only), f"{what} are: " + ", ".join(names)
    return only


def build(parts, c, **run_args):
    """Run the parts named on the command line (all if none is), in their order here, then run() what they made in c."""
    only = chosen([p.__name__ for p in parts])
    for part in parts:
        if not only or part.__name__ in only:
            part()
    run(c, **run_args)


# Failures that only mean there was nothing to do: /fill and /setblock report unchanged blocks as
# failures, a kill finds nothing to kill, an objective or chunk is already there.
HARMLESS = ("No blocks were filled", "Could not set the block", "No entity was found", "already", "No chunks were")


def run(c, timeout=700, load=(), restore=()):
    """Send the commands, 40 at a time, and report those that failed for a reason that matters. With --dry, only count them.

    `load` lists areas ("x1 z1 x2 z2") to keep loaded while building, so that it works from anywhere;
    afterwards they are let go (unless --keep-loaded is given) and the `restore` areas, which must
    always stay loaded and share chunks with them, are loaded again.
    """
    assert max(map(len, c), default=0) <= 256, "a command is too long for the game: " + max(c, key=len)
    print(f"{len(c)} commands")
    if "--dry" in sys.argv:
        return

    def send(commands, **more):
        return mc().call("run_commands", {"commands": commands, "quiet": True, "stop_on_error": False, **more})
    if load:
        r = send(["forceload add " + a for a in load])
        assert all(x["success"] or "No chunks were marked" in str(x.get("output")) for x in r["results"]), \
            "could not keep the building site loaded"
    bad = 0
    for i in range(0, len(c), 40):
        for x in send(c[i:i + 40], timeout_ms=timeout)["results"]:
            out = str(x.get("output"))
            unmet = x["command"].startswith("execute ") and not x.get("output")  # its condition was false: nothing to do
            if not x["success"] and not unmet and not any(ok in out for ok in HARMLESS):
                bad += 1
                print("FAILED", x["command"][:100], out[:120])
    if load and "--keep-loaded" not in sys.argv:
        send(["forceload remove " + a for a in load] + ["forceload add " + a for a in restore])
    print("built" if not bad else f"built, with {bad} failures")
