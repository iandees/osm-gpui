//! What Remote Control may read: the local file a user confirmed, and the web
//! address a user confirmed. Both are checked here, on the listener or a
//! background thread, with no GUI involved.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::http::{HttpClient, HttpError, HttpRequest};
use crate::osm_file::{self, LoadedFile, OpenError};
use crate::reference::{self, ReferenceData};
use crate::transfer::TransferHandle;

/// Largest download `import` accepts, in bytes.
pub const MAX_IMPORT_BYTES: u64 = 256 * 1024 * 1024;
/// Longest an `import` download may take.
pub const IMPORT_TIMEOUT: Duration = Duration::from_secs(300);

/// Why a file path was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    /// Not an absolute path, or not a kind of file Remote Control opens.
    Refused(String),
    NotFound,
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PathError::Refused(why) => write!(f, "{why}"),
            PathError::NotFound => write!(f, "No such file"),
        }
    }
}

/// Whether a file name is one of the kinds `open_file` opens: `.osm`,
/// `.osm.pbf` (or any `.pbf`), `.osm.bz2` and `.osm.gz`, `.gpx`, `.geojson`.
pub fn is_openable_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem_is_osm = |ext: &str| {
        lower
            .strip_suffix(ext)
            .is_some_and(|stem| stem.ends_with(".osm") && stem.len() > 4)
    };
    (lower.ends_with(".osm") && lower.len() > 4)
        || (lower.ends_with(".pbf") && lower.len() > 4)
        || (lower.ends_with(".gpx") && lower.len() > 4)
        || (lower.ends_with(".geojson") && lower.len() > 8)
        || stem_is_osm(".bz2")
        || stem_is_osm(".gz")
}

/// The check made before the user is asked: an absolute path of a kind of
/// file Remote Control opens. It looks only at the text, never at the disk,
/// so a web page learns nothing about which files exist.
pub fn check_requested_path(raw: &str) -> Result<PathBuf, PathError> {
    if raw.is_empty() || raw.len() > 4096 || raw.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(PathError::Refused("Invalid file name".into()));
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(PathError::Refused("The file name must be absolute".into()));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| PathError::Refused("Invalid file name".into()))?;
    if !is_openable_name(name) {
        return Err(PathError::Refused(
            "Only .osm, .osm.pbf, .osm.bz2, .osm.gz, .gpx and .geojson files can be opened".into(),
        ));
    }
    Ok(path)
}

/// The path to read once the user has confirmed `requested`: the file's real
/// location with every link followed. It must still be a regular file of a
/// kind that is opened, so a link that leads somewhere else (a `.osm` that
/// points at `~/.ssh/id_rsa`) is refused.
pub fn resolve_confirmed_path(requested: &Path) -> Result<PathBuf, PathError> {
    let canonical = std::fs::canonicalize(requested).map_err(|_| PathError::NotFound)?;
    let meta = std::fs::metadata(&canonical).map_err(|_| PathError::NotFound)?;
    if !meta.is_file() {
        return Err(PathError::Refused("Not a regular file".into()));
    }
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| PathError::Refused("Invalid file name".into()))?;
    if !is_openable_name(name) {
        return Err(PathError::Refused(
            "The file is a link to a kind of file that is not opened".into(),
        ));
    }
    Ok(canonical)
}

/// Why an import failed.
#[derive(Debug)]
pub enum ImportError {
    Cancelled,
    TooLarge,
    Http(String),
    Format(String),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::Cancelled => write!(f, "cancelled"),
            ImportError::TooLarge => write!(
                f,
                "the download is larger than {} MB",
                MAX_IMPORT_BYTES / (1024 * 1024)
            ),
            ImportError::Http(e) => write!(f, "{e}"),
            ImportError::Format(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ImportError {}

/// Download `url` (checked by the caller to be an http(s) address) into
/// memory, giving up when it exceeds `max` bytes. `progress` shows the bytes
/// received and can cancel.
pub fn fetch_limited(
    http: &dyn HttpClient,
    url: &str,
    max: u64,
    progress: Option<&TransferHandle>,
) -> Result<Vec<u8>, ImportError> {
    let mut request = HttpRequest::get(url);
    request.timeout = IMPORT_TIMEOUT;
    let mut too_large = false;
    let result = http.request_with_progress(request, &mut |bytes, total| {
        if bytes > max || total.is_some_and(|t| t > max) {
            too_large = true;
            return false;
        }
        match progress {
            Some(p) => {
                p.set_bytes(bytes, total);
                !p.is_cancelled()
            }
            None => true,
        }
    });
    match result {
        Ok(resp) => Ok(resp.body),
        Err(_) if too_large => Err(ImportError::TooLarge),
        Err(HttpError::Cancelled) => Err(ImportError::Cancelled),
        Err(HttpError::Status { status, .. }) => Err(ImportError::Http(format!("HTTP {status}"))),
        Err(HttpError::Transport(e)) => Err(ImportError::Http(e)),
    }
}

/// What a file or download turned out to hold.
pub enum Imported {
    Osm(Box<LoadedFile>),
    Reference(ReferenceData),
}

/// Read `bytes` as OSM data (`.osm`, `.osm.pbf`, either compressed), GPX or
/// GeoJSON. `name_hint` is a file name or the last part of an address; the
/// kind is told from it and from the first bytes, so an address without an
/// extension (the Tasking Manager's task boundary XML) still opens.
pub fn parse_bytes(
    bytes: Vec<u8>,
    name_hint: &str,
    progress: Option<&TransferHandle>,
) -> Result<Imported, ImportError> {
    let head = &bytes[..bytes.len().min(2048)];
    let compressed = osm_file::sniff_compression(head) != osm_file::Compression::None;
    if !compressed {
        if let Some(format) = reference::detect_format(Path::new(name_hint), head) {
            let data = match format {
                reference::Format::Gpx => crate::gpx::parse(&bytes),
                reference::Format::GeoJson => crate::geojson::parse(&bytes),
                reference::Format::OsmTraces => crate::gpx::parse_trackpoints(&[bytes.as_slice()]),
            }
            .map_err(|e| ImportError::Format(e.to_string()))?;
            return Ok(Imported::Reference(data));
        }
        if String::from_utf8_lossy(head).contains("<osmChange") {
            return Err(ImportError::Format(
                "osmChange (.osc) change files are not supported".into(),
            ));
        }
    }
    let total = bytes.len() as u64;
    match osm_file::load_reader(Cursor::new(bytes), Some(total), progress) {
        Ok(loaded) => Ok(Imported::Osm(Box::new(loaded))),
        Err(OpenError::Cancelled) => Err(ImportError::Cancelled),
        Err(e) => Err(ImportError::Format(e.to_string())),
    }
}

/// A layer name from an address: the last part of its path without its
/// extension, else the host.
pub fn layer_name_from_url(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let no_query = rest.split(['?', '#']).next().unwrap_or(rest);
    let (host, path) = no_query.split_once('/').unwrap_or((no_query, ""));
    let host = host.rsplit('@').next().unwrap_or(host);
    let last = path.split('/').rfind(|s| !s.is_empty()).unwrap_or("");
    let decoded = urlencoding::decode(last)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| last.to_string());
    let stem = decoded
        .strip_suffix(".gz")
        .or_else(|| decoded.strip_suffix(".bz2"))
        .unwrap_or(&decoded);
    let stem = stem
        .rsplit_once('.')
        .map(|(s, _)| s)
        .filter(|s| !s.is_empty())
        .unwrap_or(stem);
    if stem.is_empty() {
        host.to_string()
    } else {
        stem.to_string()
    }
}

/// The last path segment of an address, for [`parse_bytes`]'s `name_hint`.
pub fn name_hint_from_url(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let no_query = rest.split(['?', '#']).next().unwrap_or(rest);
    no_query
        .split_once('/')
        .map(|(_, p)| p)
        .and_then(|p| p.split('/').rfind(|s| !s.is_empty()))
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// A scratch directory, removed when dropped.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "osm-gpui-remote-files-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::SeqCst)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            TestDir(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn openable_names() {
        for ok in [
            "a.osm",
            "A.OSM",
            "a.osm.pbf",
            "x.pbf",
            "a.osm.bz2",
            "a.osm.gz",
            "t.gpx",
            "t.geojson",
        ] {
            assert!(is_openable_name(ok), "{ok}");
        }
        for bad in [
            "id_rsa",
            "a.txt",
            "a.gz",
            "backup.tar.gz",
            "a.bz2",
            ".osm",
            ".gpx",
            "a.osm.txt",
            "a.json",
            "a.xml",
            "a.osm.gz.exe",
        ] {
            assert!(!is_openable_name(bad), "{bad}");
        }
    }

    #[test]
    fn requested_paths_are_checked_by_text_only() {
        assert_eq!(
            check_requested_path("/tmp/does/not/exist.osm").unwrap(),
            PathBuf::from("/tmp/does/not/exist.osm")
        );
        for bad in [
            "",
            "relative/a.osm",
            "a.osm",
            "/etc/passwd",
            "/tmp/a.osm\0.txt",
            "/tmp/a\n.osm",
            "/tmp/",
            "/",
        ] {
            assert!(
                matches!(check_requested_path(bad), Err(PathError::Refused(_))),
                "{bad:?}"
            );
        }
        // Not touching the disk: a missing file is not an error here.
        assert!(check_requested_path("/definitely/not/there.gpx").is_ok());
    }

    #[test]
    fn confirmed_paths_resolve_to_regular_files_of_the_right_kind() {
        let dir = TestDir::new();
        let osm = dir.path().join("a.osm");
        std::fs::write(&osm, "<osm/>").unwrap();
        let resolved = resolve_confirmed_path(&osm).unwrap();
        assert_eq!(resolved, std::fs::canonicalize(&osm).unwrap());
        // A missing file, a directory with a good-looking name.
        assert_eq!(
            resolve_confirmed_path(&dir.path().join("nope.osm")),
            Err(PathError::NotFound)
        );
        let sub = dir.path().join("dir.osm");
        std::fs::create_dir(&sub).unwrap();
        assert!(matches!(
            resolve_confirmed_path(&sub),
            Err(PathError::Refused(_))
        ));
        // `..` is resolved away.
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let dotted = dir.path().join("sub").join("..").join("a.osm");
        assert_eq!(resolve_confirmed_path(&dotted).unwrap(), resolved);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_allowed_kinds_is_refused() {
        let dir = TestDir::new();
        let secret = dir.path().join("id_rsa");
        std::fs::write(&secret, "secret").unwrap();
        let link = dir.path().join("innocent.osm");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        assert!(matches!(
            resolve_confirmed_path(&link),
            Err(PathError::Refused(_))
        ));
        // A link to another file of an allowed kind is followed.
        let real = dir.path().join("real.gpx");
        std::fs::write(&real, "<gpx/>").unwrap();
        let ok = dir.path().join("alias.osm");
        std::os::unix::fs::symlink(&real, &ok).unwrap();
        assert_eq!(
            resolve_confirmed_path(&ok).unwrap(),
            std::fs::canonicalize(&real).unwrap()
        );
        // A dangling link.
        let dangling = dir.path().join("gone.osm");
        std::os::unix::fs::symlink(dir.path().join("missing.osm"), &dangling).unwrap();
        assert_eq!(resolve_confirmed_path(&dangling), Err(PathError::NotFound));
    }

    const SMALL_OSM: &str = r#"<?xml version="1.0"?><osm version="0.6">
        <node id="1" lat="1.0" lon="2.0" version="1"/>
        <node id="2" lat="1.1" lon="2.1" version="1"><tag k="a" v="b"/></node>
        <way id="3" version="1"><nd ref="1"/><nd ref="2"/><tag k="highway" v="path"/></way>
    </osm>"#;

    #[test]
    fn xml_without_an_extension_opens_as_osm() {
        // The Tasking Manager's task boundary address ends in `/xml/`.
        match parse_bytes(SMALL_OSM.as_bytes().to_vec(), "xml", None).unwrap() {
            Imported::Osm(f) => {
                assert_eq!(f.report.nodes, 2);
                assert_eq!(f.report.ways, 1);
            }
            _ => panic!("expected OSM data"),
        }
    }

    #[test]
    fn gpx_and_geojson_become_reference_data() {
        let gpx = r#"<?xml version="1.0"?><gpx version="1.1"><trk><trkseg>
            <trkpt lat="1" lon="2"/><trkpt lat="1.1" lon="2.1"/></trkseg></trk></gpx>"#;
        assert!(matches!(
            parse_bytes(gpx.as_bytes().to_vec(), "route", None).unwrap(),
            Imported::Reference(_)
        ));
        let gj = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[2,1]}}]}"#;
        assert!(matches!(
            parse_bytes(gj.as_bytes().to_vec(), "points.geojson", None).unwrap(),
            Imported::Reference(_)
        ));
    }

    #[test]
    fn change_files_and_garbage_are_refused_with_a_reason() {
        let osc = r#"<osmChange version="0.6"><modify/></osmChange>"#;
        match parse_bytes(osc.as_bytes().to_vec(), "changes.osc", None) {
            Err(ImportError::Format(m)) => assert!(m.contains("osmChange"), "{m}"),
            _ => panic!("expected a format error"),
        }
        assert!(parse_bytes(b"<osm><node".to_vec(), "x", None).is_err());
    }

    #[test]
    fn names_from_addresses() {
        assert_eq!(
            layer_name_from_url("https://h.example/data/area.osm"),
            "area"
        );
        assert_eq!(
            layer_name_from_url("https://h.example/a/b.osm.gz?x=1#f"),
            "b"
        );
        assert_eq!(
            layer_name_from_url("https://tm.example/api/v2/projects/1/tasks/queries/xml/?tasks=5"),
            "xml"
        );
        assert_eq!(layer_name_from_url("https://h.example/"), "h.example");
        assert_eq!(layer_name_from_url("https://h.example"), "h.example");
        assert_eq!(
            layer_name_from_url("https://h.example/My%20Map.gpx"),
            "My Map"
        );
        assert_eq!(name_hint_from_url("https://h.example/a/b.gpx?z=1"), "b.gpx");
        assert_eq!(name_hint_from_url("https://h.example/"), "");
    }

    #[test]
    fn a_download_over_the_limit_is_cut_off() {
        use crate::http::fake::{ok, FakeClient};
        let big = FakeClient::new(vec![ok(200, vec![b'x'; 5000])]);
        match fetch_limited(&big, "http://x/a", 1000, None) {
            Err(ImportError::TooLarge) => {}
            other => panic!("expected TooLarge, got {other:?}"),
        }
        let small = FakeClient::new(vec![ok(200, b"hello".to_vec())]);
        assert_eq!(
            fetch_limited(&small, "http://x/a", 1000, None).unwrap(),
            b"hello"
        );
    }
}
