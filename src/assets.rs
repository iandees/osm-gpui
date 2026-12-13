//! The app's GPUI asset source: gpui-component's own assets plus the preset
//! icons, which are embedded in the binary (see `presets::PRESET_ICONS`) and
//! served from memory under `preset-icons/<name>.svg`, and the app's own
//! few icons under `app-icons/<name>.svg`.

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

/// Where the app's own icons are served.
pub const APP_ICON_DIR: &str = "app-icons/";

/// The north half of the camera control's compass needle.
pub const COMPASS_NORTH_ICON: &str = "app-icons/compass-north.svg";
/// The south half of the compass needle.
pub const COMPASS_SOUTH_ICON: &str = "app-icons/compass-south.svg";

/// The camera control's Rotate Left: an anticlockwise arrow round an N.
pub const ROTATE_LEFT_ICON: &str = "app-icons/rotate-left.svg";
/// The camera control's Rotate Right: a clockwise arrow round an N.
pub const ROTATE_RIGHT_ICON: &str = "app-icons/rotate-right.svg";

/// The app's own icons, by served path.
const APP_ICONS: &[(&str, &str)] = &[
    (
        ROTATE_LEFT_ICON,
        include_str!("../assets/icons/rotate-left.svg"),
    ),
    (
        ROTATE_RIGHT_ICON,
        include_str!("../assets/icons/rotate-right.svg"),
    ),
    (
        COMPASS_NORTH_ICON,
        include_str!("../assets/icons/compass-north.svg"),
    ),
    (
        COMPASS_SOUTH_ICON,
        include_str!("../assets/icons/compass-south.svg"),
    ),
];

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path.starts_with(crate::presets::ICON_ASSET_DIR) {
            return Ok(crate::presets::icon_asset(path).map(Cow::Borrowed));
        }
        if path.starts_with(APP_ICON_DIR) {
            return Ok(APP_ICONS
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, svg)| Cow::Borrowed(svg.as_bytes())));
        }
        gpui_component_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        if path.starts_with(crate::presets::ICON_ASSET_DIR) {
            return Ok(crate::presets::PRESET_ICONS
                .iter()
                .map(|(name, _)| format!("{}{name}.svg", crate::presets::ICON_ASSET_DIR).into())
                .collect());
        }
        if path.starts_with(APP_ICON_DIR) {
            return Ok(APP_ICONS.iter().map(|(p, _)| (*p).into()).collect());
        }
        gpui_component_assets::Assets.list(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_preset_icons_from_memory() {
        let bytes = AppAssets
            .load("preset-icons/maki-cafe.svg")
            .unwrap()
            .expect("embedded icon");
        assert!(std::str::from_utf8(&bytes).unwrap().contains("<svg"));
        assert!(AppAssets.load("preset-icons/nope.svg").unwrap().is_none());
    }

    #[test]
    fn lists_every_preset_icon() {
        let all = AppAssets.list("preset-icons/").unwrap();
        assert_eq!(all.len(), crate::presets::PRESET_ICONS.len());
    }

    #[test]
    fn serves_the_app_icons() {
        for path in [
            COMPASS_NORTH_ICON,
            COMPASS_SOUTH_ICON,
            ROTATE_LEFT_ICON,
            ROTATE_RIGHT_ICON,
        ] {
            let bytes = AppAssets.load(path).unwrap().expect("app icon");
            assert!(std::str::from_utf8(&bytes).unwrap().contains("<svg"));
        }
        assert!(AppAssets.load("app-icons/nope.svg").unwrap().is_none());
        assert_eq!(AppAssets.list(APP_ICON_DIR).unwrap().len(), 4);
    }

    #[test]
    fn falls_through_to_the_component_assets() {
        // gpui-component's own icons keep working through the composite.
        let bytes = AppAssets.load("icons/check.svg").unwrap();
        assert!(bytes.is_some());
    }

    #[test]
    fn every_preset_icon_resolves_through_the_asset_source() {
        for preset in crate::presets::preset_index().iter() {
            let Some(icon) = preset.icon.as_deref() else {
                continue;
            };
            let path = crate::presets::icon_path(icon)
                .unwrap_or_else(|| panic!("{} -> {icon} not embedded", preset.id));
            assert!(
                AppAssets.load(&path).unwrap().is_some(),
                "{path} not served"
            );
        }
    }
}
