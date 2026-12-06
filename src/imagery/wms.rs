//! WMS addresses in the form JOSM, iD and the Editor Layer Index write them:
//! a `GetMap` request whose projection, box and image size are placeholders,
//! e.g. `...?SERVICE=WMS&REQUEST=GetMap&LAYERS=x&SRS={proj}&BBOX={bbox}&WIDTH={width}&HEIGHT={height}`.
//!
//! [`tile_template`] turns one into a tile URL template that the tile fetcher
//! fills in ([`crate::tiles::url_from_template`]). Only Web Mercator is asked
//! for: tiles are drawn on the Web Mercator grid, so `{bbox}` becomes
//! [`BBOX_3857_PLACEHOLDER`], easting then northing. That is also the axis
//! order of WMS 1.3.0 (`CRS=`) for EPSG:3857, so the version does not matter;
//! the 1.3.0 swap to latitude first applies to EPSG:4326, which is never asked
//! for.

use crate::tiles::BBOX_3857_PLACEHOLDER;

/// The projection asked for when nothing says otherwise.
pub const WEB_MERCATOR: &str = "EPSG:3857";

/// Codes for the spherical Web Mercator projection, preferred first. A server
/// may list only an older alias; asking for that alias gets the same image.
/// The aliases are the ones iD accepts.
pub const WEB_MERCATOR_CODES: &[&str] = &[
    WEB_MERCATOR,
    "EPSG:900913",
    "EPSG:3587",
    "EPSG:54004",
    "EPSG:41001",
    "EPSG:102113",
    "EPSG:102100",
    "EPSG:3785",
];

/// Image width and height asked for, in pixels: one map tile.
const TILE_PIXELS: u32 = crate::layers::tile_layer::STANDARD_TILE_SIZE;

/// The placeholders of the JOSM/iD WMS form.
const WMS_PLACEHOLDERS: &[&str] = &["{bbox}", "{proj}", "{wkid}", "{width}", "{height}"];

/// Why a WMS address cannot become a tile template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WmsError {
    /// No `{bbox}`, so every tile would get the same image.
    MissingBbox,
    /// A `{...}` placeholder nothing fills in.
    UnsupportedPlaceholder(String),
}

impl std::fmt::Display for WmsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WmsError::MissingBbox => {
                write!(
                    f,
                    "Only WMS addresses with a {{bbox}} placeholder are supported"
                )
            }
            WmsError::UnsupportedPlaceholder(p) => {
                write!(f, "Unsupported placeholder {p} in the WMS address")
            }
        }
    }
}

impl std::error::Error for WmsError {}

/// Does `url` use any placeholder of the JOSM/iD WMS form?
pub fn has_wms_placeholders(url: &str) -> bool {
    WMS_PLACEHOLDERS.iter().any(|p| url.contains(p))
}

/// Does `url` look like a WMS request (or service address) at all, whatever
/// its placeholders? Used to explain what is missing when one is pasted
/// without them, e.g. a `GetCapabilities` address.
pub fn looks_like_wms(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or("");
    lower.contains("service=wms")
        || lower.contains("request=getmap")
        || lower.contains("request=getcapabilities")
        || path.trim_end_matches('/').ends_with("/wms")
}

/// The Web Mercator code to ask for, of those in `available` (an imagery
/// index entry's `available_projections`), in the order of
/// [`WEB_MERCATOR_CODES`]; `None` if the server offers no Web Mercator.
pub fn web_mercator_projection<'a, I>(available: I) -> Option<&'static str>
where
    I: IntoIterator<Item = &'a str> + Clone,
{
    WEB_MERCATOR_CODES.iter().copied().find(|code| {
        available
            .clone()
            .into_iter()
            .any(|p| p.trim().eq_ignore_ascii_case(code))
    })
}

/// The tile URL template for the WMS address `url`, asking for `projection`
/// (one of [`WEB_MERCATOR_CODES`]) in one tile's size.
///
/// `{bbox}` becomes [`BBOX_3857_PLACEHOLDER`], `{proj}` the projection code,
/// `{wkid}` its number and `{width}` / `{height}` the tile size. Placeholders
/// the tile fetcher fills in (`{switch:...}`, `{s}`) may remain; anything else
/// is an error.
pub fn tile_template(url: &str, projection: &str) -> Result<String, WmsError> {
    convert(url, projection, &[])
}

/// [`tile_template`] for an imagery index entry, which may also keep the
/// `{apikey}` placeholder: the index fills it in, or drops the entry.
pub(crate) fn index_tile_template(url: &str, projection: &str) -> Result<String, WmsError> {
    convert(url, projection, &[super::api_key::PLACEHOLDER])
}

fn convert(url: &str, projection: &str, also_known: &[&str]) -> Result<String, WmsError> {
    if !url.contains("{bbox}") {
        return Err(WmsError::MissingBbox);
    }
    let wkid = projection
        .split_once(':')
        .map_or(projection, |(_, number)| number);
    let size = TILE_PIXELS.to_string();
    let template = url
        .replace("{bbox}", BBOX_3857_PLACEHOLDER)
        .replace("{proj}", projection)
        .replace("{wkid}", wkid)
        .replace("{width}", &size)
        .replace("{height}", &size);
    match unsupported_placeholder(&template, also_known) {
        Some(left) => Err(WmsError::UnsupportedPlaceholder(left)),
        None => Ok(template),
    }
}

/// The first `{...}` placeholder in `template` that the tile fetcher does not
/// fill in and that is not one of `also_known`.
fn unsupported_placeholder(template: &str, also_known: &[&str]) -> Option<String> {
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let end = rest[start..].find('}')? + start;
        let name = &rest[start..=end];
        let known = name == BBOX_3857_PLACEHOLDER
            || also_known.contains(&name)
            || matches!(
                name,
                "{z}" | "{zoom}" | "{x}" | "{y}" | "{-y}" | "{s}" | "{quadkey}"
            )
            || name.starts_with("{switch:");
        if !known {
            return Some(name.to_string());
        }
        rest = &rest[end + 1..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::{url_from_template, TileCoord};

    const JOSM_FORM: &str = "https://w.example/wms?SERVICE=WMS&VERSION=1.1.1&REQUEST=GetMap\
        &LAYERS=ortho&STYLES=&SRS={proj}&BBOX={bbox}&WIDTH={width}&HEIGHT={height}&FORMAT=image/png";

    #[test]
    fn the_josm_form_becomes_a_web_mercator_tile_template() {
        let t = tile_template(JOSM_FORM, WEB_MERCATOR).unwrap();
        assert_eq!(
            t,
            "https://w.example/wms?SERVICE=WMS&VERSION=1.1.1&REQUEST=GetMap\
             &LAYERS=ortho&STYLES=&SRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image/png"
        );
        // The tile fetcher fills in the box, easting first.
        let url = url_from_template(&t, &TileCoord::new(1, 0, 1));
        assert!(
            url.contains("&BBOX=0.000,0.000,20037508.340,20037508.340&"),
            "{url}"
        );
    }

    #[test]
    fn wms_1_3_0_keeps_easting_first_for_web_mercator() {
        let url = "https://w.example/wms?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap\
            &LAYERS=a&CRS={proj}&BBOX={bbox}&WIDTH={width}&HEIGHT={height}";
        let t = tile_template(url, WEB_MERCATOR).unwrap();
        assert!(t.contains("CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256"));
    }

    #[test]
    fn wkid_and_an_alias_projection_are_filled_in() {
        let t = tile_template(
            "https://w.example/arcgis?bboxSR={wkid}&imageSR={wkid}&bbox={bbox}&size={width},{height}",
            "EPSG:900913",
        )
        .unwrap();
        assert_eq!(
            t,
            "https://w.example/arcgis?bboxSR=900913&imageSR=900913&bbox={bbox-epsg-3857}&size=256,256"
        );
    }

    #[test]
    fn subdomains_may_remain_and_only_the_index_keeps_api_keys() {
        let url = "https://{switch:a,b}.w.example/wms?key={apikey}&bbox={bbox}&srs={proj}";
        let t = index_tile_template(url, WEB_MERCATOR).unwrap();
        assert!(t.starts_with("https://{switch:a,b}.w.example/"));
        assert!(t.contains("key={apikey}"));
        // Nothing fills in a key for an address typed in or sent by a web page.
        assert_eq!(
            tile_template(url, WEB_MERCATOR),
            Err(WmsError::UnsupportedPlaceholder("{apikey}".into()))
        );
    }

    #[test]
    fn what_cannot_be_filled_in_is_refused() {
        assert_eq!(
            tile_template("https://w.example/wms?x=1", WEB_MERCATOR),
            Err(WmsError::MissingBbox)
        );
        assert_eq!(
            tile_template("https://w.example/wms?b={bbox}&c={foo}", WEB_MERCATOR),
            Err(WmsError::UnsupportedPlaceholder("{foo}".into()))
        );
        // iD's per-edge placeholders are not filled in.
        assert_eq!(
            tile_template("https://w.example/wms?b={bbox}&w={w}", WEB_MERCATOR),
            Err(WmsError::UnsupportedPlaceholder("{w}".into()))
        );
    }

    #[test]
    fn wms_placeholders_and_wms_looking_addresses_are_recognised() {
        assert!(has_wms_placeholders(JOSM_FORM));
        assert!(has_wms_placeholders("https://w.example/?b={bbox}"));
        assert!(!has_wms_placeholders("https://t.example/{z}/{x}/{y}.png"));
        assert!(!has_wms_placeholders(
            "https://e/export?bbox={bbox-epsg-3857}"
        ));

        assert!(looks_like_wms(
            "https://w.example/geoserver/ows?service=WMS&request=GetCapabilities"
        ));
        assert!(looks_like_wms("https://w.example/cgi-bin/wms"));
        assert!(looks_like_wms("https://w.example/wms/?map=x"));
        assert!(looks_like_wms(
            "https://w.example/x?REQUEST=GetMap&BBOX=1,2,3,4&SRS=EPSG:3857"
        ));
        assert!(!looks_like_wms("https://t.example/{z}/{x}/{y}.png"));
        assert!(!looks_like_wms("https://wmsx.example/a/b/c.png"));
    }

    #[test]
    fn epsg_3857_is_preferred_then_any_alias() {
        assert_eq!(
            web_mercator_projection(["EPSG:4326", "EPSG:3857", "EPSG:900913"]),
            Some("EPSG:3857")
        );
        assert_eq!(
            web_mercator_projection(["EPSG:4326", "epsg:900913"]),
            Some("EPSG:900913")
        );
        assert_eq!(web_mercator_projection(["EPSG:4326", "EPSG:25832"]), None);
        assert_eq!(web_mercator_projection(Vec::<&str>::new()), None);
    }
}
