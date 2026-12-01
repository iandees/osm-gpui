//! JOSM-compatible "Remote Control": a tiny HTTP server on `127.0.0.1:8111`
//! so the "Edit in JOSM" buttons of openstreetmap.org, Osmose, MapRoulette,
//! the Tasking Manager and similar sites open in this editor.
//!
//! The protocol is the public one documented at
//! <https://josm.openstreetmap.de/wiki/Help/RemoteControlCommands>. Supported:
//!
//! - `/version`: protocol version and application name, as JSON.
//! - `/load_and_zoom?left&right&top&bottom[&select=...]`: download the area,
//!   zoom to it and optionally select objects.
//! - `/load_object?objects=n1,w2,r3[&relation_members=true]`: download the
//!   objects (a way with its nodes) and zoom to them.
//! - `/zoom?left&right&top&bottom[&select=...]`: zoom without downloading.
//!
//! Anything that would read local files, fetch arbitrary URLs or create
//! data on request (`/import`, `/open_file`, `/load_data`, `/add_node`,
//! `/add_way`, `/imagery`) is deliberately not implemented: any web page can
//! send a request to localhost, so those would need a consent prompt first.
//!
//! This module has no GUI code. [`route`] turns a request into a reply plus an
//! optional [`Command`]; [`spawn`] runs the listener on its own thread and
//! hands commands to the app through a [`CommandQueue`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::coordinates::GeoBounds;
use crate::selection::FeatureKind;

/// The port JOSM listens on, and so the one web pages probe.
pub const PORT: u16 = 8111;
/// Protocol version reported by `/version`.
pub const PROTOCOL_MAJOR: u32 = 1;
pub const PROTOCOL_MINOR: u32 = 8;

/// Longest request line (path and query) accepted.
const MAX_URL_LEN: usize = 8 * 1024;
/// Most objects one `select` or `objects` parameter may name.
pub const MAX_OBJECTS: usize = 200;
/// A bounding box wider or taller than this many degrees is refused outright;
/// the server's own maximum area is checked when the download starts.
const MAX_SPAN_DEGREES: f64 = 10.0;
/// Commands waiting for the UI thread; further ones are answered with 503.
const MAX_QUEUED: usize = 16;

/// One OSM object named by a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjRef {
    pub kind: FeatureKind,
    pub id: i64,
}

/// What a request asks the app to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    LoadAndZoom {
        bounds: GeoBounds,
        select: Vec<ObjRef>,
    },
    LoadObject {
        objects: Vec<ObjRef>,
        relation_members: bool,
    },
    Zoom {
        bounds: GeoBounds,
        select: Vec<ObjRef>,
    },
}

/// An HTTP reply, before the CORS headers every reply gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

impl Reply {
    fn text(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8",
            body: body.into(),
        }
    }

    fn ok() -> Self {
        Self::text(200, "OK\r\n")
    }
}

/// The outcome of routing one request.
#[derive(Debug, Clone, PartialEq)]
pub struct Routed {
    pub reply: Reply,
    /// Work for the UI thread, to be sent only if `reply` is a success.
    pub command: Option<Command>,
}

impl Routed {
    fn reply(reply: Reply) -> Self {
        Self {
            reply,
            command: None,
        }
    }

    fn bad(message: impl Into<String>) -> Self {
        Self::reply(Reply::text(400, message))
    }
}

/// Decode a query string into `(key, value)` pairs (percent-decoding, `+` as
/// a space). Pairs that do not decode as UTF-8 are dropped.
fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let dec = |s: &str| {
                urlencoding::decode(&s.replace('+', " "))
                    .ok()
                    .map(|c| c.into_owned())
            };
            Some((dec(k)?, dec(v)?))
        })
        .collect()
}

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// `left`, `right`, `top` and `bottom` as a bounding box.
fn parse_bounds(params: &[(String, String)]) -> Result<GeoBounds, String> {
    let get = |name: &str| -> Result<f64, String> {
        let raw =
            param(params, name).ok_or_else(|| format!("Mandatory parameter '{name}' missing"))?;
        let v: f64 = raw
            .trim()
            .parse()
            .map_err(|_| format!("Parameter '{name}' is not a number"))?;
        if v.is_finite() {
            Ok(v)
        } else {
            Err(format!("Parameter '{name}' is not a number"))
        }
    };
    let (left, right, top, bottom) = (get("left")?, get("right")?, get("top")?, get("bottom")?);
    if !(-90.0..=90.0).contains(&top) || !(-90.0..=90.0).contains(&bottom) {
        return Err("Latitude out of range".into());
    }
    if !(-180.0..=180.0).contains(&left) || !(-180.0..=180.0).contains(&right) {
        return Err("Longitude out of range".into());
    }
    if left > right || bottom > top {
        return Err("The bounding box is inverted (left > right or bottom > top)".into());
    }
    if right - left > MAX_SPAN_DEGREES || top - bottom > MAX_SPAN_DEGREES {
        return Err("The bounding box is too large".into());
    }
    Ok(GeoBounds::new(bottom, top, left, right))
}

/// One object reference: `n123`, `node123`, `w4`, `way4`, `r5` or
/// `relation5`. Only positive ids exist on a server.
pub fn parse_obj_ref(text: &str) -> Option<ObjRef> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_digit())?;
    let (prefix, digits) = text.split_at(split);
    let kind = match prefix {
        "n" | "node" => FeatureKind::Node,
        "w" | "way" => FeatureKind::Way,
        "r" | "relation" => FeatureKind::Relation,
        _ => return None,
    };
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id: i64 = digits.parse().ok()?;
    (id > 0).then_some(ObjRef { kind, id })
}

/// A comma-separated list of object references, without duplicates.
pub fn parse_obj_list(text: &str) -> Result<Vec<ObjRef>, String> {
    let mut out: Vec<ObjRef> = Vec::new();
    for part in text.split(',').filter(|p| !p.trim().is_empty()) {
        let obj =
            parse_obj_ref(part).ok_or_else(|| format!("Invalid object reference '{part}'"))?;
        if !out.contains(&obj) {
            out.push(obj);
        }
        if out.len() > MAX_OBJECTS {
            return Err(format!("Too many objects (at most {MAX_OBJECTS})"));
        }
    }
    Ok(out)
}

fn is_true(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

/// The version document `/version` answers with.
pub fn version_json() -> String {
    serde_json::json!({
        "protocolversion": { "major": PROTOCOL_MAJOR, "minor": PROTOCOL_MINOR },
        "application": "osm-gpui",
        "version": crate::version::VERSION,
    })
    .to_string()
}

/// Is `host` (a `Host` header value) this machine's loopback? A request that
/// reached us through a rebound DNS name carries that name instead.
fn host_is_loopback(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    matches!(
        name.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

/// Commands JOSM has that this editor does not carry out, on purpose.
const DECLINED: &[&str] = &[
    "import",
    "open_file",
    "load_data",
    "add_node",
    "add_way",
    "imagery",
    "loadurl",
];

/// Route one request. `url` is the request target (path and query) and
/// `host` the `Host` header, if any.
pub fn route(method: &str, url: &str, host: Option<&str>) -> Routed {
    if url.len() > MAX_URL_LEN {
        return Routed::reply(Reply::text(414, "Request too long"));
    }
    if host.is_some_and(|h| !host_is_loopback(h)) {
        return Routed::reply(Reply::text(403, "Forbidden"));
    }
    let method_ok = method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD");
    if !method_ok {
        return Routed::reply(Reply::text(405, "Method not allowed"));
    }
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let command = path.trim_matches('/');
    let params = parse_query(query);

    match command {
        "" => Routed::reply(Reply::text(
            200,
            "osm-gpui remote control. Commands: version, load_and_zoom, load_object, zoom\r\n",
        )),
        "version" => Routed::reply(Reply {
            status: 200,
            content_type: "application/json",
            body: version_json(),
        }),
        "load_and_zoom" | "zoom" => {
            let bounds = match parse_bounds(&params) {
                Ok(b) => b,
                Err(e) => return Routed::bad(e),
            };
            let select = match param(&params, "select").map(parse_obj_list).transpose() {
                Ok(s) => s.unwrap_or_default(),
                Err(e) => return Routed::bad(e),
            };
            let command = if command == "zoom" {
                Command::Zoom { bounds, select }
            } else {
                Command::LoadAndZoom { bounds, select }
            };
            Routed {
                reply: Reply::ok(),
                command: Some(command),
            }
        }
        "load_object" => {
            let Some(list) = param(&params, "objects") else {
                return Routed::bad("Mandatory parameter 'objects' missing");
            };
            let objects = match parse_obj_list(list) {
                Ok(o) if !o.is_empty() => o,
                Ok(_) => return Routed::bad("No objects given"),
                Err(e) => return Routed::bad(e),
            };
            Routed {
                reply: Reply::ok(),
                command: Some(Command::LoadObject {
                    objects,
                    relation_members: is_true(param(&params, "relation_members")),
                }),
            }
        }
        c if DECLINED.contains(&c) => Routed::reply(Reply::text(
            501,
            format!("The '{c}' command is not supported by this application\r\n"),
        )),
        _ => Routed::reply(Reply::text(400, "Unknown command")),
    }
}

/// Commands waiting for the UI thread.
#[derive(Debug, Default)]
pub struct CommandQueue {
    pending: Mutex<VecDeque<Command>>,
}

impl CommandQueue {
    /// Queue `command`; `false` when too many are already waiting.
    pub fn push(&self, command: Command) -> bool {
        let mut q = self.pending.lock().unwrap();
        if q.len() >= MAX_QUEUED {
            return false;
        }
        q.push_back(command);
        true
    }

    /// Everything queued so far, oldest first.
    pub fn take(&self) -> Vec<Command> {
        self.pending.lock().unwrap().drain(..).collect()
    }
}

/// Where the listener stands, for the Settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerStatus {
    /// Switched off in Settings.
    Off,
    /// Accepting requests.
    Listening,
    /// Another program (likely JOSM) holds the port; retrying.
    PortInUse,
}

static STATUS: AtomicU8 = AtomicU8::new(0);

pub fn status() -> ServerStatus {
    match STATUS.load(Ordering::Relaxed) {
        1 => ServerStatus::Listening,
        2 => ServerStatus::PortInUse,
        _ => ServerStatus::Off,
    }
}

fn set_status(s: ServerStatus) {
    STATUS.store(s as u8, Ordering::Relaxed);
}

fn header(name: &str, value: &str) -> tiny_http::Header {
    tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static header")
}

/// Answer `request`: preflights get the CORS headers alone, everything else is
/// routed and a successful command is handed to `submit`.
fn handle(request: tiny_http::Request, submit: &dyn Fn(Command) -> bool) {
    let method = request.method().as_str().to_string();
    let url = request.url().to_string();
    let host = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Host"))
        .map(|h| h.value.as_str().to_string());

    let (reply, head_only) = if method.eq_ignore_ascii_case("OPTIONS") {
        // The browser's preflight (including for Private Network Access).
        // Only loopback hosts are answered.
        if host.as_deref().is_some_and(|h| !host_is_loopback(h)) {
            (Reply::text(403, "Forbidden"), false)
        } else {
            (Reply::text(204, ""), false)
        }
    } else {
        let routed = route(&method, &url, host.as_deref());
        let mut reply = routed.reply;
        if let Some(command) = routed.command {
            if !submit(command) {
                reply = Reply::text(503, "Busy, try again\r\n");
            }
        }
        (reply, method.eq_ignore_ascii_case("HEAD"))
    };

    let body = if head_only { String::new() } else { reply.body };
    let response = tiny_http::Response::from_string(body)
        .with_status_code(reply.status)
        .with_header(header("Content-Type", reply.content_type))
        .with_header(header("Access-Control-Allow-Origin", "*"))
        .with_header(header("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS"))
        .with_header(header("Access-Control-Allow-Headers", "*"))
        .with_header(header("Access-Control-Allow-Private-Network", "true"))
        .with_header(header("Access-Control-Max-Age", "600"))
        .with_header(header("Cache-Control", "no-store"));
    let _ = request.respond(response);
}

/// Accept requests on `server` until it fails. Used by the tests; [`spawn`]
/// interleaves the same call with checking the setting.
fn serve_once(
    server: &tiny_http::Server,
    wait: Duration,
    submit: &dyn Fn(Command) -> bool,
) -> Result<(), ()> {
    match server.recv_timeout(wait) {
        Ok(Some(request)) => {
            handle(request, submit);
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(_) => Err(()),
    }
}

/// Run the listener on a background thread for the life of the process.
///
/// While `enabled()` is true it keeps `addr` bound (retrying every few
/// seconds when the port is taken, e.g. by JOSM); when it turns false the
/// socket is closed. `submit` receives each valid command and returns
/// `false` when it cannot take it.
pub fn spawn(
    addr: String,
    enabled: impl Fn() -> bool + Send + 'static,
    submit: impl Fn(Command) -> bool + Send + 'static,
) {
    let _ = std::thread::Builder::new()
        .name("remote-control".into())
        .spawn(move || {
            let mut server: Option<tiny_http::Server> = None;
            let mut retry_at = Instant::now();
            let mut announced_busy = false;
            loop {
                if !enabled() {
                    if server.take().is_some() {
                        eprintln!("remote control: stopped");
                    }
                    announced_busy = false;
                    set_status(ServerStatus::Off);
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                let Some(s) = server.as_ref() else {
                    if Instant::now() >= retry_at {
                        match tiny_http::Server::http(addr.as_str()) {
                            Ok(s) => {
                                eprintln!("remote control: listening on {addr}");
                                server = Some(s);
                                set_status(ServerStatus::Listening);
                                announced_busy = false;
                            }
                            Err(e) => {
                                if !announced_busy {
                                    eprintln!("remote control: cannot listen on {addr}: {e}");
                                    announced_busy = true;
                                }
                                set_status(ServerStatus::PortInUse);
                                retry_at = Instant::now() + Duration::from_secs(5);
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                };
                if serve_once(s, Duration::from_millis(250), &submit).is_err() {
                    server = None;
                    retry_at = Instant::now() + Duration::from_secs(5);
                }
            }
        });
}

/// Read a whole HTTP response from `stream` (for the tests).
#[cfg(test)]
fn read_all(mut stream: std::net::TcpStream) -> String {
    use std::io::Read;
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::prelude::v1::test;
    use std::sync::Arc;

    fn get(url: &str) -> Routed {
        route("GET", url, Some("127.0.0.1:8111"))
    }

    #[test]
    fn version_is_json_with_protocol_1_8() {
        let r = get("/version");
        assert_eq!(r.reply.status, 200);
        assert_eq!(r.reply.content_type, "application/json");
        let v: serde_json::Value = serde_json::from_str(&r.reply.body).unwrap();
        assert_eq!(v["protocolversion"]["major"], 1);
        assert_eq!(v["protocolversion"]["minor"], 8);
        assert_eq!(v["application"], "osm-gpui");
        assert!(r.command.is_none());
    }

    #[test]
    fn load_and_zoom_parses_bounds_and_select() {
        let r = get("/load_and_zoom?left=-0.5&right=0.5&top=51.6&bottom=51.4&select=way123,n4,relation5&new_layer=false");
        assert_eq!(r.reply.status, 200);
        assert_eq!(r.reply.body, "OK\r\n");
        assert_eq!(
            r.command,
            Some(Command::LoadAndZoom {
                bounds: GeoBounds::new(51.4, 51.6, -0.5, 0.5),
                select: vec![
                    ObjRef {
                        kind: FeatureKind::Way,
                        id: 123
                    },
                    ObjRef {
                        kind: FeatureKind::Node,
                        id: 4
                    },
                    ObjRef {
                        kind: FeatureKind::Relation,
                        id: 5
                    },
                ],
            })
        );
    }

    #[test]
    fn query_values_are_percent_decoded() {
        let r = get("/zoom?left=1&right=1.1&top=2.1&bottom=2&select=w%31%32");
        assert!(matches!(
            r.command,
            Some(Command::Zoom { ref select, .. }) if select.len() == 1 && select[0].id == 12
        ));
    }

    #[test]
    fn bad_bounds_are_rejected_without_a_command() {
        for url in [
            "/load_and_zoom",
            "/load_and_zoom?left=a&right=1&top=1&bottom=0",
            "/load_and_zoom?left=1&right=0&top=1&bottom=0",
            "/load_and_zoom?left=0&right=1&top=0&bottom=1",
            "/load_and_zoom?left=0&right=1&top=91&bottom=0",
            "/load_and_zoom?left=-181&right=1&top=1&bottom=0",
            "/load_and_zoom?left=NaN&right=1&top=1&bottom=0",
            "/load_and_zoom?left=0&right=50&top=1&bottom=0",
            "/zoom?left=0&right=1&top=1",
        ] {
            let r = get(url);
            assert_eq!(r.reply.status, 400, "{url}");
            assert!(r.command.is_none(), "{url}");
        }
    }

    #[test]
    fn a_point_is_a_valid_zoom_target() {
        let r = get("/zoom?left=5&right=5&top=6&bottom=6");
        assert!(matches!(r.command, Some(Command::Zoom { .. })));
    }

    #[test]
    fn load_object_parses_objects_and_flag() {
        let r = get("/load_object?objects=n1,w2,r3&relation_members=true");
        assert_eq!(
            r.command,
            Some(Command::LoadObject {
                objects: vec![
                    ObjRef {
                        kind: FeatureKind::Node,
                        id: 1
                    },
                    ObjRef {
                        kind: FeatureKind::Way,
                        id: 2
                    },
                    ObjRef {
                        kind: FeatureKind::Relation,
                        id: 3
                    },
                ],
                relation_members: true,
            })
        );
        let r = get("/load_object?objects=n1");
        assert!(matches!(
            r.command,
            Some(Command::LoadObject {
                relation_members: false,
                ..
            })
        ));
    }

    #[test]
    fn load_object_rejects_bad_lists() {
        for url in [
            "/load_object",
            "/load_object?objects=",
            "/load_object?objects=x5",
            "/load_object?objects=n0",
            "/load_object?objects=n-3",
            "/load_object?objects=n12v2",
            "/load_object?objects=n1,,w",
        ] {
            let r = get(url);
            assert_eq!(r.reply.status, 400, "{url}");
            assert!(r.command.is_none(), "{url}");
        }
    }

    #[test]
    fn object_lists_are_deduplicated_and_capped() {
        assert_eq!(parse_obj_list("n1,n1,node1").unwrap().len(), 1);
        let many: Vec<String> = (1..=MAX_OBJECTS + 1).map(|i| format!("n{i}")).collect();
        assert!(parse_obj_list(&many.join(",")).is_err());
        let ok: Vec<String> = (1..=MAX_OBJECTS).map(|i| format!("n{i}")).collect();
        assert_eq!(parse_obj_list(&ok.join(",")).unwrap().len(), MAX_OBJECTS);
    }

    #[test]
    fn dangerous_commands_are_declined() {
        for c in [
            "import?url=http://x/y.osm",
            "open_file?filename=/etc/passwd",
            "load_data?data=x",
            "add_node?lat=1&lon=1",
            "add_way?way=1,1;2,2",
            "imagery?url=x",
        ] {
            let r = get(&format!("/{c}"));
            assert_eq!(r.reply.status, 501, "{c}");
            assert!(r.command.is_none());
        }
    }

    #[test]
    fn unknown_command_and_method_and_host() {
        assert_eq!(get("/nope").reply.status, 400);
        assert_eq!(route("POST", "/version", None).reply.status, 405);
        assert_eq!(
            route("GET", "/version", Some("evil.example:8111"))
                .reply
                .status,
            403
        );
        assert_eq!(
            route("GET", "/version", Some("localhost:8111"))
                .reply
                .status,
            200
        );
        assert_eq!(
            route("GET", "/version", Some("[::1]:8111")).reply.status,
            200
        );
        assert_eq!(route("GET", "/version", None).reply.status, 200);
        let long = format!("/zoom?select={}", "n".repeat(MAX_URL_LEN));
        assert_eq!(get(&long).reply.status, 414);
    }

    #[test]
    fn queue_is_bounded() {
        let q = CommandQueue::default();
        let cmd = Command::LoadObject {
            objects: vec![],
            relation_members: false,
        };
        for _ in 0..MAX_QUEUED {
            assert!(q.push(cmd.clone()));
        }
        assert!(!q.push(cmd));
        assert_eq!(q.take().len(), MAX_QUEUED);
        assert!(q.take().is_empty());
    }

    fn request(
        server: &Arc<tiny_http::Server>,
        raw: &str,
        submit: &dyn Fn(Command) -> bool,
    ) -> String {
        let addr = server.server_addr().to_ip().unwrap();
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        stream.write_all(raw.as_bytes()).unwrap();
        // The client socket is closed by the server (Connection: close).
        serve_once(server, Duration::from_secs(5), submit).unwrap();
        read_all(stream)
    }

    #[test]
    fn server_answers_with_cors_and_private_network_headers() {
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
        let seen = Mutex::new(Vec::new());
        let submit = |c: Command| {
            seen.lock().unwrap().push(c);
            true
        };

        let pre = request(
            &server,
            "OPTIONS /load_and_zoom HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://www.openstreetmap.org\r\nAccess-Control-Request-Private-Network: true\r\nConnection: close\r\n\r\n",
            &submit,
        );
        let lower = pre.to_ascii_lowercase();
        assert!(pre.starts_with("HTTP/1.1 204"), "{pre}");
        assert!(lower.contains("access-control-allow-origin: *"));
        assert!(lower.contains("access-control-allow-private-network: true"));
        assert!(seen.lock().unwrap().is_empty());

        let version = request(
            &server,
            "GET /version HTTP/1.1\r\nHost: localhost:8111\r\nConnection: close\r\n\r\n",
            &submit,
        );
        assert!(version.starts_with("HTTP/1.1 200"), "{version}");
        assert!(version
            .to_ascii_lowercase()
            .contains("access-control-allow-origin: *"));
        assert!(version.contains("\"protocolversion\""));

        let load = request(
            &server,
            "GET /load_object?objects=n1 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            &submit,
        );
        assert!(load.starts_with("HTTP/1.1 200"), "{load}");
        assert_eq!(seen.lock().unwrap().len(), 1);

        let rebind = request(
            &server,
            "GET /load_object?objects=n1 HTTP/1.1\r\nHost: attacker.example\r\nConnection: close\r\n\r\n",
            &submit,
        );
        assert!(rebind.starts_with("HTTP/1.1 403"), "{rebind}");
        assert_eq!(seen.lock().unwrap().len(), 1);

        let busy = request(
            &server,
            "GET /load_object?objects=n1 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            &|_| false,
        );
        assert!(busy.starts_with("HTTP/1.1 503"), "{busy}");
    }
}
