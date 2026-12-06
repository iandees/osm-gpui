//! Editor Layer Index (ELI) support.
//!
//! Downloads, caches, and parses <https://osmlab.github.io/editor-layer-index/imagery.geojson>
//! into a list of `ImageryEntry` values that can be filtered by viewport
//! location for populating the Imagery menu. `tms` entries are kept, and so
//! are `wms` entries that offer Web Mercator (EPSG:3857 or an alias) in their
//! `available_projections`, the way iD picks them; their address becomes a tile
//! template (see [`wms`]). WMS entries without Web Mercator or with an address
//! that cannot become a template, WMS entries named like an entry of another
//! type, overlays, and Bing and other types are filtered out.

pub mod api_key;
pub mod bing;
pub mod esri;
pub mod wms;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::coordinates::{GeoBounds, LatLon};

const ELI_URL: &str = "https://osmlab.github.io/editor-layer-index/imagery.geojson";
const CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60); // 7 days
const MAX_MENU_ENTRIES: usize = 30;

/// Attribution text (and optional link) required to be displayed alongside
/// tiles from an imagery source, per the ELI schema's `properties.attribution`.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributionInfo {
    pub text: String,
    pub url: Option<String>,
}

/// A single imagery source from the Editor Layer Index.
#[derive(Debug, Clone)]
pub struct ImageryEntry {
    pub id: String,
    pub name: String,
    pub url_template: String,
    pub min_zoom: Option<u32>,
    pub max_zoom: Option<u32>,
    /// Global bounding box (axis-aligned) if the entry has a geometry.
    pub bbox: Option<GeoBounds>,
    /// Polygon rings for precise containment tests. Only the outer ring of
    /// each polygon is retained (holes are not honored).
    pub polygon: Option<Vec<Vec<LatLon>>>,
    pub best: bool,
    pub country_code: Option<String>,
    pub icon_url: Option<String>,
    /// Required source-credit text, if the ELI entry specifies one.
    pub attribution: Option<AttributionInfo>,
}

impl ImageryEntry {
    /// Does this entry's geometry cover the given point? An entry with no
    /// geometry is considered global and matches all points.
    pub fn covers(&self, at: LatLon) -> bool {
        let Some(bbox) = self.bbox else {
            return true;
        };
        if !bbox.contains(at) {
            return false;
        }
        // The bbox is only a first cut: any ring containing the point matches.
        if let Some(polygons) = &self.polygon {
            return polygons.iter().any(|ring| point_in_ring(at, ring));
        }
        true
    }
}

/// Imagery id the key server is asked for to unlock [`azure_maps_entry`].
pub const AZURE_MAPS_ID: &str = "azure-maps";

/// Microsoft's satellite/aerial imagery through the Azure Maps tile API, which
/// replaces the Bing Maps tiles ELI lists as type `bing` (and we skip). It is a
/// plain XYZ source, so it rides the same `{apikey}` mechanism as Mapbox: with
/// no key from the key server it is dropped from the menu.
pub fn azure_maps_entry() -> ImageryEntry {
    ImageryEntry {
        id: AZURE_MAPS_ID.to_string(),
        name: "Microsoft Azure Maps Imagery".to_string(),
        url_template: "https://atlas.microsoft.com/map/tile?api-version=2024-04-01\
            &tilesetId=microsoft.imagery&zoom={zoom}&x={x}&y={y}&subscription-key={apikey}"
            .to_string(),
        min_zoom: Some(1),
        max_zoom: Some(19),
        bbox: None,
        polygon: None,
        best: false,
        country_code: None,
        icon_url: None,
        attribution: Some(AttributionInfo {
            text: "Imagery © Microsoft".to_string(),
            url: Some("https://azure.microsoft.com/products/azure-maps".to_string()),
        }),
    }
}

/// Imagery id of OpenGeofiction's standard map, the default background there.
pub const OGF_CARTO_ID: &str = "ogf-carto";

/// OpenGeofiction's own maps of its fictional world (see
/// `settings_store::OGF_API_URL`). They are not in the Editor Layer Index, and
/// are of use only while OpenGeofiction is the server: its places are nowhere
/// on Earth's maps, nor Earth's on its. Its tile servers allow each address a
/// few thousand tiles per ten minutes, plenty for editing.
pub fn ogf_entries() -> Vec<ImageryEntry> {
    let entry = |id: &str, name: &str, url_template: &str| ImageryEntry {
        id: id.to_string(),
        name: name.to_string(),
        url_template: url_template.to_string(),
        min_zoom: Some(0),
        max_zoom: Some(19),
        bbox: None,
        polygon: None,
        best: false,
        country_code: None,
        icon_url: None,
        attribution: Some(AttributionInfo {
            text: "© OpenGeofiction contributors".to_string(),
            url: Some("https://opengeofiction.net/copyright".to_string()),
        }),
    };
    vec![
        entry(
            OGF_CARTO_ID,
            "OpenGeofiction Carto",
            "https://tile.opengeofiction.net/ogf-carto/{z}/{x}/{y}.png",
        ),
        entry(
            "ogf-topo",
            "OpenGeofiction Topo",
            "https://tile.opengeofiction.net/ttopo/{z}/{x}/{y}.png",
        ),
        entry(
            "ogf-cyclogf",
            "OpenGeofiction CyclOGF",
            "https://tiles06.opengeofiction.net/cyclogf/{z}/{x}/{y}.png",
        ),
    ]
}

/// Fetch the ELI GeoJSON (using an on-disk cache with a 7-day TTL).
/// On network failure, falls back to any existing cache file.
pub fn fetch_and_cache(client: &dyn crate::http::HttpClient) -> anyhow::Result<String> {
    let cache_path = cache_file_path();
    if let Some(body) = read_fresh_cache(&cache_path) {
        return Ok(body);
    }

    match download_with(client) {
        Ok(body) => {
            if let Some(parent) = cache_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            // Atomic: a kill mid-write to the real cache path would leave a
            // truncated file that still passes the age-based freshness check
            // on the next run and loads as corrupt or empty.
            if let Err(e) = write_cache_atomic(&cache_path, &body) {
                eprintln!("imagery: failed to write ELI cache: {}", e);
            }
            Ok(body)
        }
        Err(e) => {
            // Fallback: any existing cache, regardless of age.
            if let Ok(body) = fs::read_to_string(&cache_path) {
                eprintln!("imagery: ELI fetch failed ({}), using stale cache", e);
                Ok(body)
            } else {
                Err(e)
            }
        }
    }
}

/// Write `body` to `path` atomically (temp file, then rename); see `crate::persist::write_atomic`.
fn write_cache_atomic(path: &Path, body: &str) -> std::io::Result<()> {
    crate::persist::write_atomic(path, body.as_bytes(), crate::persist::WriteOpts::default())
}

fn cache_file_path() -> PathBuf {
    std::env::temp_dir()
        .join("osm-gpui-imagery-index")
        .join("imagery.geojson")
}

fn read_fresh_cache(path: &PathBuf) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let age = SystemTime::now().duration_since(mtime).ok()?;
    if age > CACHE_TTL {
        return None;
    }
    fs::read_to_string(path).ok()
}

/// `GET` the ELI GeoJSON, retrying a few times on transport errors and
/// `crate::is_retryable_status` codes.
fn download_with(client: &dyn crate::http::HttpClient) -> anyhow::Result<String> {
    let req = crate::http::HttpRequest::get(ELI_URL);
    let resp = crate::http::fetch_with_retries(client, &req, &crate::http::RetryPolicy::standard())
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    resp.into_string()
        .map_err(|e| anyhow::anyhow!(e.to_string()))
}

/// Parse the ELI GeoJSON body into a list of imagery entries: `tms` ones, and
/// `wms` ones this app can show. Entries with `overlay == true` are filtered
/// out, as is a `wms` entry with the name of an entry of another type (iD does
/// the same: the index lists some sources both ways).
pub fn parse(geojson_body: &str) -> Vec<ImageryEntry> {
    let root: serde_json::Value = match serde_json::from_str(geojson_body) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("imagery: failed to parse ELI GeoJSON: {}", e);
            return Vec::new();
        }
    };

    let Some(features) = root.get("features").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    let other_names: std::collections::HashSet<&str> = features
        .iter()
        .filter(|f| feature_type(f) != "wms")
        .filter_map(|f| f.get("properties")?.get("name")?.as_str())
        .collect();
    features
        .iter()
        .filter_map(|feature| {
            let entry = parse_feature(feature)?;
            let duplicate =
                feature_type(feature) == "wms" && other_names.contains(entry.name.as_str());
            (!duplicate).then_some(entry)
        })
        .collect()
}

/// The ELI `properties.type` of a feature, `""` if it has none.
fn feature_type(feature: &serde_json::Value) -> &str {
    feature
        .get("properties")
        .and_then(|p| p.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

fn parse_feature(feature: &serde_json::Value) -> Option<ImageryEntry> {
    let props = feature.get("properties")?;
    if props
        .get("overlay")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return None;
    }
    let url = props.get("url").and_then(|v| v.as_str())?;
    let url_template = match feature_type(feature) {
        "tms" => url.to_string(),
        "wms" => {
            let projections = props.get("available_projections")?.as_array()?;
            let projection =
                wms::web_mercator_projection(projections.iter().filter_map(|p| p.as_str()))?;
            wms::index_tile_template(url, projection).ok()?
        }
        _ => return None,
    };
    let name = props
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Unnamed imagery")
        .to_string();
    let id = props
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| name.clone());
    let min_zoom = props
        .get("min_zoom")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);
    let max_zoom = props
        .get("max_zoom")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);
    let best = props.get("best").and_then(|v| v.as_bool()).unwrap_or(false);
    let country_code = props
        .get("country_code")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let icon_url = props
        .get("icon")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let attribution = props.get("attribution").and_then(parse_attribution);

    let (bbox, polygon) = match feature.get("geometry") {
        Some(g) if !g.is_null() => parse_geometry(g),
        _ => (None, None),
    };

    Some(ImageryEntry {
        id,
        name,
        url_template,
        min_zoom,
        max_zoom,
        bbox,
        polygon,
        best,
        country_code,
        icon_url,
        attribution,
    })
}

/// Parse the ELI `properties.attribution` value: usually `{"text": ..., "url": ...}`, sometimes
/// a plain string. `None` if unusable, rather than failing the whole feature.
fn parse_attribution(value: &serde_json::Value) -> Option<AttributionInfo> {
    if let Some(text) = value.as_str() {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        return Some(AttributionInfo {
            text: text.to_string(),
            url: None,
        });
    }
    if let Some(obj) = value.as_object() {
        let text = obj
            .get("text")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        let url = obj
            .get("url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        return Some(AttributionInfo { text, url });
    }
    None
}

/// Polygon rings decoded from GeoJSON coordinates.
type GeoRings = Vec<Vec<LatLon>>;

fn parse_geometry(geom: &serde_json::Value) -> (Option<GeoBounds>, Option<GeoRings>) {
    let typ = geom.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let coords = match geom.get("coordinates") {
        Some(c) => c,
        None => return (None, None),
    };

    let rings: GeoRings = match typ {
        "Polygon" => {
            let Some(arr) = coords.as_array() else {
                return (None, None);
            };
            arr.iter().take(1).filter_map(parse_ring).collect()
        }
        "MultiPolygon" => {
            let Some(arr) = coords.as_array() else {
                return (None, None);
            };
            arr.iter()
                .filter_map(|poly| poly.as_array().and_then(|rings| rings.first()))
                .filter_map(parse_ring)
                .collect()
        }
        _ => return (None, None),
    };

    if rings.is_empty() {
        return (None, None);
    }

    let mut bounds = None;
    for &at in rings.iter().flatten() {
        GeoBounds::extend(&mut bounds, at);
    }
    let Some(bounds) = bounds else {
        return (None, None);
    };

    (Some(bounds), Some(rings))
}

/// A GeoJSON ring of `[lon, lat]` positions.
fn parse_ring(v: &serde_json::Value) -> Option<Vec<LatLon>> {
    let arr = v.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for pair in arr {
        let p = pair.as_array()?;
        let lon = p.first()?.as_f64()?;
        let lat = p.get(1)?.as_f64()?;
        out.push(LatLon::new(lat, lon));
    }
    if out.len() < 3 {
        return None;
    }
    Some(out)
}

/// Ray-casting point-in-polygon test.
fn point_in_ring(at: LatLon, ring: &[LatLon]) -> bool {
    let (x, y) = (at.lon, at.lat);
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = (ring[i].lon, ring[i].lat);
        let (xj, yj) = (ring[j].lon, ring[j].lat);
        let intersects =
            ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi + f64::EPSILON) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// The entries covering the viewport center, in display order (`best` first, then by name),
/// capped to keep the menu usable.
pub fn entries_for_viewport(all: &[ImageryEntry], center: LatLon) -> Vec<ImageryEntry> {
    let mut matched: Vec<ImageryEntry> = all.iter().filter(|e| e.covers(center)).cloned().collect();

    matched.sort_by(|a, b| {
        b.best
            .cmp(&a.best)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    matched.truncate(MAX_MENU_ENTRIES);
    matched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ogf_entries_are_global_credited_xyz_sources() {
        let entries = ogf_entries();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].id, OGF_CARTO_ID);
        for e in &entries {
            assert!(e.id.starts_with("ogf-"), "{}", e.id);
            assert!(e.covers(LatLon::new(-16.07, 126.33)));
            assert!(!api_key::needs_key(&e.url_template));
            assert!(e.attribution.is_some());
        }
        let url = crate::tiles::url_from_template(
            &entries[0].url_template,
            &crate::tiles::TileCoord { x: 53, y: 33, z: 6 },
        );
        assert_eq!(url, "https://tile.opengeofiction.net/ogf-carto/6/53/33.png");
    }

    #[test]
    fn azure_maps_entry_is_a_global_keyed_xyz_source() {
        let e = azure_maps_entry();
        assert!(api_key::needs_key(&e.url_template));
        assert!(e.covers(LatLon::new(41.88, -87.63)));
        assert!(e.covers(LatLon::new(-33.9, 151.2)));
        let url = crate::tiles::url_from_template(
            &e.url_template.replace(api_key::PLACEHOLDER, "K"),
            &crate::tiles::TileCoord {
                x: 8405,
                y: 12191,
                z: 15,
            },
        );
        assert_eq!(
            url,
            "https://atlas.microsoft.com/map/tile?api-version=2024-04-01\
             &tilesetId=microsoft.imagery&zoom=15&x=8405&y=12191&subscription-key=K"
        );
    }

    #[test]
    fn download_with_retries_then_succeeds() {
        use crate::http::fake::{ok, status_err, FakeClient};
        let client = FakeClient::new(vec![status_err(503, "busy"), ok(200, "geojson body")]);
        let body = download_with(&client).unwrap();
        assert_eq!(body, "geojson body");
        assert_eq!(client.request_count(), 2);
    }

    #[test]
    fn download_with_does_not_retry_non_retryable_status() {
        use crate::http::fake::{status_err, FakeClient};
        let client = FakeClient::new(vec![status_err(400, "bad request")]);
        let err = download_with(&client);
        assert!(err.is_err());
        assert_eq!(client.request_count(), 1);
    }

    #[test]
    fn write_cache_atomic_writes_full_content_and_no_tmp_left_behind() {
        let dir = std::env::temp_dir().join(format!(
            "osm-gpui-imagery-atomic-write-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("imagery.geojson");

        write_cache_atomic(&path, "hello world").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "hello world");
        assert!(!path.with_extension("tmp").exists());

        // Overwriting replaces the full contents, not a partial merge.
        write_cache_atomic(&path, "goodbye").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "goodbye");
        assert!(!path.with_extension("tmp").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    const SAMPLE_GEOJSON: &str = r#"{
        "type": "FeatureCollection",
        "features": [
            {
                "type": "Feature",
                "properties": {
                    "id": "global_tms",
                    "name": "Global TMS",
                    "type": "tms",
                    "url": "https://example.com/{z}/{x}/{y}.png",
                    "best": true
                },
                "geometry": null
            },
            {
                "type": "Feature",
                "properties": {
                    "id": "wms_filtered",
                    "name": "WMS Filtered",
                    "type": "wms",
                    "url": "https://example.com/wms",
                    "available_projections": ["EPSG:3857"]
                },
                "geometry": null
            },
            {
                "type": "Feature",
                "properties": {
                    "id": "wms_kept",
                    "name": "WMS Kept",
                    "type": "wms",
                    "url": "https://example.com/wms?SERVICE=WMS&REQUEST=GetMap&LAYERS=a&SRS={proj}&BBOX={bbox}&WIDTH={width}&HEIGHT={height}",
                    "available_projections": ["EPSG:4326", "EPSG:900913"]
                },
                "geometry": null
            },
            {
                "type": "Feature",
                "properties": {
                    "id": "wms_no_mercator",
                    "name": "WMS No Mercator",
                    "type": "wms",
                    "url": "https://example.com/wms?SRS={proj}&BBOX={bbox}&WIDTH={width}&HEIGHT={height}",
                    "available_projections": ["EPSG:4326", "EPSG:25832"]
                },
                "geometry": null
            },
            {
                "type": "Feature",
                "properties": {
                    "id": "wms_no_projections",
                    "name": "WMS No Projections",
                    "type": "wms",
                    "url": "https://example.com/wms?SRS={proj}&BBOX={bbox}&WIDTH={width}&HEIGHT={height}"
                },
                "geometry": null
            },
            {
                "type": "Feature",
                "properties": {
                    "id": "wms_unknown_placeholder",
                    "name": "WMS Unknown Placeholder",
                    "type": "wms",
                    "url": "https://example.com/wms?SRS={proj}&BBOX={bbox}&TIME={time}",
                    "available_projections": ["EPSG:3857"]
                },
                "geometry": null
            },
            {
                "type": "Feature",
                "properties": {
                    "id": "wms_twin_of_tms",
                    "name": "Global TMS",
                    "type": "wms",
                    "url": "https://example.com/wms?SRS={proj}&BBOX={bbox}&WIDTH={width}&HEIGHT={height}",
                    "available_projections": ["EPSG:3857"]
                },
                "geometry": null
            },
            {
                "type": "Feature",
                "properties": {
                    "id": "wms_overlay",
                    "name": "WMS Overlay",
                    "type": "wms",
                    "url": "https://example.com/wms?SRS={proj}&BBOX={bbox}&WIDTH={width}&HEIGHT={height}",
                    "available_projections": ["EPSG:3857"],
                    "overlay": true
                },
                "geometry": null
            },
            {
                "type": "Feature",
                "properties": {
                    "id": "overlay_filtered",
                    "name": "Overlay Filtered",
                    "type": "tms",
                    "url": "https://example.com/overlay/{z}/{x}/{y}.png",
                    "overlay": true
                },
                "geometry": null
            },
            {
                "type": "Feature",
                "properties": {
                    "id": "poly_entry",
                    "name": "Polygon Entry",
                    "type": "tms",
                    "url": "https://example.com/poly/{z}/{x}/{y}.png"
                },
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[
                        [-10.0, 40.0],
                        [10.0, 40.0],
                        [10.0, 50.0],
                        [-10.0, 50.0],
                        [-10.0, 40.0]
                    ]]
                }
            },
            {
                "type": "Feature",
                "properties": {
                    "id": "multi_entry",
                    "name": "Multipolygon Entry",
                    "type": "tms",
                    "url": "https://example.com/multi/{z}/{x}/{y}.png"
                },
                "geometry": {
                    "type": "MultiPolygon",
                    "coordinates": [
                        [[
                            [100.0, 0.0],
                            [101.0, 0.0],
                            [101.0, 1.0],
                            [100.0, 1.0],
                            [100.0, 0.0]
                        ]]
                    ]
                }
            }
        ]
    }"#;

    #[test]
    fn parses_sample_geojson() {
        let entries = parse(SAMPLE_GEOJSON);
        let ids: Vec<_> = entries.iter().map(|e| e.id.as_str()).collect();
        assert!(ids.contains(&"global_tms"));
        assert!(ids.contains(&"poly_entry"));
        assert!(ids.contains(&"multi_entry"));
        assert!(
            !ids.contains(&"wms_filtered"),
            "wms without {{bbox}} should be filtered out"
        );
        for dropped in [
            "wms_no_mercator",
            "wms_no_projections",
            "wms_unknown_placeholder",
            "wms_twin_of_tms",
            "wms_overlay",
        ] {
            assert!(!ids.contains(&dropped), "{dropped} should be filtered out");
        }
        assert!(
            !ids.contains(&"overlay_filtered"),
            "overlay should be filtered out"
        );
        let global = entries.iter().find(|e| e.id == "global_tms").unwrap();
        assert!(global.bbox.is_none());
        assert!(global.best);
        let poly = entries.iter().find(|e| e.id == "poly_entry").unwrap();
        let bbox = poly.bbox.expect("polygon should have bbox");
        assert!((bbox.min_lat - 40.0).abs() < 1e-9);
        assert!((bbox.max_lat - 50.0).abs() < 1e-9);
    }

    #[test]
    fn a_web_mercator_wms_entry_becomes_a_bbox_template() {
        let entries = parse(SAMPLE_GEOJSON);
        let wms = entries.iter().find(|e| e.id == "wms_kept").unwrap();
        assert_eq!(wms.name, "WMS Kept");
        // EPSG:4326 is listed first, but only Web Mercator is asked for.
        assert_eq!(
            wms.url_template,
            "https://example.com/wms?SERVICE=WMS&REQUEST=GetMap&LAYERS=a\
             &SRS=EPSG:900913&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256"
        );
        let url = crate::tiles::url_from_template(
            &wms.url_template,
            &crate::tiles::TileCoord::new(0, 0, 0),
        );
        assert!(url.contains("&BBOX=-20037508.340,-20037508.340,20037508.340,20037508.340&"));
    }

    #[test]
    fn a_wms_entry_keeps_its_api_key_placeholder_for_the_key_lookup() {
        let feature = serde_json::json!({
            "type": "Feature",
            "properties": {
                "id": "keyed_wms",
                "name": "Keyed WMS",
                "type": "wms",
                "url": "https://example.com/wms?key={apikey}&SRS={proj}&BBOX={bbox}",
                "available_projections": ["EPSG:3857"]
            },
            "geometry": null
        });
        let entry = parse_feature(&feature).expect("should parse");
        assert!(api_key::needs_key(&entry.url_template));
        assert!(entry.url_template.contains("SRS=EPSG:3857"));
    }

    #[test]
    fn bbox_contains_point() {
        let entries = parse(SAMPLE_GEOJSON);
        let poly = entries.iter().find(|e| e.id == "poly_entry").unwrap();
        assert!(poly.covers(LatLon::new(45.0, 0.0)));
        assert!(!poly.covers(LatLon::new(45.0, 50.0)));
        assert!(!poly.covers(LatLon::new(0.0, 0.0)));

        let global = entries.iter().find(|e| e.id == "global_tms").unwrap();
        assert!(global.covers(LatLon::new(0.0, 0.0)));
        assert!(global.covers(LatLon::new(-80.0, 179.0)));
    }

    #[test]
    fn attribution_string_form_parses() {
        let feature = serde_json::json!({
            "type": "Feature",
            "properties": {
                "id": "attr_string",
                "name": "Attr String",
                "type": "tms",
                "url": "https://example.com/{z}/{x}/{y}.png",
                "attribution": "© Example Contributors"
            },
            "geometry": null
        });
        let entry = parse_feature(&feature).expect("should parse");
        assert_eq!(
            entry.attribution,
            Some(AttributionInfo {
                text: "© Example Contributors".to_string(),
                url: None,
            })
        );
    }

    #[test]
    fn attribution_object_form_parses() {
        let feature = serde_json::json!({
            "type": "Feature",
            "properties": {
                "id": "attr_object",
                "name": "Attr Object",
                "type": "tms",
                "url": "https://example.com/{z}/{x}/{y}.png",
                "attribution": {
                    "text": "© Example Contributors",
                    "url": "https://example.com/copyright"
                }
            },
            "geometry": null
        });
        let entry = parse_feature(&feature).expect("should parse");
        assert_eq!(
            entry.attribution,
            Some(AttributionInfo {
                text: "© Example Contributors".to_string(),
                url: Some("https://example.com/copyright".to_string()),
            })
        );
    }

    #[test]
    fn attribution_absent_is_none() {
        let feature = serde_json::json!({
            "type": "Feature",
            "properties": {
                "id": "attr_absent",
                "name": "Attr Absent",
                "type": "tms",
                "url": "https://example.com/{z}/{x}/{y}.png"
            },
            "geometry": null
        });
        let entry = parse_feature(&feature).expect("should parse");
        assert_eq!(entry.attribution, None);
    }

    #[test]
    fn entries_for_viewport_sorts_best_first() {
        let entries = parse(SAMPLE_GEOJSON);
        // At (45, 0) both the global and the polygon entry should match.
        let shown = entries_for_viewport(&entries, LatLon::new(45.0, 0.0));
        assert!(shown.len() >= 2);
        assert!(shown[0].best, "best entries come first");
    }
}
