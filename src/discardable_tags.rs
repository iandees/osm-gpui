//! Tags that are leftovers of past imports or old editors and are dropped from
//! an object when it is uploaded, as iD and JOSM do. The list follows iD's
//! `discarded.json` and JOSM's default "discardable keys".

use crate::tags::Tags;

/// Keys removed exactly.
const DISCARDABLE_KEYS: &[&str] = &[
    "created_by",
    "odbl",
    "source_ref",
    "geobase:datasetName",
    "geobase:uuid",
    "sub_sea:type",
    "tiger:upload_uuid",
    "tiger:tlid",
    "tiger:source",
    "tiger:separated",
    "massgis:way_id",
    "import_uuid",
    "attribution",
    "AND_nosr_r",
    "gnis:import_uuid",
    "yh:LINE_NAME",
    "yh:LINE_NUM",
    "yh:STRUCTURE",
    "yh:TOTYUMONO",
    "yh:TYPE",
    "yh:WIDTH_RANK",
];

/// Keys removed when they start with one of these.
const DISCARDABLE_PREFIXES: &[&str] = &["KSJ2:", "CLC:", "lacounty:"];

/// Whether `key` is a discardable tag key.
pub fn is_discardable(key: &str) -> bool {
    DISCARDABLE_KEYS.contains(&key)
        || DISCARDABLE_PREFIXES
            .iter()
            .any(|prefix| key.starts_with(prefix))
}

/// `tags` without the discardable keys, in the same sorted order as
/// [`Tags::sorted`].
pub fn kept_tags(tags: &Tags) -> Vec<(&String, &String)> {
    tags.sorted()
        .into_iter()
        .filter(|(key, _)| !is_discardable(key))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_exact_keys_and_prefixes() {
        assert!(is_discardable("tiger:tlid"));
        assert!(is_discardable("created_by"));
        assert!(is_discardable("KSJ2:ADS"));
        assert!(!is_discardable("tiger:cfcc"));
        assert!(!is_discardable("highway"));
        assert!(!is_discardable("ksj2"));
    }

    #[test]
    fn kept_tags_drops_only_discardable_keys() {
        let tags = Tags::from_pairs([
            ("highway".to_string(), "residential".to_string()),
            ("tiger:upload_uuid".to_string(), "x".to_string()),
            ("name".to_string(), "Main St".to_string()),
        ]);
        let kept: Vec<_> = kept_tags(&tags)
            .into_iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(kept, ["highway", "name"]);
    }
}
