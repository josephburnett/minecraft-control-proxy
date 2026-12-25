# The build scripts

Each script here builds one thing in the world, from nothing or again over what is there, by
sending chat commands through the running proxy (`make run`). They share `kit.py`. `mcs.py` is
the small client for the proxy's tools.

    make script NAME=<script>                  build it (again)
    make script NAME=<script> ARGS=--dry       count its commands, send nothing
    make script NAME=<script> ARGS=<part>      rebuild only that part (where the script has parts)
    make check-scripts                         build every script offline, against no game, and check its commands

A rebuild is the repair: building is repeatable, and each part puts back what it owns. When
something is broken, rebuild the part it belongs to. Everything below is taken from the
scripts; when you change one, change its entry here.

## What exists

Coordinates are x y z, or x z for areas; "kept loaded while building" means the script forceloads
that area for the build and lets it go afterwards.

### House (`house.py`)
The half-timbered house: outer walls x 586..600, z 312..322, ground floor block y 65; three levels,
a balcony, an attic. Built with the proxy's `build` tool (shapes, checked after building). No parts:
`make script NAME=house`; `ARGS=dry` compiles it only.
The house has since been lived in and changed by hand, so do not rebuild it to repair it: that would
undo those changes and may empty its chests. Compare it with `structures/timber-house.schem` and put
back single blocks instead; save that file again after a deliberate change.

### Attic lab (`attic_lab.py`)
The house's attic (floor y 74) fitted out as a laboratory: brewing bench, tesla coils, specimen
tank, console, enchanting corner. Owns the slime `Specimen 7`, tag `specimen` (the cat machine and
the mob guard leave that tag alone). Stocks the two brewing stands at 594 75 314 and 595 75 314
and the barrel at 588 74 314 (the Control Room's "Refill house" refills these too). No parts:
`make script NAME=attic_lab`; `ARGS=dry` compiles the blocks only.

### Brook (`brook.py`)
A trench that takes the stream from x 597 east to the inlet at x 626 (z 330..334), its water
stepping down from y 65 to sea level, 62; a dam at 597 66 333. It reads the ground first (the
`blocks` tool) to decide where a bed or bank is needed. `make script NAME=brook`; `ARGS=dry` prints the plan.

### Cat machine (`cat_machine.py`)
A basement under the house (inside x 590..598, z 314..318, floor y 60) whose command blocks turn
every mob in the yard (x 584..605, y 55..95, z 308..328) into a cat, up to 16 cats. Removes the
yard's gates. Objective `yard`; tags `cat_check`, `catify`.
Rack: one row of 8 at y 61, z 318, from x 590 east; its redstone block at 590 60 318.
No parts: `make script NAME=cat_machine`.

### Control Room (`control_room.py`)
Behind the house: walls x 586..600, z 290..305, floor y 64. Six switch positions on the console
wall (z 297), at x 588, 590, ... 598: switch 1 Mob guard, 2 Refill house (runs once per switching
on), 3 Line sweeper, 4..6 spare. Tags: `mob_guard` (players), `ridden` (minecarts). The mob guard
spares the tag `specimen` and anything within 100 blocks of the stadium. Stock barrels on the south
wall, x 589..596, y 65, z 304, one per house container.
Racks: behind the glass, one per switch at its x, columns of six (y 65..70) snaking north from z 296;
a rack holds 36. **Forceloaded for good: 588 290 598 297** (the racks).
`make script NAME=control_room` rebuilds all of it and resets every lever and stock barrel;
`ARGS=--switch=N` installs only switch N.

### Railway (`railway.py`)
Elevated stations, floor 6 above the ground block: Home (613 311, ground y 63), East Shore
(770 311, 71), West Shore (462 452, 69), Badlands (190 -297, 70). Lines: Home E to East Shore W,
Home S to West Shore E, Home N to Badlands E (a high line, track bed at y 87). Every pillar of a
high line has a button on its top, between the tracks, that takes whoever presses it to the nearest
station (a command block in the pillar, two under the button). Each used face has
four command blocks under the floor between its tracks, from four blocks out toward the centre,
which hand out and collect carts (`Invulnerable` minecarts).
Kept loaded while building: each station and line arm, 16 blocks around; afterwards the Control
Room's racks are loaded again (`ARGS=--keep-loaded` leaves everything loaded).
`ARGS='Home "West Shore"'` builds only those stations and the line between them.

### East Shore Hotel (`hotel.py`)
North-west corner 742 330, ground floor block y 71, 42 x 19, roof y 86; the street to the north,
the pool terrace to the south. Parts: shell, openings, stairs, rooms, lobby, restaurant, lift, doors,
street, pool. Objectives `lift`, `sneak`, `sneaked` (the door closer counts `#d` in `lift`); tags
`hotel_door`, `hd0`..`hd5`, `due`.
Racks, under the lobby floor at y 69, one row each from x 762 east, running without power:
the lift (17 blocks) at z 343, the door closer at z 345.

### East Shore Mall (`mall.py`)
Outer wall x 794..854, z 281..341, floor y 71, on ground levelled over 784 275 .. 858 345 (kept
loaded while building). Parts: site, shell, color, garden, workshop, petstore, bouncy, firing_range, upsizer, field. Tags `workshop`,
`workshop_show` (item frames), `petstore` (animals, fish, the shopkeeper), `petstore_label`.
Racks, two under the floor at y 69, rows running south from z 284, each command run only while the
shop's Restock lever is on: the Workshop's from x 797 (20 to a row), the Pet Store's from x 830
(12 to a row); redstone blocks under their first blocks.
The bouncy house is the south-west corner shop (room x 795..820, z 329..340), a tower to y 102.
Its rack runs all the time: three layers under its floor from 796 68 330, 12 to a row. It gives
no damage and a jump boost that shrinks with height (III below 8 above the floor, II below 16,
I below 22, none above), lifts whoever stands on the launch pad, throws back whoever touches a
slime wall (a wind charge at their feet), and gives a random spawn egg (`EGGS`) to whoever rings
the bell at the top, once a climb. The climb is `CLIMB`. Objectives `bounce` (`#egg`), `bump`
(a wait between throws), `rung` (the game's own count of bells rung); tags `bwin`, `bwon`.
A full rebuild of the mall cuts the tower off at the roof and `bouncy` puts it back.
The firing range is the south-east corner shop and runs on out of the mall's east wall: room
x 828..878, z 329..340, the hill cut back round the part outside. The lobby (to x 839) is at the
mall's floor with three chests (`ARMS`: bows, crossbows and tridents; arrows, `BOOM` arrows that
explode where they land, TNT, fire charges; fireworks). Beyond the firing line the floor is one
lower and lined with barrier: side walls, ceiling, far end, and the floor you stand on (y 70) over
the one you see (y 69), so explosions break only what stands in it: targets (`TARGETS`, three in
the hay backstop, one hanging), three dummies and a plank hut of TNT. A target giving any
power has been hit: each hit adds to `#hits`, shown by an unlabelled text display over the line
(written to a sign at 828 65 332 first, which turns the score into text). The Reset button
(834 73 340) zeroes it, clears what lies about and clones the whole room back, chests full, from
a copy kept 20 below (x 827..879, y 49..57, z 328..341), then puts the dummies back. Rack from
830 68 331, 12 to a row, running all the time. Objective `range` (`#hits`, `#seen`, `#press`,
`#pressed`, `#rs`, `#t<n>`, `#o<n>`); tags `range` (frames, dummies, display), `dummy`,
`range_score`.
The Upsizer is the east side's north shop (room x 842..853, z 295..307), its roof raised to y 84.
The north half has a wall of buttons at z 295: six rows (`MORPH`, top row first: size, speed,
jump, step, gravity, safe fall), each a sign, a lever and nine buttons from smallest to biggest,
and a catwalk of grating at y 75 along the glass. A row whose lever is on lights its chosen
button. On the east wall, the TRANSMOGRIFY lever (853 73 297, on red) gives everything in the pen,
players too (x 842..853, z 301..307), an attribute modifier `m:<row>` for each row that is on;
the middle button takes it away. The RESET button beside it (853 73 296, on yellow) switches every row off and back to the middle. The DOOR button (853 73 298, on green; another outside on the door's frame, 855 73 300) opens or shuts the hangar door, which slides in
the back wall open from the middle (854, z 301..307, y 72..79; `#d` counts 0..16). The pen is
iron with yellow and black stripes on its frame; its pair of iron doors opens for three seconds
at a button on either side (`#pd`), set `strict`, since a door half set alone copies the other.
Rack: a wall of command blocks under the button wall from 842 49 295, 12 to a row, rows going
up, running all the time, and full; a second beside it from 842 49 296 has the lightning (thunder,
sparks, flashes and the pen's lamps flickering for a second after TRANSMOGRIFY, `#fx`, `#fq`) and
the door buttons (`#p`, `#op`). Objective `morph` (`#s`, `#v`, `#o`, `#c` and a row number; `#go`,
`#b`, `#ob`, `#d`, `#pd`). A full rebuild of the mall cuts this roof off too, and puts back the
banner in front of the hangar door; `upsizer` mends both.
The field (part `field`, `FIELD`) is the ground behind the hangar door, x 855..900, z 280..307, cut
into the hill to the mall's level, its cut faces in stone brick: a sprint track, steps and hurdles
that get taller, platforms with wider and wider gaps, a wall with holes of four sizes, and towers
5, 10 and 20 high. A fence and gate at z 308 part it from the mall's east entrance.

### West Shore Arena (`stadium.py`)
Centre 363 456, walking level y 71, main gate and booth to the east; the iron cage over it has
radius 60. Parts: shell, gates, trim, obstacles, dome, booth, causeway, shops, machine (the
machine needs the booth's switches, which are worked out either way). The path to West Shore
station is built with a full build only. Objective `arena`; tags `arena_mob`, `arena`,
`arena_spawn`, `fw`, `arena_gate`, `gx`, `gz`.
Rack: under the sand at y 68, from 355 68 452, 16 to a row, rows running south; its redstone block
at 355 67 452. Kept loaded while building: 278 371 463 541.

### Badlands test range (`bunker.py`)
The bunker's middle 184 -438 (ground block y 70), its control room below; the launch pad at
184 72 -482; the volcano at 215 -492 (foot y 70, rim y 86) with a village south of it. The
volcano's box, 196 60 -516 .. 246 91 -452, is copied 120 blocks down and put back each time it is
armed. Parts: bunker, pad, volcano, breach, floor, machine. Objective `range` (`#armed`, `#fly`, `#vol`, `#setup`,
`#busy`, `#orb`, `#snap`, `#rest`, `#tnt`, `#m`, `#n`, `#c20`, `#c80`, and the score of each volcano bomb). Tags: `rocket`,
`rocket_<piece>` (one per display entity), `stage`, `capsule`, `rocket_seat`, `rider` (the pilot),
`bomb`, `new`, `south`, `hit`, `drop`.
The Kaiju (setup 4) comes from the crater at 146 70 -486 (`BREACH`): a floor 24 across cut into
the hill, in a ring of fangs open towards the bunker. FIRE picks one of `KAIJU` at random and,
three seconds of rumbling later, summons it at scale 16, with sixteen times its health and attack,
twice its speed, and fire resistance; three at most. One more than 160 blocks from the crater is
brought back; the lever off removes them. Scores `#kai` (the count through a summoning), `#k`
(which mob), `#kn` (how many live), `#kb`; tags `kaiju`, `newk`, and `specimen`, which the
Control Room's mob guard spares. The crater is inside the orbital cannon's zone, so it is bombed
and put back with the rest.
The orbital cannon (setup 3) bombs `ZONE`, 124 51 -576 .. 246 110 -456: all the ground beyond the
bunker, pad and volcano included. Arming it copies the zone 78 blocks down (two layers a tick, 30
ticks); each pull of FIRE queues forty TNT, dropped from y 200 at random; switching its lever off,
once the last has burst, puts the copy back the same way. Part `floor` is the barrier under the
zone at y 50, as deep as bombing can dig, and the barrier case round the copy, which keeps water,
lava and gravel out of the copied sky.
Rack: a wall of command blocks behind the control room's north wall at z -449, from 178 40 -449,
12 to a row, rows going up; its redstone block at 178 39 -449. It must stay south of the zone:
a rack inside it would be copied and run twice. Kept loaded while building: 124 -576 246 -426.
To add a setup: a slot in SETUPS and its commands in `machine()`.

## How to add a new build

Copy the shape of an existing script (`cat_machine.py` is the smallest, `hotel.py` a typical one):

```python
#!/usr/bin/env python3
"""Build the <thing>: one line on what it is.

    make script NAME=<name>              build it (again)
    make script NAME=<name> ARGS=--dry   count the commands without running them
    make script NAME=<name> ARGS=<part>  rebuild only that part (parts: walls, machine)

What a player sees and does, and anything a maintainer needs to know.
"""
import kit

X, Y, Z = 600, 64, 300  # the site, at the top, so it can be moved
site = kit.Site(X, Y, Z)  # coordinates below are measured from here
c, fill, sign = site.c, site.fill, site.sign


def walls():
    fill(0, 0, 0, 8, 4, 8, "stone_bricks hollow")
    sign(4, 2, -1, "north", "", "My build")


def machine():
    c.append("scoreboard objectives add mybuild dummy")
    fill(0, -3, 0, 7, -2, 1, "stone")  # whatever rack was there before
    site.rack(["say tick"], (0, -2, 0), "east", "south", 8, power=True)
    c.append("gamerule command_block_output false")


PARTS = [walls, machine]  # in building order

if __name__ == "__main__":
    kit.build(PARTS, c, load=[f"{X-16} {Z-16} {X+24} {Z+24}"])
```

- One function per part, named as it is typed after `ARGS=`. A part puts back everything it
  owns, so rebuilding it is the repair.
- `kit.Site` collects commands with coordinates measured from an origin (`fill`, `put`, `pos`,
  `centre`, `sign`, `rack`); anything in world coordinates can go straight into `c`.
- `kit.rack(chain, start, along, then, width, ...)` lays out a chain of command blocks: a
  repeating block (or `first=`) and chain blocks after it, `width` to a row, every other row back
  the other way. The first block runs only while powered unless `auto=True`; `power=True` puts a
  redstone block under it, last. `inline=True` writes each command into its setblock instead of a
  `data merge` of its own; `prefix=` goes before every command.
- `kit.build` runs the parts named on the command line (or all) and hands the commands to
  `kit.run`, which checks the 256-character limit, honours `--dry`, keeps the `load` areas loaded
  while building, sends 40 commands at a time and prints the failures that matter.
- Take an objective and entity tags of your own, not in the list above, and add the build here.
- Run `make check-scripts` before building for real.

### Dungeon (`dungeon.py`) — hidden, under the hill west of the savanna village
Five dark netherite mazes one under the other (each 52 x 52 blocks, 17 cells a side, two-wide
corridors with loops), sealed in barrier all round and between, with rock over the case wherever
a cave or water touches it. Each has a middle room with a surprise (five doors, a trapped
treasure, a glass maze, an ambush, four levers) and a pit that sends you to a corner of the level
below. Nothing but the pits joins the parts. A level somebody has been in is put back from its
copy (kept 30 blocks below it) as soon as nobody is in it. Site: `X, Y, Z` = 493 36 361 is the
north-west corner of the first level's floor; the whole reaches from Y + 5 (below the sea bed)
down to Y - 59.

- The way in (`path`, `way_in`): a one-wide path of coarse dirt from the foot of West Shore station's
  stairs north up the hill (`PATH`), then a one-wide ledge at y 83 round the hill's north-west
  face (`LEDGE`, the blocks added; between them the way is the cliff's own outcrops) to an iron
  door in the north cliff at 501 84 351, a stone button beside it and another inside overhead.
  Behind it the passage turns twice to a chest of torches, a torch and the only sign, then the
  pit to level 1 at 507 82 364. It is meant to be found, not shown: no other signs or lights.
- The way out (`way_out`): the last pit sends you to `EXIT`, a room under the West Shore with a
  pool in its floor; a flooded passage runs west from it and up through the sea bed at `SEA`.
- `PATH` and `LEDGE` came from a search over the terrain, read from the region files of a
  throwaway server made with the world's seed; to move them, do that again.

The Control Room's mob guard is off for anyone inside the case (its box is written out in
`control_room.py`), and the dungeon's own mobs are tagged `specimen` so that a helmet on the hill
above does not kill them either.

Parts: `shell`, `levels`, `way_in`, `path`, `way_out`, `machine`. Objective `maze` (`#d0`..`#d4`
a level in use, the rooms' flags `#a*`, `#t1`, `#t3`, `#l*`); tag `maze_mob` (the ambush). Rack:
one layer under the copies, Y - 57. Mazes come from `SEEDS`. `PLAYERS` can be pointed at
stand-in entities to test it without players.

## Things learned about commands

- Every chat command must be at most 256 characters; `kit.run` refuses to send a longer one.
  A rack's command is set by a `data merge` of its own unless `inline`, so the setblock and the
  command count against the limit separately.
- A command block's command is written inside `'...'`, so it cannot contain a `'`; `kit.rack`
  refuses one.
- Put the redstone block that powers a rack in last, so that the first block notices. The cat
  machine sets stone there first, then the redstone block.
- A lever placed already on powers nothing until its block changes, so the block under it is
  swapped once the lever and lamp are in place (Control Room).
- The Control Room's racks sit in chunks that are kept loaded, so that its features work for
  everyone, everywhere. The bigger builds keep their site loaded while they are built, so that a
  build works from anywhere (`load=` in `kit.run`).
- The game fills at most 32768 blocks at once (`kit.fills` cuts bigger fills into slices); the
  volcano's copy is cloned eight layers at a time for the same reason.
- `/fill` reports "No blocks were filled" when nothing changed, `/setblock` "Could not set the
  block", a kill that finds nothing "No entity was found": all counted as failures by the game, all
  harmless on a rebuild (`kit.HARMLESS`).
- In this game version an entity's block state is `{id:"minecraft:x",properties:{...}}`, not the
  `x[...]` of a setblock: `kit.state()` turns one into the other.
- The middle of block n is n + 0.5, also when n is negative: write `kit.centre(x, y, z)`, never
  `f"{x}.5"`.
- A player who leaves the game while riding takes the vehicle entity with them, so the rocket makes
  a new seat when it is armed if the old one is gone. A rider sits a little below what they ride.
- A cart's own data does not list a player riding it; riders are found from their side
  (`on passengers on vehicle`).
- Items and experience orbs have `Health` too, so "has Health" needs a list of types left out;
  a tamed animal has an `Owner`.
- Without a `minecraft:dig_cooldown` memory a summoned warden digs itself away at once.
- Replacing a door's halves with `fill ... replace <door>[open=true]` needs `strict`: without it
  each half copies "open" back from the other.
- Flowing water travels seven blocks on the level, then needs a drop.
- Lava and water cannot flow into a `light` block (it can only hold water of its own), so a room
  that floods has none: the dungeon's treasure room is lit by a lantern instead.
- A `light[level=1]` block in every floor-level air block stops hostile mobs spawning while
  staying dark to the eye.
- Mobs to be removed are teleported out of sight before they are killed, so nothing they drop is
  left behind; a rebuild knocks old fittings off the walls, so their items are swept up after.
- An animal steps up on anything standing beside a fence and over it; frogs and goats jump fences;
  cats and foxes hunt rabbits and chickens.
