# Lane drawing test cases

`tests/fixtures/lane-cases.osm` holds about 80 small, synthetic road layouts for checking how lanes are drawn on the map (Settings > Appearance > lanes on the map). Each case sits in its own 240 m square, one row per category:

| Row | What it covers |
|---|---|
| A | One straight road: lane counts, `lanes:forward/backward/both_ways`, oneways (`-1` too), `turn:lanes`, bus and bike lanes, node order |
| B | Bends and curves in one way, and across two ways (same and opposite node order) |
| C | Lane-count changes end to end: turn lanes added on either side, turn bays, lane drops, tag-less continuations, a change at a bend |
| D | T junctions by road type: split vs continuous main road, oneway and tag-less side roads, turn lanes on the approach, a bend at the junction |
| E | Crossings by road type: 2+2 and 1+1, all arms split, full approaches with turn lanes in both node orders, oneway grids, 5 arms, offset T's |
| F | Ramps and divided roads: exits and on-ramps, lane drops at an exit, dual carriageways crossed or splitting, two roads merging |
| G | Turning circles, junctions very close together, a roundabout, dense vertices, dead ends, service roads |
| M | Special lanes: bike lanes and tracks, contraflow, parking, bus, HOV and closed lanes, on straight roads and meeting tapers, bends and junctions. Each title says what should be drawn |
| P | People on foot and bike (`map_paths.rs`): `sidewalk=*` on roads, separately mapped sidewalks, footways, paths, cycleways, steps and a footbridge, and crossings by `crossing:markings` (zebra, lines, ladder, dashes, surface, unmarked), as ways and as bare nodes. Each title says what should be drawn |
| J | Junction grid, 3 legs: T's, Y's and forks at a range of angles |
| K | Junction grid, 4 legs: square, skewed and irregular crossings |
| L | Junction grid, 5 and 6 legs |

The junction grid (J, K, L) varies only what shapes a junction most: how many legs meet and the angles between them. Each case is a list of the angles between neighbouring legs, every leg its own way drawn from the centre, alternating 2+2 and 1+1. Rows D and E keep to right angles and vary the roads instead.

Every way is tagged `fixture:case=<id>`; a node at the top of each square names the case (it shows as a map label). Ids are numbered in order within each row when the file is generated, so they shift when a case is added or removed above them.

## Known gaps (row M)

Row M was added before the drawing supports most of it. As of this writing:

- Drawn: `psv:lanes` bus lanes (M08, M12, M16), lanes closed to cars (M11), and bike lanes tagged per lane with `vehicle:lanes=…|no` + `bicycle:lanes=…|designated` (M14).
- Not drawn at all: `cycleway:right/left/both=lane` and `=track` (M01–M03, M13, M15, M18), contraflow bike lanes (M04), and parking (`parking:*`, M05–M07, M17). The lane model reads contraflow and parking (`LaneConfig::contraflow`, `parking_left/right`), but `map_lanes` doesn't draw them. Nothing reads `cycleway:<side>` as a lane.
- Not read: `bus:lanes` (M09, and A08): the model's bus category reads only `psv:lanes`. `hov:lanes` (M10): only `vehicle:lanes=hov` is recognised.
- Drawn but rough: a bike lane is a full car-lane width (`LANE_WIDTH_M`, 3 m), and coloured lanes end square at rounded junction corners (M14) or on a slant at a junction (M16).

## Changing the cases

Edit `scripts/make-lane-cases.py` (cases are a few lines each, in local metres; a junction grid case is one line of angles in `JUNCTIONS`) and run it:

```bash
python3 scripts/make-lane-cases.py
```

It rewrites the `.osm` file and `docs/screenshots/lane-cases.osmscript`. Don't edit those by hand.

## Looking at them without the app

```bash
cargo run --release --example lane_gallery
open target/lane-gallery/index.html
```

This draws every case through the map's own lane code (`map_lanes::select_ways` and `paint_all_on`) onto SVG, with the OSM centre lines and nodes in magenta on top. To chase a problem, `--only K03 --only J` draws just those cases (on shared contact sheets), `--crop 140` zooms the contact sheets in on the junctions, and `--stages` fills the asphalt in a colour per paint stage (grey: the road itself, blue: lane-count taper, pink: junction fill, orange: junction patch, green: rounded corner, purple: turning circle), so you can see which piece draws what. `--ppm` sets the scale (default 4 px per metre, about zoom 19). It also writes `sheet-*.svg` contact sheets, nine cases each, cropped to the junctions.

`tests/lane_cases.rs` runs the same drawing at two zooms in `cargo test`, and fails if a case draws nothing, produces non-finite points, or puts geometry far from every road. Whether a case looks right is still for a person to judge.

## Looking at them in the app

```bash
cargo run --release -- --script docs/screenshots/lane-cases.osmscript --offline \
  --http-fixtures docs/screenshots/fixtures/offline/http-fixtures.json
```

The script turns lanes on for the run (`action SetLanesOnMap {"on":true}`, never saved), loads the fixture and saves one screenshot per case to `target/lane-cases/<id>.png`. Or open the `.osm` file yourself and pan around.
