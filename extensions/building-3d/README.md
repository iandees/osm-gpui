# 3D Buildings

View and edit a building in 3D. Select a building (or one of its parts) in
the app and choose **Tools > 3D Building**: a pane opens above the map with
the building's parts extruded to their heights, roofs, the neighbouring
buildings greyed out, and the imagery under it.

It draws everything itself with a small software rasteriser and shows the
picture on an extension canvas, so the app carries no 3D renderer.

## Using it

- Drag empty space to orbit, right-drag (or Cmd/Alt-drag) to pan, scroll to
  zoom. Click a part to select it.
- **Drag a roof** to set `height` (Shift lifts the whole part); **drag the
  underside** of a raised part to set `min_height`. Heights snap to other
  parts and the ground, and `building:levels` follows.
- **Drag a wall** to push or pull it (Shift moves it). A wall of a free
  rectangle just moves; where corners are shared with other ways, relations
  or tags, the wall is pulled out on copies instead.
- The side-panel section *3D building tools* has **Draw part** (drag a
  rectangle on a roof or the ground), **Split** (two clicks across a roof cut
  a part in two) and **Stack** (click a wall to cut a part at that height).
  New parts join the building relation with role `part`.
- Every change is one undo step.

## How it is built

- `world`: the OSM data around the building (read through the host's data
  calls) as plain maps, and the scene built from it (`build_scene`).
- `model`, `tags`, `mesh`, `camera`, `edit`, `extrude`: the scene, Simple 3D
  Buildings tag parsing, meshing, the orbit camera and picking, and the edit
  maths (heights, splitting a footprint, extruding a wall).
- `plan`: edits that create or restructure parts, as lists of operations.
- `session`: one open view: camera, hover, tools and gestures. Pure: input
  events in, a picture and requests for the host out.
- `raster`: the software rasteriser (depth buffer, shading, edges, the
  textured ground with mip levels).
- `ext` (wasm only): the glue to the app's extension API.

Everything but `ext` builds and tests natively:

    cargo test
    cargo run --release --features bench --bin bench   # the benchmark
    cargo build --release --target wasm32-wasip2       # the extension (rustup's cargo)

## Speed

`bench [neighbours] [width] [height] [supersample]` (built with
`--features bench`) draws a synthetic dense
neighbourhood. Per frame at 800 x 600 in a release build, with the
neighbours' mesh built once:

| neighbours | triangles | native  | wasm (wasmtime) |
|-----------:|----------:|--------:|----------------:|
|      2,000 |    23,600 |  5.9 ms |          8.5 ms |
|     22,000 |   259,600 |  11.8 ms |         22.0 ms |

The view is drawn at the pane's logical size, which the pane stretches.
