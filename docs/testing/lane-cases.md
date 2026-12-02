# Lane drawing test cases

`tests/fixtures/lane-cases.osm` holds about 80 small, synthetic road layouts for checking how lanes are drawn on the map (Settings > Appearance > lanes on the map). Each case sits in its own 240 m square, one row per category:

| Row | What it covers |
|---|---|
| A | One straight road: lane counts, `lanes:forward/backward/both_ways`, oneways (`-1` too), `turn:lanes`, bus and bike lanes, node order |
| B | Bends and curves in one way, and across two ways (same and opposite node order) |
| C | Lane-count changes end to end: turn lanes added on either side, turn bays, lane drops, tag-less continuations, a change at a bend |
| D | T junctions: angles from 30° to 150°, split vs continuous main road, oneway and tag-less side roads, turn lanes on the approach |
| E | Crossings: angles, 2+2 and 1+1, all arms split, full approaches with turn lanes in both node orders, oneway grids, 5 arms, offset T's |
| F | Ramps and divided roads: exits and on-ramps, lane drops at an exit, dual carriageways crossed or splitting, two roads merging |
| G | Turning circles, junctions very close together, a roundabout, dense vertices, dead ends, service roads |

Every way is tagged `fixture:case=<id>`; a node at the top of each square names the case (it shows as a map label).

## Changing the cases

Edit `scripts/make-lane-cases.py` (cases are a few lines each, in local metres) and run it:

```bash
python3 scripts/make-lane-cases.py
```

It rewrites the `.osm` file and `docs/screenshots/lane-cases.osmscript`. Don't edit those by hand.

## Looking at them without the app

```bash
cargo run --release --example lane_gallery -- --rotate 0 --rotate 135
open target/lane-gallery/index.html
```

This draws every case through the map's own lane code (`map_lanes::select_ways` and `paint_all_on`) onto SVG, with the OSM centre lines and nodes in magenta on top. `--rotate` draws each case turned as well, side by side: a case should look the same at any rotation. `--ppm` sets the scale (default 4 px per metre, about zoom 19). It also writes `sheet-*.svg` contact sheets, nine cases each, cropped to the junctions.

`tests/lane_cases.rs` runs the same drawing at two zooms and three rotations in `cargo test`, and fails if a case draws nothing, produces non-finite points, or puts geometry far from every road. Whether a case looks right is still for a person to judge.

## Looking at them in the app

```bash
cargo run --release -- --script docs/screenshots/lane-cases.osmscript --offline \
  --http-fixtures docs/screenshots/fixtures/offline/http-fixtures.json
```

The script turns lanes on for the run (`action SetLanesOnMap {"on":true}`, never saved), loads the fixture and saves one screenshot per case to `target/lane-cases/<id>.png`. Or open the `.osm` file yourself and pan around.
