# building-3d (spike)

Question: can the 3D building viewer (PR #256) live in a wasm extension, with
the host offering only a generic "canvas" surface (RGBA frame in, pointer and
scroll events out) instead of owning a wgpu renderer?

This crate holds the PR's pure modules (`tags`, `model` types, `mesh`,
`camera`, `edit`, copied from `origin/building-3d` with tests and the
`OsmData` extraction dropped) plus `raster.rs`, a small CPU rasteriser
(depth buffer, Lambert shading, scanline spans, optional supersampling), and
`src/bin/bench.rs`, which renders a synthetic dense neighbourhood around a
two-part building.

## Run

    cargo build --release                      # native
    cargo build --release --target wasm32-wasip2   # use rustup's cargo/rustc
    bench [neighbours] [width] [height] [supersample]
    BENCH_PPM=out.ppm bench ...                # writes the frame

## Results (Apple Silicon, release, 800x600, wasmtime 51 for wasm)

Per frame, neighbours' mesh built once and reused:

| neighbours | triangles | supersample | native  | wasm (wasmtime) |
|-----------:|----------:|------------:|--------:|----------------:|
|      2,000 |    23,600 |          1x |  5.9 ms |          8.5 ms |
|      2,000 |    23,600 |          2x | 14.2 ms |         24.4 ms |
|     22,000 |   259,600 |          1x | 11.8 ms |         22.0 ms |
|     22,000 |   259,600 |          2x | 25.8 ms |         47.7 ms |

The editable building's own mesh costs ~0.01 ms per frame. The PR's GPU path
is ~3 ms per frame (2 ms render + readback, ~0.9 ms upload), so software
rendering is 3-15x slower, but typical scenes stay under 30 ms at 2x.

## Findings

- The naive bounding-box rasteriser was 15 ms native; scanline spans with
  incremental depth/colour cut it to 5.9 ms.
- Backface culling would roughly halve the work but the mesh's winding is not
  consistent between roofs and walls (the GPU pipeline never culled), so the
  mesh would need fixing first. Not done.
- Not yet done: frustum culling per solid, near-plane clipping (triangles
  with a vertex behind the camera are dropped whole), ground imagery,
  perspective-correct interpolation, picking via `PickIndex` (already pure and
  copied), the host canvas API and read/edit API.
