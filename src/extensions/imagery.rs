//! A picture of the map's imagery for an extension (`request-ground-imagery`):
//! the tiles of the imagery layer on top that cover an area, fetched and
//! stitched into one RGBA picture.

use image::{imageops, RgbaImage};

use crate::coordinates::GeoBounds;
use crate::http::{HttpClient, HttpRequest};
use crate::imagery_offset::ImageryOffset;
use crate::tiles::{tiles_covering_geo, url_from_template, TileCoord};

use super::runtime::{Bounds, GroundImage};

const TILE_PX: u32 = 256;
/// Most tiles one picture is made of.
pub const MAX_TILES: usize = 100;
/// Deepest zoom asked for.
const MAX_ZOOM: u32 = 22;
/// Tiles fetched at the same time.
const PARALLEL: usize = 8;
const METRES_PER_DEGREE: f64 = 111_320.0;

/// Where the imagery comes from: the layer on top.
#[derive(Clone, Debug, PartialEq)]
pub struct TileSource {
    pub template: String,
    /// Deepest zoom the source has, when it says.
    pub max_zoom: Option<u32>,
    pub name: String,
    pub offset: ImageryOffset,
}

fn extents(tiles: &[TileCoord]) -> Option<(u32, u32, u32, u32)> {
    let first = tiles.first()?;
    let mut e = (first.x, first.y, first.x, first.y);
    for t in tiles {
        e = (e.0.min(t.x), e.1.min(t.y), e.2.max(t.x), e.3.max(t.y));
    }
    Some(e)
}

/// The tiles covering `area` at the deepest zoom (up to `max_zoom`) whose
/// block of tiles is at most `max_px` on a side and `MAX_TILES` in all.
pub fn plan(area: &GeoBounds, max_zoom: u32, max_px: u32) -> Vec<TileCoord> {
    let mut z = max_zoom.min(MAX_ZOOM);
    loop {
        let tiles = tiles_covering_geo(area, z);
        let fits = extents(&tiles).is_some_and(|(x0, y0, x1, y1)| {
            (x1 - x0 + 1) * TILE_PX <= max_px
                && (y1 - y0 + 1) * TILE_PX <= max_px
                && tiles.len() <= MAX_TILES
        });
        if fits || z == 0 {
            return tiles;
        }
        z -= 1;
    }
}

/// The tiles as one picture (top row north) and the box it covers; a tile
/// `image_of` has no picture for is left transparent. `None` when no tile
/// has a picture.
pub fn stitch(
    tiles: &[TileCoord],
    image_of: impl Fn(&TileCoord) -> Option<RgbaImage>,
) -> Option<(RgbaImage, GeoBounds)> {
    let (x0, y0, x1, y1) = extents(tiles)?;
    let (cols, rows) = (x1 - x0 + 1, y1 - y0 + 1);
    let mut mosaic = RgbaImage::new(cols * TILE_PX, rows * TILE_PX);
    let mut any = false;
    for t in tiles {
        let Some(img) = image_of(t) else { continue };
        let img = if img.dimensions() == (TILE_PX, TILE_PX) {
            img
        } else {
            imageops::resize(&img, TILE_PX, TILE_PX, imageops::FilterType::Triangle)
        };
        imageops::replace(
            &mut mosaic,
            &img,
            i64::from((t.x - x0) * TILE_PX),
            i64::from((t.y - y0) * TILE_PX),
        );
        any = true;
    }
    if !any {
        return None;
    }
    let nw = TileCoord::new(x0, y0, tiles[0].z).geo_bounds();
    let se = TileCoord::new(x1, y1, tiles[0].z).geo_bounds();
    Some((
        mosaic,
        GeoBounds::new(se.min_lat, nw.max_lat, nw.min_lon, se.max_lon),
    ))
}

/// Shift `b` by the imagery layer's offset (metres east and north).
fn shifted(b: &GeoBounds, offset: ImageryOffset) -> GeoBounds {
    let mid_lat = (b.min_lat + b.max_lat) / 2.0;
    let dlat = offset.north_m / METRES_PER_DEGREE;
    let dlon = offset.east_m / (METRES_PER_DEGREE * mid_lat.to_radians().cos().max(0.01));
    GeoBounds::new(
        b.min_lat + dlat,
        b.max_lat + dlat,
        b.min_lon + dlon,
        b.max_lon + dlon,
    )
}

fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    image::load_from_memory(bytes).ok().map(|i| i.to_rgba8())
}

/// Fetch the tiles of `source` that cover `area` and stitch them. Blocks on
/// the network: call off the UI thread. `None` when no tile could be had.
pub fn fetch(
    http: &dyn HttpClient,
    source: &TileSource,
    area: &Bounds,
    max_size: u32,
) -> Option<GroundImage> {
    let geo = GeoBounds::new(area.min_lat, area.max_lat, area.min_lon, area.max_lon);
    let tiles = plan(&geo, source.max_zoom.unwrap_or(MAX_ZOOM), max_size);
    let mut fetched: Vec<(TileCoord, RgbaImage)> = Vec::new();
    for batch in tiles.chunks(PARALLEL) {
        let done: Vec<Option<(TileCoord, RgbaImage)>> = std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .iter()
                .map(|t| {
                    scope.spawn(move || {
                        let url = url_from_template(&source.template, t);
                        let resp = http.request(HttpRequest::get(url)).ok()?;
                        Some((*t, decode(&resp.body)?))
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or(None))
                .collect()
        });
        fetched.extend(done.into_iter().flatten());
    }
    let (picture, bounds) = stitch(&tiles, |t| {
        fetched.iter().find(|(c, _)| c == t).map(|(_, i)| i.clone())
    })?;
    let bounds = shifted(&bounds, source.offset);
    Some(GroundImage {
        bounds: Bounds {
            min_lat: bounds.min_lat,
            min_lon: bounds.min_lon,
            max_lat: bounds.max_lat,
            max_lon: bounds.max_lon,
        },
        width: picture.width(),
        height: picture.height(),
        rgba: picture.into_raw(),
        source: source.name.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{HttpError, HttpResponse};

    fn area() -> GeoBounds {
        // About 150 m by 150 m in Manhattan.
        GeoBounds::new(40.7120, 40.7133, -74.0060, -74.0043)
    }

    #[test]
    fn the_deepest_zoom_that_fits_is_chosen() {
        let small = plan(&area(), 19, 1024);
        let z = small[0].z;
        let (x0, y0, x1, y1) = extents(&small).unwrap();
        assert!((x1 - x0 + 1) * 256 <= 1024 && (y1 - y0 + 1) * 256 <= 1024);
        assert!(z >= 17, "a block of a few tiles is deep enough: z{z}");
        // A tighter picture size goes up a zoom.
        let tiny = plan(&area(), 19, 512);
        assert!(tiny[0].z < z || z == 0);
        // A source with fewer zooms is not asked for deeper ones.
        assert!(plan(&area(), 15, 4096)[0].z <= 15);
    }

    fn solid(c: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(256, 256, image::Rgba(c))
    }

    #[test]
    fn tiles_are_placed_by_their_grid_position_and_gaps_stay_clear() {
        let tiles = vec![
            TileCoord::new(10, 20, 5),
            TileCoord::new(11, 20, 5),
            TileCoord::new(10, 21, 5),
            TileCoord::new(11, 21, 5),
        ];
        let (img, bounds) = stitch(&tiles, |t| match (t.x, t.y) {
            (10, 20) => Some(solid([255, 0, 0, 255])),
            (11, 21) => Some(solid([0, 0, 255, 255])),
            _ => None,
        })
        .unwrap();
        assert_eq!(img.dimensions(), (512, 512));
        assert_eq!(img.get_pixel(10, 10).0, [255, 0, 0, 255], "north-west");
        assert_eq!(img.get_pixel(500, 500).0, [0, 0, 255, 255], "south-east");
        assert_eq!(img.get_pixel(500, 10).0[3], 0, "a missing tile is clear");
        // The box spans the block's two corner tiles.
        let nw = tiles[0].geo_bounds();
        let se = tiles[3].geo_bounds();
        assert_eq!(bounds.max_lat, nw.max_lat);
        assert_eq!(bounds.min_lon, nw.min_lon);
        assert_eq!(bounds.min_lat, se.min_lat);
        assert_eq!(bounds.max_lon, se.max_lon);
        assert!(stitch(&tiles, |_| None).is_none());
    }

    #[test]
    fn the_layers_offset_moves_where_the_picture_lies() {
        let b = area();
        let moved = shifted(
            &b,
            ImageryOffset {
                east_m: 111.32,
                north_m: -55.66,
            },
        );
        assert!((moved.min_lat - (b.min_lat - 0.0005)).abs() < 1e-9);
        assert!(moved.min_lon > b.min_lon, "east");
        assert_eq!(shifted(&b, ImageryOffset::ZERO), b);
    }

    /// Answers every tile with a red picture, except those whose URL has
    /// "fail".
    struct Tiles;

    impl HttpClient for Tiles {
        fn request(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
            if req.url.contains("fail") {
                return Err(HttpError::Status {
                    status: 500,
                    body: Vec::new(),
                });
            }
            let mut png = Vec::new();
            image::DynamicImage::ImageRgba8(solid([200, 30, 30, 255]))
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            Ok(HttpResponse {
                status: 200,
                body: png,
            })
        }
    }

    fn source(template: &str) -> TileSource {
        TileSource {
            template: template.into(),
            max_zoom: Some(19),
            name: "Test imagery".into(),
            offset: ImageryOffset::ZERO,
        }
    }

    fn bounds() -> Bounds {
        let a = area();
        Bounds {
            min_lat: a.min_lat,
            min_lon: a.min_lon,
            max_lat: a.max_lat,
            max_lon: a.max_lon,
        }
    }

    #[test]
    fn it_fetches_the_tiles_and_gives_one_picture_covering_the_area() {
        let img = fetch(
            &Tiles,
            &source("https://t/{z}/{x}/{y}.png"),
            &bounds(),
            1024,
        )
        .unwrap();
        assert_eq!(img.source, "Test imagery");
        assert_eq!(img.rgba.len(), (img.width * img.height * 4) as usize);
        assert!(img.width <= 1024 && img.height <= 1024);
        // It covers the area asked for.
        assert!(img.bounds.min_lat <= bounds().min_lat && img.bounds.max_lat >= bounds().max_lat);
        assert!(img.bounds.min_lon <= bounds().min_lon && img.bounds.max_lon >= bounds().max_lon);
        assert_eq!(&img.rgba[..4], &[200, 30, 30, 255]);
        // A source that fails everywhere gives nothing.
        assert!(fetch(&Tiles, &source("https://fail/{z}/{x}/{y}"), &bounds(), 1024).is_none());
    }
}
