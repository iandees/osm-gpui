//! # OSM-GPUI Map Rendering Library
//!
//! A high-performance map rendering system built with Rust and the GPUI framework.

pub mod align;
pub mod appearance;
pub mod arc;
pub mod assets;
pub mod auth;
pub mod auto_fetch;
pub mod autosave;
pub mod building;
pub mod capabilities;
pub mod catalogue;
pub mod changeset_revert;
pub mod changeset_tags;
pub mod circle;
pub mod civil_date;
pub mod colour;
pub mod coord_parse;
pub mod coordinates;
pub mod crossings;
pub mod custom_imagery_store;
pub mod discardable_tags;
pub mod download_bounds;
pub mod edit_meta;
pub mod edit_mode;
pub mod edit_ops;
pub mod edtf;
pub mod extensions;
pub mod extrude;
pub mod feature_clipboard;
pub mod feature_filters;
pub mod fields;
pub mod fillet;
pub mod frame_pacing;
pub mod frame_stats;
pub mod geocode;
pub mod geojson;
pub mod geometry;
pub mod geometry_change;
pub mod georeference;
pub mod gps_traces;
pub mod gpx;
pub mod http;
pub mod i18n;
pub mod idle_tracker;
pub mod ids;
pub mod imagery;
pub mod imagery_offset;
pub mod improve_way;
pub mod interaction;
pub mod josm_preset_store;
pub mod josm_presets;
pub mod junction;
pub mod keybindings;
pub mod lane_cases;
pub mod lanes;
pub mod layers;
pub mod limits;
pub mod live_session;
pub mod map3d;
pub mod map_lanes;
pub mod map_overlay;
pub mod map_paths;
pub mod multipolygon;
pub mod multipolygon_create;
pub mod notes;
pub mod nsi;
pub mod object_download;
pub mod object_history;
pub mod open_files;
pub mod opening_hours;
pub mod osm;
pub mod osm_api;
pub mod osm_export;
pub mod osm_file;
pub mod osm_upload;
pub mod parallel;
pub mod persist;
pub mod phone;
pub mod pmtiles;
pub mod polygon_union;
pub mod polylabel;
pub mod preset_recents;
pub mod preset_translations;
pub mod presets;
pub mod reference;
pub mod relation_overlay;
pub mod relation_sort;
pub mod relations;
pub mod remote_control;
pub mod road_paint;
pub mod rotate;
pub mod scale;
pub mod scale_bar;
pub mod script;
pub mod search;
pub mod secrets;
pub mod select_related;
pub mod selection;
pub mod settings_store;
pub mod smooth_curve;
pub mod snap;
pub mod style;
pub mod svg_normalize;
pub mod tag_links;
pub mod tag_suggest;
pub mod taginfo;
pub mod tags;
pub mod tagtrie;
pub mod terrace;
pub mod tile_cache;
pub mod tiles;
pub mod todo;
pub mod topology;
pub mod trace_style;
pub mod transfer;
pub mod ui;
pub mod update;
pub mod upload_chunks;
pub mod validator;
pub mod vector_tile;
pub mod version;
pub mod viewport;

// Message catalogs: every `locales/*.yml`, compiled in. See `i18n`.
rust_i18n::i18n!("locales", fallback = "en", backend = i18n::extra_backend());

pub use gpui;
pub use osm::{MemberType, OsmBounds, OsmData, OsmMember, OsmNode, OsmParser, OsmRelation, OsmWay};

pub use version::{CREATED_BY, USER_AGENT, VERSION};

/// Whether an HTTP status from an idempotent GET is worth retrying: 429, 509
/// (bandwidth limit exceeded, used by the OSM API), and any 5xx. Other 4xx
/// errors won't succeed on retry.
pub fn is_retryable_status(status: u16) -> bool {
    status == 429 || status == 509 || (500..600).contains(&status)
}

#[cfg(test)]
mod lib_tests {
    use super::*;

    #[test]
    fn retryable_status_covers_429_509_and_5xx() {
        assert!(is_retryable_status(429));
        assert!(is_retryable_status(509));
        assert!(is_retryable_status(500));
        assert!(is_retryable_status(503));
        assert!(is_retryable_status(599));
    }

    #[test]
    fn retryable_status_excludes_other_4xx_and_2xx() {
        assert!(!is_retryable_status(400));
        assert!(!is_retryable_status(401));
        assert!(!is_retryable_status(404));
        assert!(!is_retryable_status(200));
        assert!(!is_retryable_status(600));
    }
}
