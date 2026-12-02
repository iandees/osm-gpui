#!/usr/bin/env python3
"""Build the lane-drawing test cases: one .osm file with every case laid out
on a grid, and an osmscript that visits and screenshots each one.

Usage:
    python3 scripts/make-lane-cases.py

Writes:
    tests/fixtures/lane-cases.osm             the cases (load it in the app)
    docs/screenshots/lane-cases.osmscript     captures each case to target/lane-cases/

Each case sits in its own CELL x CELL metre square; each category is one row
of the grid. Every way carries `fixture:case=<id>`, and a node at the top of
the cell carries the case's id and title (as `name`, so it is labelled on the
map). `cargo run --example lane_gallery` renders all of them headlessly.

Geometry is given in local metres: x east, y north, angles in degrees
counter-clockwise from east. Traffic drives on the right.
"""
import math
import os
from xml.sax.saxutils import quoteattr

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
OSM_OUT = os.path.join(ROOT, "tests", "fixtures", "lane-cases.osm")
SCRIPT_OUT = os.path.join(ROOT, "docs", "screenshots", "lane-cases.osmscript")

LAT0, LON0 = 45.10, -93.20
CELL = 240.0  # metres per case
ARM = 90.0  # default arm length from a case's centre
M_PER_DEG_LAT = 111_320.0
M_PER_DEG_LON = M_PER_DEG_LAT * math.cos(math.radians(LAT0))


def pol(deg, r=ARM):
    a = math.radians(deg)
    return (r * math.cos(a), r * math.sin(a))


class Case:
    def __init__(self, cid, title):
        self.id = cid
        self.title = title
        self.nodes = {}  # name -> (x, y, tags)
        self.ways = []  # (node names, tags)

    def n(self, name, x, y, **tags):
        self.nodes[name] = (x, y, tags)
        return name

    def arm(self, name, deg, r=ARM):
        x, y = pol(deg, r)
        return self.n(name, x, y)

    def way(self, names, **tags):
        self.ways.append((list(names), {k.replace("__", ":"): str(v) for k, v in tags.items()}))


CASES = []


def case(cid, title):
    """A new case in row `cid[0]`. Cases are numbered in order within their
    row (the digits in `cid` are only a reading aid), so removing one never
    leaves a gap."""
    row = cid[0]
    n = sum(1 for c in CASES if c.id[0] == row) + 1
    c = Case(f"{row}{n:02d}", title)
    CASES.append(c)
    return c


# Common tag sets. `__` becomes `:` in keys.
R11 = dict(highway="residential", lanes=2, name="Side St")
P22 = dict(highway="primary", lanes=4, name="Main St")
P11 = dict(highway="primary", lanes=2, name="Main St")


def horizontal(c, tags, reverse=False):
    c.arm("w", 180)
    c.arm("e", 0)
    c.way(["e", "w"] if reverse else ["w", "e"], **tags)


# ---------------------------------------------------------------- A: one road
c = case("A01", "residential lanes=2")
horizontal(c, R11)
c = case("A02", "primary lanes=4 (2+2)")
horizontal(c, P22)
c = case("A03", "lanes=3, 2 forward / 1 backward")
horizontal(c, dict(highway="primary", lanes=3, lanes__forward=2, lanes__backward=1))
c = case("A04", "lanes=3 with centre both_ways turn lane")
horizontal(c, dict(highway="secondary", lanes=3, lanes__forward=1, lanes__backward=1,
                   lanes__both_ways=1, turn__lanes__both_ways="left"))
c = case("A05", "oneway lanes=1")
horizontal(c, dict(highway="primary", oneway="yes", lanes=1))
c = case("A06", "oneway lanes=3, left|through|through;right")
horizontal(c, dict(highway="primary", oneway="yes", lanes=3,
                   turn__lanes="left|through|through;right"))
c = case("A07", "lanes=5, 3 fwd (left|through|right) / 2 bwd")
horizontal(c, dict(highway="primary", lanes=5, lanes__forward=3, lanes__backward=2,
                   turn__lanes__forward="left|through|right",
                   turn__lanes__backward="through|through;right"))
c = case("A08", "2+2 with forward bus lane")
horizontal(c, dict(highway="primary", lanes=4, lanes__forward=2, lanes__backward=2,
                   bus__lanes__forward="|designated"))
c = case("A09", "oneway=-1 lanes=2 (traffic runs east to west)")
horizontal(c, dict(highway="secondary", oneway="-1", lanes=2))
c = case("A10", "motorway lanes=4 (implied oneway)")
horizontal(c, dict(highway="motorway", lanes=4))
c = case("A11", "A03 drawn east to west (1 fwd / 2 bwd)")
horizontal(c, dict(highway="primary", lanes=3, lanes__forward=1, lanes__backward=2), reverse=True)
c = case("A12", "1+1 plus forward bike lane (vehicle:lanes)")
horizontal(c, dict(highway="secondary", lanes=2, lanes__forward=1, lanes__backward=1,
                   vehicle__lanes__forward="yes|no", bicycle__lanes__forward="yes|designated"))
c = case("A13", "diagonal 2+2 at 30 degrees")
c.arm("a", 210)
c.arm("b", 30)
c.way(["a", "b"], **P22)

# ---------------------------------------------------------------- B: bends
for i, turn in enumerate([15, 45, 90, 135]):
    c = case(f"B0{i + 1}", f"2+2 bend of {turn} degrees in one way")
    c.n("m", 0, 0)
    c.arm("a", 180)
    c.arm("b", -turn)
    c.way(["a", "m", "b"], **P22)
c = case("B05", "oneway lanes=3, 90 degree bend")
c.n("m", 0, 0)
c.arm("a", 180)
c.arm("b", -90)
c.way(["a", "m", "b"], highway="primary", oneway="yes", lanes=3)


def arc(c, prefix, cx, cy, r, a0, a1, steps):
    names = []
    for k in range(steps + 1):
        a = math.radians(a0 + (a1 - a0) * k / steps)
        names.append(c.n(f"{prefix}{k}", cx + r * math.cos(a), cy + r * math.sin(a)))
    return names


c = case("B06", "2+2 curve, radius 40 m, 90 degrees, 12 nodes")
pts = arc(c, "k", -40, -40, 40, 90, 0, 11)
c.arm("a", 180)
c.n("b", 0, -ARM)
c.way(["a"] + pts + ["b"], **P22)
c = case("B07", "2+2 curve, radius 12 m (tighter than the road)")
pts = arc(c, "k", -12, -12, 12, 90, 0, 8)
c.n("a", -ARM, 0)
c.n("b", 0, -ARM)
c.way(["a"] + pts + ["b"], **P22)
c = case("B08", "S-curve, 1+1, radius 25 m")
p1 = arc(c, "p", -50, -25, 25, 90, 0, 6)
p2 = arc(c, "q", 0, -25, 25, 180, 270, 6)
c.n("a", -ARM, 0)
c.n("b", ARM, -50)
c.way(["a"] + p1 + p2[1:] + ["b"], **P11)
c = case("B09", "60 degree bend where two identical ways meet")
c.n("m", 0, 0)
c.arm("a", 180)
c.arm("b", -60)
c.way(["a", "m"], **P22)
c.way(["m", "b"], **P22)
c = case("B10", "B09 with the second way reversed (fwd/bwd swapped)")
c.n("m", 0, 0)
c.arm("a", 180)
c.arm("b", -60)
c.way(["a", "m"], highway="primary", lanes=3, lanes__forward=2, lanes__backward=1, name="Main St")
c.way(["b", "m"], highway="primary", lanes=3, lanes__forward=1, lanes__backward=2, name="Main St")
c = case("B11", "two same-direction ways meeting straight, second reversed")
c.n("m", 0, 0)
c.arm("a", 180)
c.arm("b", 0)
c.way(["a", "m"], highway="primary", lanes=3, lanes__forward=2, lanes__backward=1, name="Main St")
c.way(["b", "m"], highway="primary", lanes=3, lanes__forward=1, lanes__backward=2, name="Main St")

# ---------------------------------------------------------------- C: lane changes end to end


def chain(c, segs, bend=0.0):
    """Ways west to east joined end to end; `segs` is (length, tags) and the
    last segment turns by `bend` degrees at the joint before it."""
    total = sum(s[0] for s in segs)
    x, y = -total / 2, 0.0
    names = [c.n("j0", x, y)]
    heading = 0.0
    for i, (length, tags) in enumerate(segs):
        if i == len(segs) - 1:
            heading = -bend
        x += length * math.cos(math.radians(heading))
        y += length * math.sin(math.radians(heading))
        names.append(c.n(f"j{i + 1}", x, y))
        c.way([names[-2], names[-1]], **tags)


OW2 = dict(highway="primary", oneway="yes", lanes=2, name="Main St")
c = case("C01", "oneway 2 -> 3, left turn lane added (left||)")
chain(c, [(90, OW2), (90, dict(OW2, lanes=3, turn__lanes="left||"))])
c = case("C02", "oneway 2 -> 3, right turn lane added (||right)")
chain(c, [(90, OW2), (90, dict(OW2, lanes=3, turn__lanes="||right"))])
c = case("C03", "oneway 2 -> 4, left|||right")
chain(c, [(90, OW2), (90, dict(OW2, lanes=4, turn__lanes="left|||right"))])
c = case("C04", "two-way 1+1 -> 2+2")
chain(c, [(90, P11), (90, P22)])
c = case("C05", "1+1 -> left turn bay (fwd left|through, bwd 1)")
chain(c, [(90, P11), (90, dict(P11, lanes=3, lanes__forward=2, lanes__backward=1,
                                turn__lanes__forward="left|through"))])
c = case("C06", "1+1 -> 1+1 with centre both_ways lane")
chain(c, [(90, P11), (90, dict(P11, lanes=3, lanes__forward=1, lanes__backward=1,
                                lanes__both_ways=1))])
c = case("C07", "oneway 3 -> 2 lane drop (through|through|merge_to_left)")
chain(c, [(90, dict(OW2, lanes=3, turn__lanes="through|through|merge_to_left")), (90, OW2)])
c = case("C08", "oneway 2 -> 3 (left||) at a 45 degree bend")
chain(c, [(90, OW2), (90, dict(OW2, lanes=3, turn__lanes="left||"))], bend=45)
c = case("C09", "C04 with the 2+2 way drawn east to west")
c.arm("a", 180)
c.n("m", 0, 0)
c.arm("b", 0)
c.way(["a", "m"], **P11)
c.way(["b", "m"], **P22)
c = case("C10", "short 30 m left turn bay between 1+1 ways")
chain(c, [(75, P11), (30, dict(P11, lanes=3, lanes__forward=2, lanes__backward=1,
                                turn__lanes__forward="left|through")), (75, P11)])
c = case("C11", "2+2 primary -> 1+1 secondary, same name")
chain(c, [(90, P22), (90, dict(highway="secondary", lanes=2, name="Main St"))])
c = case("C12", "lanes=2 residential -> residential with no lane tags")
chain(c, [(90, R11), (90, dict(highway="residential", name="Side St"))])
c = case("C13", "two-way 1+1 -> 2 fwd (through|right) / 1 bwd")
chain(c, [(90, P11), (90, dict(P11, lanes=3, lanes__forward=2, lanes__backward=1,
                                turn__lanes__forward="through|right"))])
c = case("C14", "oneway 1 -> 3 (left|through|right)")
chain(c, [(90, dict(OW2, lanes=1)), (90, dict(OW2, lanes=3, turn__lanes="left|through|right"))])

# ---------------------------------------------------------------- D: T junctions


def tee(c, main, side, angle=90, split=False, side_in=False, main_bend=0.0):
    """Main road west to east through `c`; a side road leaving at `angle`
    degrees (measured from the eastbound main road, clockwise: 90 = south).
    `side_in` draws the side road toward the junction."""
    c.n("c", 0, 0)
    c.arm("w", 180)
    c.arm("e", -main_bend)
    c.arm("s", -angle)
    if split:
        c.way(["w", "c"], **main)
        c.way(["c", "e"], **main)
    else:
        c.way(["w", "c", "e"], **main)
    c.way(["s", "c"] if side_in else ["c", "s"], **side)


c = case("D01", "T: 1+1 main, 1+1 side at 90")
tee(c, P11, R11)
c = case("D02", "T: 2+2 main, 1+1 side at 90")
tee(c, P22, R11)
c = case("D06", "D02 with the main road split at the junction")
tee(c, P22, R11, split=True)
c = case("D07", "T: 2+2 main, side road with no lane tags")
tee(c, P22, dict(highway="residential", name="Side St"))
c = case("D08", "T: 2+2 main, side oneway 1 lane leaving")
tee(c, P22, dict(R11, oneway="yes", lanes=1))
c = case("D09", "T: 2+2 main, side oneway 2 lanes in (left|right)")
tee(c, P22, dict(R11, oneway="yes", lanes=2, turn__lanes="left|right"), side_in=True)
c = case("D10", "T: west approach 3 fwd (left|through|through) / 2 bwd, split")
c.n("c", 0, 0)
c.arm("w", 180)
c.arm("e", 0)
c.arm("n", 90)
c.way(["w", "c"], highway="primary", lanes=5, lanes__forward=3, lanes__backward=2,
      turn__lanes__forward="left|through|through", name="Main St")
c.way(["c", "e"], **P22)
c.way(["c", "n"], **R11)
c = case("D11", "T at a node where the main road bends 30")
tee(c, P22, R11, main_bend=30)
c = case("D12", "T: 2+2 side road ending at a 1+1 main road")
tee(c, P11, dict(P22, name="Side St"))
c = case("D13", "T: oneway 2-lane main, 1+1 side")
tee(c, OW2, R11)

# ---------------------------------------------------------------- E: crossings


def cross(c, a, b, angle=90, split=False, b_tags_in=None):
    """Road `a` west to east and road `b` crossing it at `angle` degrees,
    both through the centre node."""
    c.n("c", 0, 0)
    c.arm("w", 180)
    c.arm("e", 0)
    c.arm("s", angle + 180)
    c.arm("n", angle)
    if split:
        c.way(["w", "c"], **a)
        c.way(["c", "e"], **a)
        c.way(["s", "c"], **b)
        c.way(["c", "n"], **b)
    else:
        c.way(["w", "c", "e"], **a)
        c.way(["s", "c", "n"], **b)


c = case("E01", "1+1 x 1+1 at 90")
cross(c, P11, R11)
c = case("E02", "2+2 x 1+1 at 90")
cross(c, P22, R11)
c = case("E03", "2+2 x 2+2 at 90")
cross(c, P22, dict(P22, name="Cross St"))
c = case("E06", "2+2 x 1+1, all four arms separate ways")
cross(c, P22, R11, split=True)


def approaches(c, toward_centre, angle=90, cross_tags=None):
    """Four arms ending at the centre, each with 3 lanes in (left|through|
    through;right) and 2 out. `toward_centre` sets the node order."""
    c.n("c", 0, 0)
    for k, deg in enumerate([180, 0, angle + 180, angle]):
        name = f"a{k}"
        c.arm(name, deg)
        tags = dict(highway="primary", lanes=5, name="Main St" if k < 2 else "Cross St")
        inbound, outbound = ("forward", "backward") if toward_centre else ("backward", "forward")
        tags[f"lanes:{inbound}"] = 3
        tags[f"lanes:{outbound}"] = 2
        tags[f"turn:lanes:{inbound}"] = "left|through|through;right"
        nodes = [name, "c"] if toward_centre else ["c", name]
        c.ways.append((nodes, {k2: str(v) for k2, v in tags.items()}))


c = case("E07", "4 approaches: 3 in (left|through|through;right) / 2 out, ways toward centre")
approaches(c, True)
c = case("E08", "E07 with every way drawn away from the centre")
approaches(c, False)
c = case("E09", "E07 at 70 degrees")
approaches(c, True, angle=70)
c = case("E10", "oneway 3 x oneway 2 (one-way grid)")
cross(c, dict(highway="secondary", oneway="yes", lanes=3, name="1st Ave"),
      dict(highway="secondary", oneway="yes", lanes=2, name="Oak St"))
c = case("E11", "oneway 2 x residential with no lane tags")
cross(c, OW2, dict(highway="residential", name="Side St"))
c = case("E12", "5-way junction, 1+1 and 2+2 arms")
c.n("c", 0, 0)
for k, deg in enumerate([180, 0, 90, -60, -120]):
    c.arm(f"a{k}", deg)
c.way(["a0", "c", "a1"], **P22)
c.way(["c", "a2"], **R11)
c.way(["a3", "c"], **dict(R11, name="Elm St"))
c.way(["c", "a4"], **dict(R11, name="Ash St"))
c = case("E13", "offset T's: side roads 15 m apart on opposite sides")
c.arm("w", 180)
c.arm("e", 0)
c.n("j1", -7.5, 0)
c.n("j2", 7.5, 0)
c.n("s", -7.5, -ARM)
c.n("n", 7.5, ARM)
c.way(["w", "j1", "j2", "e"], **P22)
c.way(["j1", "s"], **R11)
c.way(["j2", "n"], **dict(R11, name="Elm St"))

# ---------------------------------------------------------------- F: divided roads and ramps
MW3 = dict(highway="motorway", lanes=3, name="I-1")
LINK1 = dict(highway="motorway_link", oneway="yes", lanes=1)


def diverge(c, main, link, angle, split=False, merge=False, main_after=None):
    """Motorway west to east; a link leaving (or, with `merge`, joining) at
    `angle` degrees to the south of it at node d."""
    c.n("d", -20, 0)
    c.arm("w", 180)
    c.arm("e", 0)
    x, y = pol(-angle, 100)
    if merge:
        c.n("l", -20 - x, y)
    else:
        c.n("l", -20 + x, y)
    if split or main_after:
        c.way(["w", "d"], **main)
        c.way(["d", "e"], **(main_after or main))
    else:
        c.way(["w", "d", "e"], **main)
    c.way(["l", "d"] if merge else ["d", "l"], **link)


c = case("F01", "motorway 3 with a 1-lane exit at 15")
diverge(c, MW3, LINK1, 15)
c = case("F02", "F01 with the motorway split at the exit node")
diverge(c, MW3, LINK1, 15, split=True)
c = case("F03", "2-lane exit at 30")
diverge(c, MW3, dict(LINK1, lanes=2), 30)
c = case("F04", "1-lane on-ramp merging at 15")
diverge(c, MW3, LINK1, 15, merge=True)
c = case("F05", "lane drop at exit: 4 lanes -> 3 + 1-lane exit")
diverge(c, dict(MW3, lanes=4, turn__lanes="through|through|through|through;slight_right"),
        LINK1, 15, main_after=MW3)
c = case("F06", "dual carriageway (2+2, 18 m apart) crossed by a 1+1 road")
c.n("wb0", ARM, 9)
c.n("wb1", 0, 9)
c.n("wb2", -ARM, 9)
c.n("eb0", -ARM, -9)
c.n("eb1", 0, -9)
c.n("eb2", ARM, -9)
c.n("s", 0, -ARM)
c.n("n", 0, ARM)
c.way(["eb0", "eb1", "eb2"], **OW2)
c.way(["wb0", "wb1", "wb2"], **OW2)
c.way(["s", "eb1", "wb1", "n"], **R11)
c = case("F07", "2+2 two-way splits into a dual carriageway")
c.arm("w", 180)
c.n("m", -30, 0)
c.n("e1", 10, -9)
c.n("e2", ARM, -9)
c.n("w1", ARM, 9)
c.n("w2", 10, 9)
c.way(["w", "m"], **P22)
c.way(["m", "e1", "e2"], **OW2)
c.way(["w1", "w2", "m"], **OW2)
c = case("F08", "two oneway 2-lane roads merging into one 3-lane oneway")
c.n("m", 0, 0)
c.arm("a", 165)
c.arm("b", 195)
c.arm("e", 0)
c.way(["a", "m"], **OW2)
c.way(["b", "m"], **dict(OW2, name="Other Rd"))
c.way(["m", "e"], **dict(OW2, lanes=3))

# ---------------------------------------------------------------- G: other
c = case("G01", "1+1 residential ending in a turning circle")
c.arm("w", 180)
c.n("t", 40, 0, highway="turning_circle")
c.way(["w", "t"], **R11)
c = case("G02", "two junctions 6 m apart (short segment)")
c.arm("w", 180)
c.arm("e", 0)
c.n("j1", -3, 0)
c.n("j2", 3, 0)
c.n("s", -3, -ARM)
c.n("n", 3, ARM)
c.way(["w", "j1", "j2", "e"], **P22)
c.way(["j1", "s"], **R11)
c.way(["n", "j2"], **dict(R11, name="Elm St"))
c = case("G03", "2-lane roundabout, radius 25 m, four 1+1 arms")
ring = arc(c, "r", 0, 0, 25, 0, 360, 16)[:-1]
c.way(ring + [ring[0]], highway="primary", junction="roundabout", lanes=2)
for k, idx in enumerate([0, 4, 8, 12]):
    deg = idx * 360 / 16
    x, y = pol(deg, 25 + 70)
    c.n(f"x{k}", x, y)
    c.way([ring[idx], f"x{k}"], **dict(R11, name=f"Arm {k}"))
c = case("G04", "T with vertices 2 m apart near the junction")
c.n("c", 0, 0)
names = []
for k in range(-6, 7):
    if k == 0:
        names.append("c")
    else:
        names.append(c.n(f"v{k}", 2.0 * k, 0))
c.arm("w", 180)
c.arm("e", 0)
c.arm("s", -90)
c.way(["w"] + names + ["e"], **P22)
c.way(["c", "s"], **R11)
c = case("G05", "2+2 dead end, no turning circle")
c.arm("w", 180)
c.n("t", 40, 0)
c.way(["w", "t"], **P22)
c = case("G06", "2+2 meeting a service road (never drawn with lanes)")
tee(c, P22, dict(highway="service", name="Driveway"))
c = case("G07", "residential 1+1 meeting a 2+2 at a node the 1+1 passes through")
c.n("c", 0, 0)
c.arm("w", 180)
c.arm("s", -90)
c.arm("n", 90)
c.way(["w", "c"], **P22)
c.way(["s", "c", "n"], **R11)


# ---------------------------------------------------------------- M: special lanes
# Bike, bus, HOV and parking lanes, tagged the ways mappers tag them, on
# straight roads and then meeting a lane-count change and junctions. Each
# title says what should be drawn; several aren't drawn yet.
S11 = dict(highway="secondary", lanes=2, name="Main St")
S22 = dict(highway="secondary", lanes=4, name="Main St")
c = case("M01", "cycleway:right=lane on 1+1: bike lane at the right edge")
horizontal(c, dict(S11, cycleway__right="lane"))
c = case("M02", "cycleway:both=lane on 2+2: bike lane at both edges")
horizontal(c, dict(S22, cycleway__both="lane"))
c = case("M03", "cycleway:right=track on 1+1: separated track beside the road")
horizontal(c, dict(S11, cycleway__right="track"))
c = case("M04", "oneway 2, oneway:bicycle=no, cycleway:left=lane: contraflow bike lane on the left")
horizontal(c, dict(highway="secondary", oneway="yes", lanes=2, oneway__bicycle="no",
                   cycleway__left="lane", name="Main St"))
c = case("M05", "parking:both=lane on 1+1: parking strip at both edges")
horizontal(c, dict(S11, parking__both="lane", parking__both__orientation="parallel"))
c = case("M06", "parking:right=lane outside cycleway:right=lane: parking, then bike lane, then traffic")
horizontal(c, dict(S11, parking__right="lane", parking__right__orientation="parallel",
                   cycleway__right="lane"))
c = case("M07", "parking:right=lane, diagonal: wider parking strip at the right")
horizontal(c, dict(S11, parking__right="lane", parking__right__orientation="diagonal"))
c = case("M08", "psv:lanes:forward=|designated on 2+2: bus lane at the right (red)")
horizontal(c, dict(S22, lanes__forward=2, lanes__backward=2, psv__lanes__forward="|designated"))
c = case("M09", "bus:lanes=designated|||designated on 2+2: bus lanes at both edges (red)")
horizontal(c, dict(S22, bus__lanes="designated|||designated"))
c = case("M10", "hov:lanes:forward=designated| on 2+2: HOV lane on the left (ochre)")
horizontal(c, dict(S22, lanes__forward=2, lanes__backward=2, hov__lanes__forward="designated|"))
c = case("M11", "vehicle:lanes:forward=yes|no, no designation: lane closed to cars")
horizontal(c, dict(S11, lanes__forward=1, lanes__backward=1,
                   vehicle__lanes__forward="yes|no"))
c = case("M12", "1+1 -> bus lane added at a taper (psv:lanes:forward=|designated)")
chain(c, [(90, S11), (90, dict(S11, lanes=3, lanes__forward=2, lanes__backward=1,
                                psv__lanes__forward="|designated"))])
c = case("M13", "cycleway:right=lane 1+1 -> 2+2 with the bike lane carrying on")
chain(c, [(90, dict(S11, cycleway__right="lane")), (90, dict(S22, cycleway__right="lane"))])
c = case("M14", "bike lane (bicycle:lanes) on both roads through a crossing")
BIKE11 = dict(S11, lanes__forward=1, lanes__backward=1,
              vehicle__lanes__forward="yes|no", bicycle__lanes__forward="yes|designated",
              vehicle__lanes__backward="yes|no", bicycle__lanes__backward="yes|designated")
cross(c, BIKE11, dict(BIKE11, name="Cross St"))
c = case("M15", "cycleway:both=lane main road, side road joins (T): bike lanes stop for the side road")
tee(c, dict(S11, cycleway__both="lane"), R11)
c = case("M16", "bus lane on the west approach to a crossing, 1+1 cross street")
c.n("c", 0, 0)
c.arm("w", 180)
c.arm("e", 0)
c.arm("s", -90)
c.arm("n", 90)
c.way(["w", "c"], **dict(S22, lanes__forward=2, lanes__backward=2,
                         psv__lanes__forward="|designated"))
c.way(["c", "e"], **S22)
c.way(["s", "c", "n"], **dict(R11, name="Cross St"))
c = case("M17", "parking:both=lane main road, side road joins (T): parking stops at the junction")
tee(c, dict(S11, parking__both="lane", parking__both__orientation="parallel"), R11)
c = case("M18", "bike lane on a 90 degree bend (cycleway:right=lane)")
c.n("m", 0, 0)
c.arm("a", 180)
c.arm("b", -90)
c.way(["a", "m", "b"], **dict(S11, cycleway__right="lane"))


# ---------------------------------------------------------------- N: real places
# Layouts copied from OSM (positions in metres from one node, tags trimmed to
# what lane drawing reads), for problems the synthetic rows didn't catch.


def real(c, nodes, ways):
    """`nodes`: name -> (x, y); `ways`: (node names, tags)."""
    for name, (x, y) in nodes.items():
        c.n(name, x, y)
    for names, tags in ways:
        c.way(names, **tags)


c = case("N01", "Minneapolis SE 29th Ave: one-way pair merging 8 m past a diagonal crossing")
# Nodes 1321098519 (A, the merge), 33378891 (B) and 1693524878 (C), with the
# University of Minnesota Transitway crossing at B and C.
real(c, {
    "A": (0.0, 0.0), "B": (8.9, -13.3), "C": (-1.6, -8.0),
    "nb0": (17.3, -100.6), "nb1": (16.8, -49.5), "nb2": (15.4, -34.8), "nb3": (13.2, -20.8),
    "sb0": (-1.4, -20.6), "sb1": (-0.7, -37.3), "sb2": (-0.8, -66.7), "sb3": (-0.8, -90.7),
    "n0": (-1.3, 7.2), "n1": (-1.6, 27.5), "n2": (-2.2, 74.1), "n3": (-2.1, 103.5),
    "t0": (100.0, -63.7), "t1": (77.1, -51.4), "t2": (15.2, -16.9), "t3": (-43.2, 15.5),
    "t4": (-100.0, 47.6),
}, [
    # Way 660413033, northbound.
    (["nb0", "nb1", "nb2", "nb3", "B", "A"],
     dict(highway="service", lanes=1, oneway="yes", name="Southeast 29th Avenue")),
    # Way 157118582, southbound.
    (["A", "C", "sb0", "sb1", "sb2", "sb3"],
     dict(highway="service", lanes=1, oneway="yes", name="Southeast 29th Avenue")),
    # Way 174402354, two-way north of the merge.
    (["A", "n0", "n1", "n2", "n3"], dict(highway="service", lanes=2, oneway="no")),
    # Way 1303770173, the Transitway.
    (["t0", "t1", "t2", "B", "C", "t3", "t4"],
     dict(highway="service", lanes=2, name="University of Minnesota Transitway")),
])

c = case("N02", "Minneapolis SE Oak St: 2+2 -> 2+2 with left;through|right, centre line stays put")
# Ways 6020162 then 1528702963: the right-turn lane is one of the two
# forward lanes, not a bay.
chain(c, [(90, dict(highway="tertiary", lanes=4, oneway="no", name="Southeast Oak Street")),
          (90, dict(highway="tertiary", lanes=4, lanes__forward=2, lanes__backward=2, oneway="no",
                    turn__lanes__forward="left;through|right", name="Southeast Oak Street"))])


# ---------------------------------------------------------------- P: people on foot and bike
# Sidewalks tagged on roads, separately mapped footways and paths, and
# crossings (map_paths.rs). Each title says what should be drawn.
SW = dict(highway="footway", footway="sidewalk")
XING = {"highway": "crossing"}


def crossing_pair(c, road, half_m, marks=None, node_tags=None, xing_way=None):
    """`road` west to east through a crossing node at the centre, separately
    mapped sidewalks `half_m` either side, and a crossing way between them
    through the node. `marks` goes on the way as `crossing:markings`;
    `node_tags` (default: highway=crossing) on the node."""
    c.n("x", 0, 0, **(node_tags if node_tags is not None else XING))
    c.arm("w", 180)
    c.arm("e", 0)
    c.way(["w", "x", "e"], **dict(road, sidewalk="separate"))
    c.n("nw", -ARM, half_m)
    c.n("nx", 0, half_m)
    c.n("ne", ARM, half_m)
    c.n("sw", -ARM, -half_m)
    c.n("sx", 0, -half_m)
    c.n("se", ARM, -half_m)
    c.way(["nw", "nx", "ne"], **SW)
    c.way(["sw", "sx", "se"], **SW)
    tags = dict(highway="footway", footway="crossing") if xing_way is None else xing_way
    if marks:
        tags["crossing:markings"] = marks
    c.way(["sx", "x", "nx"], **tags)


c = case("P01", "sidewalk=both on a 1+1 residential: grey strips either side")
horizontal(c, dict(R11, sidewalk="both"))
c = case("P02", "2+2 with sidewalk:right=yes, sidewalk:right:width=4: a wide strip on the south side only")
horizontal(c, dict(P22, sidewalk__right="yes", sidewalk__right__width=4))
c = case("P03", "sidewalk=both on a 90 degree bend: strips follow the curve")
c.n("m", 0, 0)
c.arm("a", 180)
c.arm("b", -90)
c.way(["a", "m", "b"], **dict(R11, sidewalk="both"))
c = case("P04", "T: both roads sidewalk=both, rounded corners cut the sidewalk")
tee(c, dict(P11, sidewalk="both"), dict(R11, sidewalk="both"))
c = case("P05", "crossroads: 2+2 and 1+1, both sidewalk=both")
cross(c, dict(P22, sidewalk="both"), dict(R11, name="Cross St", sidewalk="both"))
c = case("P06", "separate sidewalks and a zebra crossing way (crossing:markings=zebra)")
crossing_pair(c, P22, 7.5, marks="zebra")
c = case("P07", "crossing way with crossing:markings=lines: two edge lines")
crossing_pair(c, P22, 7.5, marks="lines")
c = case("P08", "crossing way with crossing:markings=ladder: edge lines and bars")
crossing_pair(c, P22, 7.5, marks="ladder")
c = case("P09", "crossing=traffic_signals on the node only: lines")
crossing_pair(c, P11, 4.5, node_tags={"highway": "crossing", "crossing": "traffic_signals"})
c = case("P10", "crossing=unmarked: sidewalks and the crossing's ends, nothing on the road")
crossing_pair(c, P11, 4.5, node_tags={"highway": "crossing", "crossing": "unmarked"})
c = case("P11", "crossing:markings=surface: a coloured crosswalk")
crossing_pair(c, P11, 4.5, marks="surface")
c = case("P12", "crossing node on a 2+2 road with no footway: zebra across the road")
c.n("x", 0, 0, **{"highway": "crossing", "crossing:markings": "zebra"})
c.arm("w", 180)
c.arm("e", 0)
c.way(["w", "x", "e"], **P22)
c = case("P13", "plain footway (no crossing tag) through a crossing node: zebra on the road only")
crossing_pair(c, P11, 4.5, xing_way=dict(highway="footway"))
c = case("P14", "cycleway crossing (cycleway=crossing, crossing:markings=dashes): dashed edges")
crossing_pair(c, P11, 5.0, marks="dashes",
              xing_way=dict(highway="cycleway", cycleway="crossing"))
c = case("P15", "footway crossing a highway=service road (no lanes drawn): marked along the whole way")
c.n("x", 0, 0, **XING)
c.arm("w", 180)
c.arm("e", 0)
c.way(["w", "x", "e"], highway="service")
c.n("s", 0, -6)
c.n("n", 0, 6)
c.way(["s", "x", "n"], highway="footway", footway="crossing", **{"crossing:markings": "zebra"})
c = case("P16", "path network: footway, asphalt path, unpaved path, cycleway, steps, 6 m pedestrian street")
c.n("c", 0, 0)
c.arm("w", 180)
c.arm("e", 0)
c.arm("n", 90)
c.arm("s", -90)
c.n("ne", 40, 60)
c.way(["w", "c"], highway="pedestrian", width=6)
c.way(["c", "e"], highway="footway")
c.way(["c", "n"], highway="path", surface="asphalt")
c.way(["c", "s"], highway="cycleway")
c.n("b", 40, 0)
c.way(["b", "ne"], highway="steps")
c.n("t0", -40, 0)
c.n("t1", -60, 50)
c.n("t2", -20, 80)
c.way(["t0", "t1", "t2"], highway="path", surface="dirt")
c = case("P17", "footbridge (bridge=yes) over a 2+2 road: drawn over the asphalt")
c.n("c", 0, 0)
c.arm("w", 180)
c.arm("e", 0)
c.way(["w", "c", "e"], **P22)
c.n("s", 0, -ARM)
c.n("bs", 0, -12)
c.n("bn", 0, 12)
c.n("n", 0, ARM)
c.way(["s", "bs"], highway="footway")
c.way(["bs", "bn"], highway="footway", bridge="yes", layer=1, width=3)
c.way(["bn", "n"], highway="footway")
c = case("P18", "corner: separate sidewalks round a T, crossings over both roads")
# Main road (1+1, 3 m half width) west to east, side road south. Sidewalks
# 4.5 m off each centre line, crossings 12 m back from the junction.
c.n("c", 0, 0)
c.arm("w", 180)
c.arm("e", 0)
c.arm("s", -90)
c.n("xm", -12, 0, **XING)
c.n("xs", 0, -12, **XING)
c.way(["w", "xm", "c", "e"], **dict(P11, sidewalk="separate"))
c.way(["c", "xs", "s"], **dict(R11, sidewalk="separate"))
c.n("n0", -ARM, 4.5)
c.n("n1", -12, 4.5)
c.n("n2", ARM, 4.5)
c.way(["n0", "n1", "n2"], **SW)
c.n("a0", -ARM, -4.5)
c.n("a1", -12, -4.5)
c.n("a2", -7, -4.5)
c.n("a3", -4.5, -7)
c.n("a4", -4.5, -12)
c.n("a5", -4.5, -ARM)
c.way(["a0", "a1", "a2", "a3", "a4", "a5"], **SW)
c.n("b0", ARM, -4.5)
c.n("b1", 7, -4.5)
c.n("b2", 4.5, -7)
c.n("b3", 4.5, -12)
c.n("b4", 4.5, -ARM)
c.way(["b0", "b1", "b2", "b3", "b4"], **SW)
c.way(["a1", "xm", "n1"], highway="footway", footway="crossing", **{"crossing:markings": "zebra"})
c.way(["a4", "xs", "b3"], highway="footway", footway="crossing", **{"crossing:markings": "zebra"})


# ---------------------------------------------------------------- J, K, L: junction grid
# What matters most at a junction is how many legs meet and the angles
# between them. Each case is the list of angles between consecutive legs,
# counter-clockwise from the first leg (west); they add up to 360. Every leg
# is its own way, drawn from the centre outward, alternating 2+2 and 1+1, so
# each grid has corners between wide and narrow roads.
JUNCTIONS = {
    "J": [  # 3 legs
        [180, 90, 90],  # T
        [180, 120, 60],
        [180, 150, 30],
        [120, 120, 120],  # Y
        [150, 150, 60],
        [165, 165, 30],  # narrow fork
        [100, 130, 130],
    ],
    "K": [  # 4 legs
        [90, 90, 90, 90],
        [120, 60, 120, 60],
        [150, 30, 150, 30],
        [135, 45, 90, 90],
        [120, 120, 60, 60],
        [150, 90, 90, 30],
    ],
    "L": [  # 5 and 6 legs
        [72, 72, 72, 72, 72],
        [90, 90, 60, 60, 60],
        [180, 45, 45, 45, 45],
        [60, 60, 60, 60, 60, 60],
        [90, 90, 45, 45, 45, 45],
    ],
}
for row, sets in JUNCTIONS.items():
    for gaps in sets:
        assert sum(gaps) == 360, gaps
        c = case(row, f"{len(gaps)} legs, angles {'/'.join(map(str, gaps))}")
        c.n("c", 0, 0)
        bearing = 180.0
        for k, gap in enumerate(gaps):
            c.arm(f"l{k}", bearing)
            c.way(["c", f"l{k}"], **dict(P22 if k % 2 == 0 else P11, name=f"Leg {k}"))
            bearing += gap


# ---------------------------------------------------------------- output


def main():
    rows = {}
    for c in CASES:
        rows.setdefault(c.id[0], []).append(c)
    next_id = 1
    node_xml, way_xml, script = [], [], []
    for r, letter in enumerate(sorted(rows)):
        for col, c in enumerate(rows[letter]):
            cx, cy = col * CELL, -r * CELL
            lat = lambda y: LAT0 + (cy + y) / M_PER_DEG_LAT  # noqa: E731
            lon = lambda x: LON0 + (cx + x) / M_PER_DEG_LON  # noqa: E731
            ids = {}
            for name, (x, y, tags) in c.nodes.items():
                ids[name] = next_id
                tag_xml = "".join(f'<tag k="{k}" v="{v}"/>' for k, v in tags.items())
                node_xml.append(
                    f'  <node id="{next_id}" version="1" lat="{lat(y):.7f}" '
                    f'lon="{lon(x):.7f}">{tag_xml}</node>'
                )
                next_id += 1
            label = (
                f'  <node id="{next_id}" version="1" lat="{lat(CELL / 2 - 12):.7f}" '
                f'lon="{lon(0):.7f}"><tag k="fixture:case" v="{c.id}"/>'
                f'<tag k="fixture:centre" v="{lat(0):.7f},{lon(0):.7f}"/>'
                f'<tag k="fixture:title" v={quoteattr(c.title)}/>'
                f'<tag k="name" v={quoteattr(c.id + " " + c.title)}/>'
                f'<tag k="tourism" v="information"/></node>'
            )
            node_xml.append(label)
            next_id += 1
            for names, tags in c.ways:
                nds = "".join(f'<nd ref="{ids[n]}"/>' for n in names)
                tags = dict(tags, **{"fixture:case": c.id})
                tag_xml = "".join(f"<tag k={quoteattr(k)} v={quoteattr(v)}/>"
                                  for k, v in tags.items())
                way_xml.append(f'  <way id="{next_id}" version="1">{nds}{tag_xml}</way>')
                next_id += 1
            script.append(f"# {c.id} {c.title}")
            script.append(f"viewport {lat(0):.7f} {lon(0):.7f} 18.7")
            script.append("wait 300ms")
            script.append(f"capture target/lane-cases/{c.id}.png")
    with open(OSM_OUT, "w") as f:
        f.write('<?xml version="1.0" encoding="UTF-8"?>\n')
        f.write('<osm version="0.6" generator="scripts/make-lane-cases.py">\n')
        f.write("  <!-- Generated by scripts/make-lane-cases.py: edit that, not this. -->\n")
        f.write("\n".join(node_xml + way_xml))
        f.write("\n</osm>\n")
    with open(SCRIPT_OUT, "w") as f:
        f.write(
            "# Every lane-drawing test case, one screenshot each, in the real app.\n"
            "# Generated by scripts/make-lane-cases.py: edit that, not this. Run with:\n"
            "#   cargo run --release -- --script docs/screenshots/lane-cases.osmscript --offline \\\n"
            "#     --http-fixtures docs/screenshots/fixtures/offline/http-fixtures.json\n"
            "# Screenshots land in target/lane-cases/<case>.png. For the same cases\n"
            "# without the app, see `cargo run --example lane_gallery`.\n\n"
            "window 1200 900\n"
            "action SetLanesOnMap {\"on\":true}\n"
            "load_osm tests/fixtures/lane-cases.osm\n"
            "wait_idle\n\n"
        )
        f.write("\n".join(script) + "\n")
    print(f"{len(CASES)} cases -> {os.path.relpath(OSM_OUT, ROOT)}, "
          f"{os.path.relpath(SCRIPT_OUT, ROOT)}")


if __name__ == "__main__":
    main()
