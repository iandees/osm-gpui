//! Checking for a newer osm-gpui release and replacing the running install
//! with it.
//!
//! The source of truth is the project's latest GitHub Release (the
//! `release.yml` workflow publishes one zip or tarball per platform plus a
//! `SHA256SUMS` file). [`check`] asks whether that release is newer than the
//! running version; [`download`] fetches the matching package and refuses it
//! unless its SHA-256 is the one in `SHA256SUMS`; [`install`] swaps it in for
//! the running install; [`relaunch`] starts the new version once this
//! process has had time to exit.
//!
//! Everything but [`relaunch`] is plain functions over bytes and paths, so it
//! is tested without a window. The swap differs by platform because of what
//! the OS lets a running program do:
//!
//! * macOS replaces the whole `.app` bundle (renamed aside, new one renamed
//!   in, so a failure puts the old one back).
//! * Linux replaces the single binary; the running process keeps its open
//!   inode, so renaming over it is fine.
//! * Windows cannot overwrite a running `.exe` but can rename it, so the old
//!   one becomes `osm-gpui.exe.old` (removed by [`clean_up_after_update`] on
//!   the next start).
//!
//! An install that cannot be written to (a distro package, a bundle in
//! `/Applications` owned by root) fails with a message saying so rather than
//! being worked around.

use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::http::{HttpClient, HttpRequest};

/// The endpoint for the newest published release. GitHub leaves
/// pre-releases (such as the extension index) out of "latest".
pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/iandees/osm-gpui/releases/latest";

/// The name of the checksum file attached to each release.
const CHECKSUMS_ASSET: &str = "SHA256SUMS";

/// Reject packages larger than this; the real ones are tens of megabytes.
const MAX_PACKAGE_BYTES: usize = 500 * 1024 * 1024;

/// A published release this platform can update to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// `1.2.3`, without the tag's leading `v`.
    pub version: String,
    /// The release's page, for its notes.
    pub page_url: String,
    /// This platform's package.
    pub package: Asset,
    /// Where its `SHA256SUMS` is, when the release has one.
    pub checksums_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The running version is the newest (or newer).
    UpToDate,
    /// A newer release with a package for this platform.
    Available(Release),
    /// A newer release exists but has no package for this platform.
    NoPackage { version: String, page_url: String },
}

/// `major.minor.patch`, ignoring a leading `v` and any `-pre` or `+build`
/// suffix. `None` for anything else.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim().trim_start_matches('v');
    let core = s.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Whether `candidate` is a later version than `current`. False when either
/// does not parse, so a malformed tag never offers an update.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// The suffix of this platform's package file name
/// (`osm-gpui-<version>-<suffix>`), or `None` where no package is published.
pub fn package_suffix() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some("macos-universal.zip")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("windows-x86_64.zip")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux-x86_64.tar.gz")
    } else {
        None
    }
}

/// Decide what the `releases/latest` JSON in `body` means for `current`, for
/// a platform whose packages end in `suffix`.
pub fn parse_latest(body: &str, current: &str, suffix: Option<&str>) -> Result<Outcome, String> {
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("unreadable release data: {e}"))?;
    let tag = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or("the release has no tag")?;
    if parse_version(tag).is_none() {
        return Err(format!("the release tag {tag:?} is not a version"));
    }
    let version = tag.trim_start_matches('v').to_string();
    if !is_newer(&version, current) {
        return Ok(Outcome::UpToDate);
    }
    let page_url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/iandees/osm-gpui/releases")
        .to_string();
    let assets: Vec<Asset> = json
        .get("assets")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|a| {
                    Some(Asset {
                        name: a.get("name")?.as_str()?.to_string(),
                        url: a.get("browser_download_url")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let package = suffix.and_then(|suffix| {
        assets
            .iter()
            .find(|a| a.name.starts_with("osm-gpui-") && a.name.ends_with(suffix))
    });
    let Some(package) = package else {
        return Ok(Outcome::NoPackage { version, page_url });
    };
    let checksums_url = assets
        .iter()
        .find(|a| a.name == CHECKSUMS_ASSET)
        .map(|a| a.url.clone());
    Ok(Outcome::Available(Release {
        version,
        page_url,
        package: package.clone(),
        checksums_url,
    }))
}

/// Ask GitHub whether there is a release newer than `current`. Slow: call
/// off the UI thread.
pub fn check(http: &dyn HttpClient, current: &str) -> Result<Outcome, String> {
    let req = HttpRequest::get(LATEST_RELEASE_URL)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", crate::version::USER_AGENT);
    let resp = http.request(req).map_err(|e| e.to_string())?;
    if resp.status != 200 {
        return Err(format!("GitHub answered {}", resp.status));
    }
    let body = resp.into_string().map_err(|e| e.to_string())?;
    parse_latest(&body, current, package_suffix())
}

/// The hex digest listed for `name` in `sha256sum` output
/// (`<hex>  <name>`, the name optionally starting with `*`).
pub fn checksum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name).then(|| hash.to_ascii_lowercase())
    })
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Download `release`'s package and return its bytes, once they match the
/// release's `SHA256SUMS`. `on_progress(bytes_so_far, total)` is called as
/// the package arrives; returning `false` abandons the download. A release
/// without a checksum file is refused: the package is about to be run.
/// Slow: call off the UI thread.
pub fn download(
    http: &dyn HttpClient,
    release: &Release,
    on_progress: &mut dyn FnMut(u64, Option<u64>) -> bool,
) -> Result<Vec<u8>, String> {
    let sums_url = release
        .checksums_url
        .as_deref()
        .ok_or("the release has no SHA256SUMS to check the download against")?;
    let sums = http
        .request(HttpRequest::get(sums_url).header("User-Agent", crate::version::USER_AGENT))
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())?;
    let expected = checksum_for(&sums, &release.package.name)
        .ok_or_else(|| format!("SHA256SUMS does not list {}", release.package.name))?;

    let mut req =
        HttpRequest::get(&release.package.url).header("User-Agent", crate::version::USER_AGENT);
    req.timeout = std::time::Duration::from_secs(600);
    let resp = http
        .request_with_progress(req, on_progress)
        .map_err(|e| e.to_string())?;
    if resp.status != 200 {
        return Err(format!("the download answered {}", resp.status));
    }
    if resp.body.len() > MAX_PACKAGE_BYTES {
        return Err("the download is larger than any release should be".to_string());
    }
    if sha256_hex(&resp.body) != expected {
        return Err(format!(
            "the download of {} does not match its checksum",
            release.package.name
        ));
    }
    Ok(resp.body)
}

/// What [`install`] put in place, for [`relaunch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// What to start: the `.app` bundle on macOS, the executable elsewhere.
    pub launch: PathBuf,
}

/// Replace the running install with the package in `bytes`.
pub fn install(bytes: &[u8]) -> Result<Installed, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the running app: {e}"))?;
    let exe = exe.canonicalize().unwrap_or(exe);
    if cfg!(target_os = "macos") {
        let bundle = bundle_of(&exe).ok_or(
            "this copy is not running from an app bundle, so it cannot update itself; \
             download the new version instead",
        )?;
        install_macos_bundle(bytes, &bundle)
    } else if cfg!(windows) {
        install_windows_exe(bytes, &exe)
    } else {
        install_linux_binary(bytes, &exe)
    }
}

/// The `.app` that `exe` (`X.app/Contents/MacOS/osm-gpui`) is inside.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

/// A scratch folder beside `target` (same volume, so renames never copy),
/// emptied first.
fn staging_dir(target: &Path) -> Result<PathBuf, String> {
    let parent = target
        .parent()
        .ok_or("the install has no containing folder")?;
    let dir = parent.join(".osm-gpui-update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| not_writable(parent, e))?;
    Ok(dir)
}

fn not_writable(dir: &Path, e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        format!(
            "{} cannot be written to, so the app cannot update itself there; \
             download the new version instead",
            dir.display()
        )
    } else {
        format!("{}: {e}", dir.display())
    }
}

/// macOS: unpack the zip with `ditto` (which keeps the bundle's symlinks,
/// permissions and signature intact) and swap it in for `bundle`.
pub fn install_macos_bundle(zip: &[u8], bundle: &Path) -> Result<Installed, String> {
    let staging = staging_dir(bundle)?;
    let result = (|| {
        let zip_path = staging.join("package.zip");
        std::fs::write(&zip_path, zip).map_err(|e| e.to_string())?;
        let unpacked = staging.join("new");
        let status = std::process::Command::new("ditto")
            .arg("-x")
            .arg("-k")
            .arg(&zip_path)
            .arg(&unpacked)
            .status()
            .map_err(|e| format!("cannot run ditto: {e}"))?;
        if !status.success() {
            return Err("the package could not be unpacked".to_string());
        }
        let new_bundle = std::fs::read_dir(&unpacked)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "app"))
            .ok_or("the package holds no app")?;
        if !new_bundle.join("Contents/MacOS/osm-gpui").is_file() {
            return Err("the package's app has no executable".to_string());
        }
        let old = staging.join("old.app");
        std::fs::rename(bundle, &old).map_err(|e| not_writable(bundle, e))?;
        if let Err(e) = std::fs::rename(&new_bundle, bundle) {
            let _ = std::fs::rename(&old, bundle);
            return Err(e.to_string());
        }
        Ok(())
    })();
    // On success this also deletes the old bundle (the running executable
    // stays alive through its open file).
    let _ = std::fs::remove_dir_all(&staging);
    result.map(|()| Installed {
        launch: bundle.to_path_buf(),
    })
}

/// Linux: pull the `osm-gpui` binary out of the tarball and rename it over
/// `exe`.
pub fn install_linux_binary(tar_gz: &[u8], exe: &Path) -> Result<Installed, String> {
    let binary = read_tar_gz_member(tar_gz, "osm-gpui")?;
    replace_file(exe, &binary, false)
}

/// Windows: pull `osm-gpui.exe` out of the zip, move the running one aside
/// and put the new one in its place.
pub fn install_windows_exe(zip: &[u8], exe: &Path) -> Result<Installed, String> {
    let binary = read_zip_member(zip, "osm-gpui.exe")?;
    replace_file(exe, &binary, true)
}

/// Write `contents` as `exe`, atomically where the OS allows. `move_aside`
/// renames the old file to `<exe>.old` first (Windows cannot overwrite a
/// running executable, but can rename it); otherwise the new file is renamed
/// over the old one.
fn replace_file(exe: &Path, contents: &[u8], move_aside: bool) -> Result<Installed, String> {
    let dir = exe.parent().ok_or("the install has no containing folder")?;
    let name = exe.file_name().ok_or("the install has no file name")?;
    let mut new_name = name.to_os_string();
    new_name.push(".new");
    let new_path = dir.join(new_name);
    std::fs::write(&new_path, contents).map_err(|e| not_writable(dir, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new_path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    let result = if move_aside {
        let old = old_path(exe);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(exe, &old)
            .map_err(|e| not_writable(dir, e))
            .and_then(|()| {
                std::fs::rename(&new_path, exe).map_err(|e| {
                    let _ = std::fs::rename(&old, exe);
                    e.to_string()
                })
            })
    } else {
        std::fs::rename(&new_path, exe).map_err(|e| not_writable(dir, e))
    };
    if result.is_err() {
        let _ = std::fs::remove_file(&new_path);
    }
    result.map(|()| Installed {
        launch: exe.to_path_buf(),
    })
}

fn old_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

/// The first regular file in the gzipped tarball whose last path component
/// is `name`.
fn read_tar_gz_member(tar_gz: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tar_gz));
    for entry in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().map_err(|e| e.to_string())?.into_owned();
        if path.file_name().is_some_and(|f| f == name) {
            let mut out = Vec::new();
            entry.read_to_end(&mut out).map_err(|e| e.to_string())?;
            return Ok(out);
        }
    }
    Err(format!("the package has no {name}"))
}

/// The first file in the zip whose last path component is `name`.
fn read_zip_member(zip_bytes: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes))
        .map_err(|e| format!("the package is not a zip: {e}"))?;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        let matches = file.is_file()
            && file
                .enclosed_name()
                .and_then(|p| p.file_name().map(|f| f == name))
                .unwrap_or(false);
        if matches {
            let mut out = Vec::new();
            file.read_to_end(&mut out).map_err(|e| e.to_string())?;
            return Ok(out);
        }
    }
    Err(format!("the package has no {name}"))
}

/// Start the installed app a moment from now, after this process has quit.
/// A detached shell (or PowerShell) does the waiting so it outlives us.
pub fn relaunch(installed: &Installed) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let target = installed.launch.as_os_str();
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = Command::new("sh");
        c.args(["-c", "sleep 1; exec open -n \"$0\""]).arg(target);
        c
    } else if cfg!(windows) {
        let mut c = Command::new("powershell");
        c.args([
            "-NoProfile",
            "-Command",
            "Start-Sleep -Seconds 1; Start-Process -FilePath $args[0]",
            "-args",
        ])
        .arg(target);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", "sleep 1; exec \"$0\""]).arg(target);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("cannot restart the app: {e}"))
}

/// At startup, remove what an earlier update left behind: Windows' renamed
/// old executable, and an update folder from an interrupted install.
pub fn clean_up_after_update() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let _ = std::fs::remove_file(old_path(&exe));
    if let Some(bundle) = bundle_of(&exe) {
        if let Some(parent) = bundle.parent() {
            let _ = std::fs::remove_dir_all(parent.join(".osm-gpui-update"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{HttpError, HttpResponse};
    use std::sync::Mutex;

    fn release_json(tag: &str, assets: &[&str]) -> String {
        let assets: Vec<_> = assets
            .iter()
            .map(|n| {
                serde_json::json!({
                    "name": n,
                    "browser_download_url": format!("https://example.test/dl/{n}"),
                })
            })
            .collect();
        serde_json::json!({
            "tag_name": tag,
            "html_url": "https://example.test/release",
            "assets": assets,
        })
        .to_string()
    }

    #[test]
    fn versions_parse_and_compare() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.16.0-rc1"), Some((0, 16, 0)));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("latest"), None);
        assert!(is_newer("0.17.0", "0.16.0"));
        assert!(is_newer("0.16.10", "0.16.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.16.0", "0.16.0"));
        assert!(!is_newer("0.15.0", "0.16.0"));
        assert!(!is_newer("nonsense", "0.16.0"));
    }

    #[test]
    fn an_older_or_equal_release_is_up_to_date() {
        let body = release_json("v0.16.0", &[]);
        assert_eq!(
            parse_latest(&body, "0.16.0", Some("macos-universal.zip")),
            Ok(Outcome::UpToDate)
        );
    }

    #[test]
    fn a_newer_release_picks_this_platforms_package_and_the_checksums() {
        let body = release_json(
            "v0.17.0",
            &[
                "osm-gpui-0.17.0-windows-x86_64.zip",
                "osm-gpui-0.17.0-macos-universal.zip",
                "SHA256SUMS",
            ],
        );
        let Ok(Outcome::Available(r)) = parse_latest(&body, "0.16.0", Some("macos-universal.zip"))
        else {
            panic!("expected an available release");
        };
        assert_eq!(r.version, "0.17.0");
        assert_eq!(r.package.name, "osm-gpui-0.17.0-macos-universal.zip");
        assert_eq!(
            r.checksums_url.as_deref(),
            Some("https://example.test/dl/SHA256SUMS")
        );
        assert_eq!(r.page_url, "https://example.test/release");
    }

    #[test]
    fn a_newer_release_without_this_platforms_package_says_so() {
        let body = release_json("v0.17.0", &["osm-gpui-0.17.0-windows-x86_64.zip"]);
        assert_eq!(
            parse_latest(&body, "0.16.0", Some("macos-universal.zip")),
            Ok(Outcome::NoPackage {
                version: "0.17.0".into(),
                page_url: "https://example.test/release".into()
            })
        );
        assert!(matches!(
            parse_latest(&body, "0.16.0", None),
            Ok(Outcome::NoPackage { .. })
        ));
    }

    #[test]
    fn garbage_release_data_is_an_error() {
        assert!(parse_latest("not json", "0.16.0", None).is_err());
        assert!(parse_latest("{}", "0.16.0", None).is_err());
        assert!(parse_latest(r#"{"tag_name":"nightly"}"#, "0.16.0", None).is_err());
    }

    #[test]
    fn checksums_are_found_by_file_name() {
        let sums = "AB12  osm-gpui-0.17.0-macos-universal.zip\ncd34 *other.zip\n";
        assert_eq!(
            checksum_for(sums, "osm-gpui-0.17.0-macos-universal.zip").as_deref(),
            Some("ab12")
        );
        assert_eq!(checksum_for(sums, "other.zip").as_deref(), Some("cd34"));
        assert_eq!(checksum_for(sums, "missing.zip"), None);
    }

    struct Scripted {
        responses: Mutex<Vec<(String, Vec<u8>)>>,
    }

    impl HttpClient for Scripted {
        fn request(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
            let r = self.responses.lock().unwrap();
            match r.iter().find(|(url, _)| *url == req.url) {
                Some((_, body)) => Ok(HttpResponse {
                    status: 200,
                    body: body.clone(),
                }),
                None => Err(HttpError::Transport(format!("unscripted {}", req.url))),
            }
        }
    }

    fn release_for(package_name: &str, sums_url: Option<&str>) -> Release {
        Release {
            version: "0.17.0".into(),
            page_url: "https://example.test/release".into(),
            package: Asset {
                name: package_name.into(),
                url: "https://example.test/dl/pkg".into(),
            },
            checksums_url: sums_url.map(String::from),
        }
    }

    #[test]
    fn download_returns_the_package_when_its_checksum_matches() {
        let package = b"package bytes".to_vec();
        let sums = format!("{}  pkg.zip\n", sha256_hex(&package));
        let http = Scripted {
            responses: Mutex::new(vec![
                (
                    "https://example.test/dl/SHA256SUMS".into(),
                    sums.into_bytes(),
                ),
                ("https://example.test/dl/pkg".into(), package.clone()),
            ]),
        };
        let release = release_for("pkg.zip", Some("https://example.test/dl/SHA256SUMS"));
        let got = download(&http, &release, &mut |_, _| true).unwrap();
        assert_eq!(got, package);
    }

    #[test]
    fn download_refuses_a_package_that_does_not_match() {
        let sums = format!("{}  pkg.zip\n", sha256_hex(b"what was published"));
        let http = Scripted {
            responses: Mutex::new(vec![
                (
                    "https://example.test/dl/SHA256SUMS".into(),
                    sums.into_bytes(),
                ),
                ("https://example.test/dl/pkg".into(), b"tampered".to_vec()),
            ]),
        };
        let release = release_for("pkg.zip", Some("https://example.test/dl/SHA256SUMS"));
        let err = download(&http, &release, &mut |_, _| true).unwrap_err();
        assert!(err.contains("checksum"), "{err}");
    }

    #[test]
    fn download_refuses_a_release_without_checksums() {
        let http = Scripted {
            responses: Mutex::new(vec![]),
        };
        let release = release_for("pkg.zip", None);
        assert!(download(&http, &release, &mut |_, _| true).is_err());
    }

    #[test]
    fn download_can_be_cancelled_from_the_progress_callback() {
        // The default `request_with_progress` reports once; `false` abandons it.
        let package = b"x".to_vec();
        let sums = format!("{}  pkg.zip\n", sha256_hex(&package));
        let http = Scripted {
            responses: Mutex::new(vec![
                (
                    "https://example.test/dl/SHA256SUMS".into(),
                    sums.into_bytes(),
                ),
                ("https://example.test/dl/pkg".into(), package),
            ]),
        };
        let release = release_for("pkg.zip", Some("https://example.test/dl/SHA256SUMS"));
        assert!(download(&http, &release, &mut |_, _| false).is_err());
    }

    #[test]
    fn the_bundle_is_found_from_the_executable_path() {
        let exe = Path::new("/Applications/osm-gpui.app/Contents/MacOS/osm-gpui");
        assert_eq!(
            bundle_of(exe),
            Some(PathBuf::from("/Applications/osm-gpui.app"))
        );
        assert_eq!(bundle_of(Path::new("/tmp/target/release/osm-gpui")), None);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("osm-gpui-update-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tar_gz_with(path: &str, contents: &[u8]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, path, contents).unwrap();
        let tar = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &tar).unwrap();
        gz.finish().unwrap()
    }

    fn zip_with(path: &str, contents: &[u8]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        w.start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut w, contents).unwrap();
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn linux_install_replaces_the_binary_and_makes_it_executable() {
        let dir = scratch("linux");
        let exe = dir.join("osm-gpui");
        std::fs::write(&exe, b"old").unwrap();
        let pkg = tar_gz_with("osm-gpui-0.17.0-linux-x86_64/osm-gpui", b"new binary");
        let installed = install_linux_binary(&pkg, &exe).unwrap();
        assert_eq!(installed.launch, exe);
        assert_eq!(std::fs::read(&exe).unwrap(), b"new binary");
        assert!(!dir.join("osm-gpui.new").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&exe).unwrap().permissions().mode() & 0o111,
                0o111
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_install_without_the_binary_leaves_the_old_one() {
        let dir = scratch("linux-missing");
        let exe = dir.join("osm-gpui");
        std::fs::write(&exe, b"old").unwrap();
        let pkg = tar_gz_with("osm-gpui-0.17.0-linux-x86_64/README.md", b"docs");
        assert!(install_linux_binary(&pkg, &exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_install_moves_the_old_exe_aside() {
        let dir = scratch("windows");
        let exe = dir.join("osm-gpui.exe");
        std::fs::write(&exe, b"old").unwrap();
        let pkg = zip_with("osm-gpui.exe", b"new exe");
        install_windows_exe(&pkg, &exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new exe");
        assert_eq!(std::fs::read(dir.join("osm-gpui.exe.old")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_install_of_a_bad_zip_leaves_the_old_exe() {
        let dir = scratch("windows-bad");
        let exe = dir.join("osm-gpui.exe");
        std::fs::write(&exe, b"old").unwrap();
        assert!(install_windows_exe(b"not a zip", &exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_install_swaps_the_whole_bundle() {
        let dir = scratch("macos");
        let make_app = |root: &Path, marker: &str| {
            let macos = root.join("osm-gpui.app/Contents/MacOS");
            std::fs::create_dir_all(&macos).unwrap();
            std::fs::write(macos.join("osm-gpui"), marker).unwrap();
            std::fs::write(root.join("osm-gpui.app/Contents/Info.plist"), marker).unwrap();
        };
        let installed = dir.join("installed");
        let built = dir.join("built");
        make_app(&installed, "old");
        make_app(&built, "new");
        let zip = dir.join("pkg.zip");
        let status = std::process::Command::new("ditto")
            .args(["-c", "-k", "--keepParent"])
            .arg(built.join("osm-gpui.app"))
            .arg(&zip)
            .status()
            .unwrap();
        assert!(status.success());

        let bundle = installed.join("osm-gpui.app");
        let got = install_macos_bundle(&std::fs::read(&zip).unwrap(), &bundle).unwrap();
        assert_eq!(got.launch, bundle);
        assert_eq!(
            std::fs::read_to_string(bundle.join("Contents/MacOS/osm-gpui")).unwrap(),
            "new"
        );
        assert!(!installed.join(".osm-gpui-update").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_install_of_a_bad_package_keeps_the_old_bundle() {
        let dir = scratch("macos-bad");
        let bundle = dir.join("osm-gpui.app");
        std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        std::fs::write(bundle.join("Contents/MacOS/osm-gpui"), "old").unwrap();
        assert!(install_macos_bundle(b"not a zip", &bundle).is_err());
        assert_eq!(
            std::fs::read_to_string(bundle.join("Contents/MacOS/osm-gpui")).unwrap(),
            "old"
        );
        assert!(!dir.join(".osm-gpui-update").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
