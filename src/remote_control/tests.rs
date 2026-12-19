use super::consent::{Answer, Broker};
use super::files::TestDir;
use super::*;
use std::io::{Read, Write};
use std::path::Path;
use std::prelude::v1::test;
use std::sync::atomic::AtomicBool;

fn get(url: &str) -> Routed {
    route("GET", url, Some("127.0.0.1:8111"))
}

/// The command a request routes to.
fn cmd(url: &str) -> Command {
    get(url)
        .command
        .unwrap_or_else(|| panic!("no command for {url}"))
}

fn perms(url: &str) -> Vec<Permission> {
    cmd(url).permissions()
}

/// Every one of `urls` is a malformed request: 400 and nothing to carry out.
fn assert_rejected(urls: &[&str]) {
    for url in urls {
        let r = get(url);
        assert_eq!(r.reply.status, 400, "{url}");
        assert!(r.command.is_none(), "{url}");
    }
}

fn obj(kind: FeatureKind, id: i64, version: Option<u32>) -> ObjRef {
    ObjRef { kind, id, version }
}

fn n(id: i64) -> ObjRef {
    obj(FeatureKind::Node, id, None)
}

fn nv(id: i64, version: u32) -> ObjRef {
    obj(FeatureKind::Node, id, Some(version))
}

fn w(id: i64) -> ObjRef {
    obj(FeatureKind::Way, id, None)
}

fn wv(id: i64, version: u32) -> ObjRef {
    obj(FeatureKind::Way, id, Some(version))
}

fn rel(id: i64) -> ObjRef {
    obj(FeatureKind::Relation, id, None)
}

fn tag(k: &str, v: Option<&str>) -> TagChange {
    (k.to_string(), v.map(str::to_string))
}

const BBOX: &str = "left=1&right=1.1&top=2.1&bottom=2";

// ----- version, root ------------------------------------------------------

#[test]
fn version_is_json_lists_the_commands_and_answers_jsonp() {
    let r = get("/version");
    assert_eq!(r.reply.status, 200);
    assert_eq!(r.reply.content_type, "application/json");
    assert!(r.command.is_none());
    let v: serde_json::Value = serde_json::from_str(&r.reply.body).unwrap();
    assert_eq!(v["protocolversion"]["major"], 1);
    assert_eq!(v["protocolversion"]["minor"], 8);
    assert_eq!(v["application"], "osm-gpui");
    assert!(v["osm_server"].is_string());
    assert_eq!(v["commands"], serde_json::json!(COMMANDS));
    // Whatever /version lists is routed.
    for c in COMMANDS {
        assert_ne!(get(&format!("/{c}")).reply.body, "Unknown command", "{c}");
    }

    let r = get("/version?jsonp=checkJOSM");
    assert_eq!(
        r.reply.content_type,
        "application/javascript; charset=utf-8"
    );
    let json = r.reply.body.strip_prefix("checkJOSM(").unwrap();
    let v: serde_json::Value = serde_json::from_str(json.strip_suffix(");").unwrap()).unwrap();
    assert_eq!(v["protocolversion"]["major"], 1);
    // Empty means none.
    assert_eq!(
        get("/version?jsonp=").reply.content_type,
        "application/json"
    );
}

#[test]
fn an_unsafe_jsonp_callback_is_a_400_without_the_document() {
    for cb in ["a(1)%3Bx", "%3C%2Fscript%3E", "alert(1)", "1abc"] {
        let r = get(&format!("/version?jsonp={cb}"));
        assert_eq!(r.reply.status, 400, "{cb}");
        assert!(!r.reply.body.contains("protocolversion"), "{cb}");
    }
}

// ----- load_and_zoom, zoom, load_object -----------------------------------

#[test]
fn load_and_zoom_and_zoom_parse_bounds_select_and_zoom_mode() {
    let r = get(&format!(
        "/load_and_zoom?{BBOX}&select=way123,n4,relation5&new_layer=false"
    ));
    assert_eq!((r.reply.status, r.reply.body.as_str()), (200, "OK\r\n"));
    let Some(Command::LoadAndZoom {
        bounds,
        select,
        zoom_mode,
        extras,
    }) = r.command
    else {
        panic!("expected load_and_zoom");
    };
    assert_eq!(bounds, GeoBounds::new(2.0, 2.1, 1.0, 1.1));
    assert_eq!(select.objects, vec![w(123), n(4), rel(5)]);
    assert_eq!(zoom_mode, ZoomMode::Selection);
    assert_eq!(extras.layer.new_layer, Some(false));

    // Versions and currentselection; `select` is percent-decoded.
    let Command::Zoom { select, .. } = cmd(&format!(
        "/zoom?{BBOX}&select=n12v2,way3V4,currentselection,r5,w%31%32"
    )) else {
        panic!("expected zoom");
    };
    assert_eq!(select.objects, vec![nv(12, 2), wv(3, 4), rel(5), w(12)]);
    assert!(select.keep_current && !select.is_empty());

    let mode = |q: &str| match cmd(&format!("/load_and_zoom?{BBOX}{q}")) {
        Command::LoadAndZoom { zoom_mode, .. } => zoom_mode,
        _ => unreachable!(),
    };
    assert_eq!(mode(""), ZoomMode::Selection);
    assert_eq!(mode("&zoom_mode=download"), ZoomMode::Download);
    assert_eq!(mode("&zoom_mode=Selection"), ZoomMode::Selection);
    assert_eq!(mode("&zoom_mode=other"), ZoomMode::Selection);

    // A point is a valid zoom target.
    assert!(matches!(
        cmd("/zoom?left=5&right=5&top=6&bottom=6"),
        Command::Zoom { .. }
    ));
}

#[test]
fn bad_bounds_are_rejected_without_a_command() {
    assert_rejected(&[
        "/load_and_zoom",
        "/load_and_zoom?left=a&right=1&top=1&bottom=0",
        "/load_and_zoom?left=1&right=0&top=1&bottom=0",
        "/load_and_zoom?left=0&right=1&top=0&bottom=1",
        "/load_and_zoom?left=0&right=1&top=91&bottom=0",
        "/load_and_zoom?left=-181&right=1&top=1&bottom=0",
        "/load_and_zoom?left=NaN&right=1&top=1&bottom=0",
        "/load_and_zoom?left=0&right=50&top=1&bottom=0",
        "/zoom?left=0&right=1&top=1",
    ]);
}

#[test]
fn new_layer_and_layer_name_route_the_data() {
    let layer = |q: &str| match cmd(&format!("/load_object?objects=n1&{q}")) {
        Command::LoadObject { extras, .. } => extras.layer,
        _ => unreachable!(),
    };
    let l = layer("new_layer=true&layer_name=Task%20%2312");
    assert_eq!(l.new_layer, Some(true));
    assert_eq!(l.layer_name.as_deref(), Some("Task #12"));
    // Absent, not a boolean, or a blank name: the command's own default.
    assert_eq!(layer("x=1"), LayerOpts::default());
    assert_eq!(
        layer("new_layer=maybe&layer_name=%20"),
        LayerOpts::default()
    );

    // (new_layer, layer_name, default for the command) -> where it goes.
    let named = |name: &str| LayerTarget::New(Some(name.to_string()));
    let rows = [
        (None, None, false, LayerTarget::Active),
        (None, None, true, LayerTarget::New(None)),
        (Some(true), None, false, LayerTarget::New(None)),
        (Some(false), None, true, LayerTarget::Active),
        // The name only matters for a new layer.
        (None, Some("X"), false, LayerTarget::Active),
        (Some(true), Some("X"), false, named("X")),
        (None, Some("X"), true, named("X")),
        (Some(false), Some("X"), true, LayerTarget::Active),
    ];
    for (new_layer, name, default_new, expected) in rows {
        let opts = LayerOpts {
            new_layer,
            layer_name: name.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(opts.target(default_new), expected, "{opts:?}");
    }
}

#[test]
fn addtags_changeset_hints_and_search_are_parsed() {
    let Command::LoadAndZoom { extras, .. } = cmd(&format!(
        "/load_and_zoom?{BBOX}&select=w5&addtags=highway%3Dpath%7Cname%3D%20A%3DB%20%7Cnote%3D&changeset_comment=Fix%20%23hot&changeset_source=Bing&changeset_hashtags=%23tm%3B%23hot&search=highway%3Dpath"
    )) else {
        panic!("expected load_and_zoom");
    };
    assert_eq!(
        extras.addtags,
        vec![
            tag("highway", Some("path")),
            tag("name", Some("A=B")),
            tag("note", None)
        ]
    );
    assert_eq!(extras.changeset.comment.as_deref(), Some("Fix #hot"));
    assert_eq!(extras.changeset.source.as_deref(), Some("Bing"));
    assert_eq!(extras.changeset.hashtags, vec!["#tm", "#hot"]);
    assert_eq!(extras.search.as_deref(), Some("highway=path"));

    // `changeset_tags` uses the addtags syntax.
    let Command::LoadObject { extras, .. } =
        cmd("/load_object?objects=n1&changeset_tags=comment%3DFrom%20tags%7Csource%3DSurvey")
    else {
        panic!("expected load_object");
    };
    assert_eq!(extras.changeset.comment.as_deref(), Some("From tags"));
    assert_eq!(extras.changeset.source.as_deref(), Some("Survey"));

    assert_rejected(&[
        "/load_object?objects=n1&addtags=novalue",
        "/load_object?objects=n1&changeset_tags=broken",
        "/load_object?objects=n1&search=%22unterminated",
    ]);
}

#[test]
fn load_object_parses_objects_flags_and_versions() {
    assert_eq!(
        cmd("/load_object?objects=n1,w2,r3&relation_members=true&referrers=true"),
        Command::LoadObject {
            objects: vec![n(1), w(2), rel(3)],
            relation_members: true,
            extras: Extras::default(),
        }
    );
    let Command::LoadObject {
        objects,
        relation_members,
        ..
    } = cmd("/load_object?objects=n12v2,w3v1")
    else {
        panic!("expected load_object");
    };
    assert_eq!(
        (objects, relation_members),
        (vec![nv(12, 2), wv(3, 1)], false)
    );
    assert_rejected(&[
        "/load_object",
        "/load_object?objects=",
        "/load_object?objects=x5",
        "/load_object?objects=n0",
        "/load_object?objects=n-3",
        "/load_object?objects=n12v",
        "/load_object?objects=n12vx",
        "/load_object?objects=n12x2",
        "/load_object?objects=n1,,w",
    ]);
}

#[test]
fn object_lists_are_deduplicated_and_capped() {
    assert_eq!(parse_obj_list("n1,n1,node1").unwrap().len(), 1);
    // Another version of the same object is another request.
    assert_eq!(
        parse_obj_list("n1,n1v3,n1v3").unwrap(),
        vec![n(1), nv(1, 3)]
    );
    assert!(parse_obj_list("n1v0").is_err());
    let list = |count: usize| {
        (1..=count)
            .map(|i| format!("n{i}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    assert!(parse_obj_list(&list(MAX_OBJECTS + 1)).is_err());
    assert_eq!(
        parse_obj_list(&list(MAX_OBJECTS)).unwrap().len(),
        MAX_OBJECTS
    );
}

// ----- the commands that need consent -------------------------------------

#[test]
fn import_takes_the_url_to_the_end_of_the_query_and_decodes_it() {
    let Command::Import { url, extras } = cmd("/import?new_layer=true&layer_name=Boundary&layer_locked=true&download_policy=never&upload_policy=never&url=https://tm.example/api/xml/?tasks=1&b=2") else {
        panic!("expected import");
    };
    assert_eq!(url, "https://tm.example/api/xml/?tasks=1&b=2");
    assert_eq!(extras.layer.new_layer, Some(true));
    assert_eq!(extras.layer.layer_name.as_deref(), Some("Boundary"));
    // As `encodeURIComponent` writes it (Tasking Manager, MapRoulette).
    let Command::Import { url, .. } =
        cmd("/import?new_layer=true&url=https%3A%2F%2Ftm.example%2Fapi%2Fxml%2F%3Ftasks%3D1%2C2")
    else {
        panic!("expected import");
    };
    assert_eq!(url, "https://tm.example/api/xml/?tasks=1,2");
    // Only http and https addresses.
    assert_rejected(&[
        "/import",
        "/import?url=",
        "/import?url=file:///etc/passwd",
        "/import?url=javascript:alert(1)",
        "/import?new_layer=true",
    ]);
}

#[test]
fn join_live_session_takes_a_session_link_and_asks_first() {
    let url = "https://live.mapki.com/s/abcdef0123456789";
    assert_eq!(
        cmd(&format!("/join_live_session?url={url}")),
        Command::JoinLiveSession { url: url.into() }
    );
    // As `encodeURIComponent` writes it.
    assert_eq!(
        cmd("/join_live_session?url=http%3A%2F%2F127.0.0.1%3A8787%2Fs%2Fabcdef0123456789"),
        Command::JoinLiveSession {
            url: "http://127.0.0.1:8787/s/abcdef0123456789".into()
        }
    );
    // It shares what the mapper does with a server: never without asking.
    assert_eq!(
        perms(&format!("/join_live_session?url={url}")),
        vec![Permission::JoinLiveSession]
    );
    assert_rejected(&[
        "/join_live_session",
        "/join_live_session?url=",
        "/join_live_session?url=https://example.com/",
        "/join_live_session?url=javascript:alert(1)",
        "/join_live_session?url=https://live.mapki.com/s/x",
    ]);
}

#[test]
fn open_file_checks_the_name_but_not_the_disk() {
    assert_eq!(
        cmd("/open_file?filename=/tmp/not-there-at-all.osm"),
        Command::OpenFile {
            path: PathBuf::from("/tmp/not-there-at-all.osm"),
            extras: Extras::default(),
        }
    );
    assert_rejected(&[
        "/open_file",
        "/open_file?filename=/etc/passwd",
        "/open_file?filename=relative.osm",
        "/open_file?filename=",
    ]);
}

#[test]
fn load_data_takes_inline_xml_up_to_its_own_length_limit() {
    let xml = urlencoding::encode(r#"<osm version="0.6"><node id="1" lat="1" lon="2"/></osm>"#)
        .into_owned();
    let Command::LoadData { data, extras } = cmd(&format!(
        "/load_data?new_layer=true&layer_name=Sent&mime_type=application/x-osm%2Bxml&data={xml}"
    )) else {
        panic!("expected load_data");
    };
    assert!(data.starts_with("<osm version=\"0.6\">"));
    assert_eq!(extras.layer.layer_name.as_deref(), Some("Sent"));
    assert_rejected(&[
        "/load_data",
        "/load_data?data=",
        &format!("/load_data?data={xml}&mime_type=text/html"),
    ]);
    // More than another request may be, but not unbounded.
    let big = "a".repeat(100 * 1024);
    assert!(matches!(
        cmd(&format!("/load_data?data=%3Cosm%3E{big}")),
        Command::LoadData { .. }
    ));
    assert_eq!(get(&format!("/zoom?select=n1&x={big}")).reply.status, 414);
    let huge = "a".repeat(MAX_DATA_URL_LEN);
    assert_eq!(get(&format!("/load_data?data={huge}")).reply.status, 414);
}

#[test]
fn imagery_is_parsed_the_way_the_tasking_manager_sends_it() {
    let Command::Imagery(spec) = cmd("/imagery?title=https%3A%2F%2Ft.example%2F%7Bz%7D.png&type=tms&min_zoom=5&max_zoom=18&url=https%3A%2F%2Ft.example%2F%7Bz%7D%2F%7Bx%7D%2F%7By%7D.png") else {
        panic!("expected imagery");
    };
    assert_eq!(spec.kind, params::ImageryKind::Tms);
    assert_eq!((spec.min_zoom, spec.max_zoom), (Some(5), Some(18)));
    assert_eq!(
        spec.url_template().unwrap(),
        "https://t.example/{z}/{x}/{y}.png"
    );
    let Command::Imagery(spec) = cmd("/imagery?id=Bing") else {
        panic!("expected imagery");
    };
    assert_eq!(spec.id.as_deref(), Some("Bing"));
    assert_rejected(&[
        "/imagery",
        "/imagery?title=x",
        "/imagery?type=tms&url=file:///x/{z}/{x}/{y}",
        "/imagery?type=tms&url=https://t.example/plain.png",
    ]);
}

#[test]
fn add_node_and_add_way() {
    assert_eq!(
        cmd("/add_node?lat=51.5&lon=-0.1&addtags=amenity%3Dbench%7Cbackrest%3Dyes"),
        Command::AddNode {
            lat: 51.5,
            lon: -0.1,
            tags: vec![tag("amenity", Some("bench")), tag("backrest", Some("yes"))],
        }
    );
    assert_eq!(
        cmd("/add_way?way=51.5,-0.1;51.6,-0.2;51.7,-0.3&addtags=highway%3Dpath"),
        Command::AddWay {
            points: vec![(51.5, -0.1), (51.6, -0.2), (51.7, -0.3)],
            tags: vec![tag("highway", Some("path"))],
        }
    );
    assert_rejected(&[
        "/add_node",
        "/add_node?lat=1",
        "/add_node?lat=91&lon=0",
        "/add_node?lat=0&lon=181",
        "/add_node?lat=x&lon=0",
        "/add_node?lat=1&lon=1&addtags=bad",
        "/add_way",
        "/add_way?way=1,1",
        "/add_way?way=1,1;x",
        "/add_way?way=1,1;2,2&addtags=bad",
    ]);
}

#[test]
fn documents_take_addtags_and_select_and_the_layer_policies() {
    let Command::Import { extras, .. } =
        cmd("/import?addtags=highway%3Dpath%7Cnote%3D&select=w5&url=https://x.example/a.osm")
    else {
        panic!("expected import");
    };
    assert_eq!(
        extras.addtags,
        vec![tag("highway", Some("path")), tag("note", None)]
    );
    assert_eq!(extras.select.objects, vec![w(5)]);
    assert_rejected(&["/import?addtags=broken&url=https://x.example/a.osm"]);

    let protection = |q: &str| match cmd(&format!("/import?{q}&url=https://x.example/a.osm")) {
        Command::Import { extras, .. } => extras.layer.protection(),
        _ => unreachable!(),
    };
    assert!(!protection("new_layer=true").is_any());
    // Exactly what the Tasking Manager sends for the boundary layer.
    let tm =
        protection("new_layer=true&layer_locked=true&download_policy=never&upload_policy=never");
    assert!(tm.locked && tm.no_upload && tm.no_download);
    assert_eq!(tm.reason, Some("remote"));
    let only_upload = protection("upload_policy=block");
    assert!(only_upload.no_upload && !only_upload.locked && !only_upload.no_download);
    assert!(protection("upload_policy=FALSE").no_upload);
    // Other values do not protect.
    assert!(!protection("layer_locked=false&upload_policy=true&download_policy=true").is_any());
    assert!(!protection("layer_locked=yes&upload_policy=sometimes").is_any());
}

// ----- method, host, length -----------------------------------------------

#[test]
fn unknown_commands_other_methods_and_foreign_hosts_are_refused() {
    let long = format!("/zoom?select={}", "n".repeat(MAX_URL_LEN));
    let rows: [(&str, &str, Option<&str>, u16); 12] = [
        ("GET", "/nope", Some("127.0.0.1"), 400),
        ("POST", "/version", None, 405),
        ("POST", "/import?url=http://x/a.osm", None, 405),
        // A rebound DNS name reaches us with its own Host.
        ("GET", "/version", Some("evil.example:8111"), 403),
        (
            "GET",
            "/import?url=http://x/a.osm",
            Some("evil.example"),
            403,
        ),
        ("GET", "/version", Some("localhost:8111"), 200),
        ("GET", "/version", Some("[::1]:8111"), 200),
        ("GET", "/version", Some("127.0.0.1"), 200),
        ("GET", "/version", None, 200),
        ("GET", &long, Some("127.0.0.1"), 414),
        ("GET", "/", Some("127.0.0.1"), 200),
        ("HEAD", "/version", Some("127.0.0.1"), 200),
    ];
    for (method, url, host, status) in rows {
        let routed = route(method, url, host);
        assert_eq!(
            routed.reply.status,
            status,
            "{method} {}",
            &url[..url.len().min(40)]
        );
        assert!(routed.command.is_none() || status == 200);
    }
}

// ----- which kinds of request each command is -----------------------------

#[test]
fn commands_map_to_permissions_and_only_the_safe_ones_run_unasked() {
    use Permission::*;
    let xml = urlencoding::encode("<osmChange version=\"0.6\"><create/></osmChange>").into_owned();
    // (request, kinds it is, asks under the default settings)
    let cases: Vec<(String, Vec<Permission>, bool)> = vec![
        (format!("/load_and_zoom?{BBOX}"), vec![LoadApi], false),
        (
            format!("/load_and_zoom?{BBOX}&select=n1"),
            vec![LoadApi, ChangeSelection],
            false,
        ),
        (
            format!("/load_and_zoom?{BBOX}&addtags=a%3Db"),
            vec![LoadApi, EditData],
            true,
        ),
        (format!("/zoom?{BBOX}"), vec![ChangeViewport], false),
        (
            format!("/zoom?{BBOX}&select=n1"),
            vec![ChangeViewport, ChangeSelection],
            false,
        ),
        ("/load_object?objects=n1".into(), vec![LoadApi], false),
        (
            "/load_object?objects=n1&addtags=a%3Db".into(),
            vec![LoadApi, EditData],
            true,
        ),
        ("/import?url=http://x/a".into(), vec![ImportUrl], true),
        (
            "/import?addtags=a%3Db&url=http://x/a".into(),
            vec![ImportUrl, EditData],
            true,
        ),
        (
            "/import?url=https://x.example/task/1/changes.osc".into(),
            vec![ImportUrl, EditData],
            true,
        ),
        (
            "/open_file?filename=/tmp/a.osm".into(),
            vec![OpenFile],
            true,
        ),
        (
            "/open_file?addtags=a%3Db&filename=/tmp/a.osm".into(),
            vec![OpenFile, EditData],
            true,
        ),
        (
            "/open_file?filename=/tmp/changes.osc".into(),
            vec![OpenFile, EditData],
            true,
        ),
        ("/load_data?data=x".into(), vec![LoadData], true),
        (
            "/load_data?addtags=a%3Db&data=x".into(),
            vec![LoadData, EditData],
            true,
        ),
        (
            format!("/load_data?data={xml}"),
            vec![LoadData, EditData],
            true,
        ),
        ("/imagery?id=Bing".into(), vec![Imagery], true),
        ("/add_node?lat=1&lon=1".into(), vec![EditData], true),
        ("/add_way?way=1,1;2,2".into(), vec![EditData], true),
    ];
    let defaults = consent::default_allowed();
    for (url, kinds, asks) in cases {
        assert_eq!(perms(&url), kinds, "{url}");
        let asked = kinds.iter().any(|p| !consent::is_allowed(&defaults, *p));
        assert_eq!(asked, asks, "{url}");
    }
}

#[test]
fn the_dialog_shows_what_is_asked() {
    let details = |url: &str| cmd(url).details();
    assert_eq!(
        details("/import?addtags=a%3Db&url=https://x.example/a.osm"),
        vec![
            (DetailKind::Url, "https://x.example/a.osm".to_string()),
            (DetailKind::Tags, "a=b".to_string())
        ]
    );
    assert_eq!(
        details("/load_object?objects=n1&addtags=a%3Db"),
        vec![(DetailKind::Tags, "a=b".to_string())]
    );
    assert_eq!(
        details("/open_file?filename=/tmp/a.osm"),
        vec![(DetailKind::File, "/tmp/a.osm".to_string())]
    );
    let d = details("/load_data?data=%3Cosm%3E%3Cnode/%3E%3Cnode/%3E%3Cway/%3E%3C/osm%3E");
    assert_eq!(d.len(), 1);
    assert!(
        d[0].1.contains("2 nodes, 1 ways, 0 relations"),
        "{}",
        d[0].1
    );
    let d = details("/load_data?data=%3CosmChange%3E%3C/osmChange%3E");
    assert!(d[0].1.contains("osmChange"), "{}", d[0].1);
    assert_eq!(details("/add_node?lat=1&lon=2")[0].0, DetailKind::Position);
}

#[test]
fn the_page_is_named_from_origin_or_referer() {
    let origin = page_origin;
    assert_eq!(
        origin(Some("https://www.openstreetmap.org"), None).as_deref(),
        Some("https://www.openstreetmap.org")
    );
    assert_eq!(
        origin(None, Some("https://tasks.hotosm.org/projects/1?x=2")).as_deref(),
        Some("https://tasks.hotosm.org")
    );
    assert_eq!(origin(Some("null"), None).as_deref(), Some("null"));
    // An Origin wins over a Referer.
    assert_eq!(
        origin(Some("https://a.example"), Some("https://b.example/x")).as_deref(),
        Some("https://a.example")
    );
    assert_eq!(origin(None, None), None);
    assert_eq!(origin(Some(""), Some("nonsense")), None);
}

#[test]
fn real_site_requests_are_understood() {
    // openstreetmap.org: the box of `URLSearchParams` and the object; a note
    // is its API address.
    let Command::LoadAndZoom { select, .. } =
        cmd("/load_and_zoom?left=-0.1&top=51.51&right=-0.09&bottom=51.5&select=way12345")
    else {
        panic!("expected load_and_zoom");
    };
    assert_eq!(select.objects, vec![w(12345)]);
    let import_url = |url: &str| match cmd(url) {
        Command::Import { url, .. } => url,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        import_url("/import?url=https%3A%2F%2Fwww.openstreetmap.org%2Fapi%2F0.6%2Fnotes%2F42"),
        "https://www.openstreetmap.org/api/0.6/notes/42"
    );
    // Osmose writes its addresses as they are.
    let fix = "https://osmose.openstreetmap.fr/api/0.3/issue/0123abcd-4567/fix/0";
    assert_eq!(import_url(&format!("/import?url={fix}")), fix);
    // MapRoulette: layers, comment, an attachment, imagery with an id.
    let Command::LoadAndZoom { select, extras, .. } = cmd("/load_and_zoom?left=-0.1&right=-0.09&top=51.51&bottom=51.5&new_layer=true&layer_name=MR%20Task%20123%20OSM%20Data&changeset_comment=%23maproulette%20Fix%20it&changeset_source=Bing&select=node1,way2") else {
        panic!("expected load_and_zoom");
    };
    assert_eq!(select.objects, vec![n(1), w(2)]);
    assert_eq!(
        extras.layer.target(false),
        LayerTarget::New(Some("MR Task 123 OSM Data".to_string()))
    );
    assert_eq!(
        extras.changeset.comment.as_deref(),
        Some("#maproulette Fix it")
    );
    assert_eq!(
        import_url("/import?new_layer=true&layer_name=Ref&layer_locked=true&download_policy=never&upload_policy=never&url=https%3A%2F%2Fmr.example%2Fapi%2Ftask%2F1%2Fattachment%3Fa%3D1"),
        "https://mr.example/api/task/1/attachment?a=1"
    );
    assert!(matches!(
        cmd("/imagery?id=Bing&title=Bing&type=bing&url=https%3A%2F%2Fi.example%2F%7Bzoom%7D%2F%7Bx%7D%2F%7By%7D"),
        Command::Imagery(_)
    ));
    // Tasking Manager: the boundary import, the imagery, then the data; the
    // first two ask, the data does not.
    let boundary = "/import?new_layer=true&layer_name=Boundary%20for%20task&layer_locked=true&download_policy=never&upload_policy=never&url=https%3A%2F%2Ftm.example%2Fapi%2Fv2%2Fprojects%2F7%2Ftasks%2Fqueries%2Fxml%2F%3Ftasks%3D1";
    let imagery = "/imagery?title=T&type=tms&max_zoom=19&url=https%3A%2F%2Ft.example%2F%7Bz%7D%2F%7Bx%7D%2F%7By%7D.jpg";
    let data = "/load_and_zoom?left=-0.1&bottom=51.5&right=-0.09&top=51.51&changeset_comment=%23hotosm-project-7%20Roads&changeset_source=https%3A%2F%2Ft.example%2F%7Bz%7D%2F%7Bx%7D%2F%7By%7D.jpg&new_layer=true&layer_name=OSM%20Data";
    let Command::LoadAndZoom { extras, .. } = cmd(data) else {
        panic!("expected load_and_zoom");
    };
    assert_eq!(
        extras.changeset.source.as_deref(),
        Some("https://t.example/{z}/{x}/{y}.jpg")
    );
    let defaults = consent::default_allowed();
    let asks = |url: &str| {
        perms(url)
            .iter()
            .any(|p| !consent::is_allowed(&defaults, *p))
    };
    assert!(asks(boundary) && asks(imagery) && !asks(data));
}

#[test]
fn the_command_queue_is_bounded() {
    let q = CommandQueue::default();
    let cmd = cmd("/load_object?objects=n1");
    for _ in 0..MAX_QUEUED {
        assert!(q.push(cmd.clone()));
    }
    assert!(!q.push(cmd));
    assert_eq!(q.take().len(), MAX_QUEUED);
    assert!(q.take().is_empty());
}

// ----- consent in front of the commands -----------------------------------

fn gate_with(allowed: Vec<Permission>, answer_wait: Duration) -> (Arc<Broker>, Gate) {
    let broker = Arc::new(Broker::default());
    let mut gate = Gate::new(broker.clone(), move |p| allowed.contains(&p));
    gate.answer_wait = answer_wait;
    gate.queue_wait = Duration::from_secs(5);
    (broker, gate)
}

/// A stand-in for the dialog: answers the next question with `answer` and
/// returns what it asked.
fn answer_next(
    broker: &Arc<Broker>,
    answer: Answer,
) -> std::thread::JoinHandle<Option<consent::PromptInfo>> {
    let broker = broker.clone();
    std::thread::spawn(move || {
        for _ in 0..5000 {
            if let Some((id, info)) = broker.current() {
                broker.answer(id, answer);
                return Some(info);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    })
}

const IMPORT: &str = "/import?url=https://x.example/a.osm";

#[test]
fn allowed_commands_need_no_question_and_only_the_missing_kinds_are_asked() {
    let (broker, gate) = gate_with(vec![Permission::ImportUrl], Duration::from_secs(5));
    assert!(authorize(&mut cmd(IMPORT), None, &gate).is_ok());
    assert!(broker.current().is_none());

    let (broker, gate) = gate_with(vec![Permission::LoadApi], Duration::from_secs(5));
    let ui = answer_next(&broker, Answer::AllowOnce);
    let mut c = cmd("/load_object?objects=n1&addtags=a%3Db");
    assert!(authorize(&mut c, None, &gate).is_ok());
    assert_eq!(
        ui.join().unwrap().unwrap().permissions,
        vec![Permission::EditData]
    );
}

#[test]
fn the_question_names_the_page_and_the_address_and_allow_once_is_not_remembered() {
    let (broker, gate) = gate_with(vec![], Duration::from_secs(5));
    let ui = answer_next(&broker, Answer::AllowOnce);
    assert!(authorize(&mut cmd(IMPORT), Some("https://evil.example".into()), &gate).is_ok());
    let info = ui.join().unwrap().unwrap();
    assert_eq!(info.command, "import");
    assert_eq!(info.origin.as_deref(), Some("https://evil.example"));
    assert_eq!(info.permissions, vec![Permission::ImportUrl]);
    assert_eq!(
        info.details,
        vec![(DetailKind::Url, "https://x.example/a.osm".to_string())]
    );
    // The next one is a question again.
    let ui = answer_next(&broker, Answer::Deny);
    let err = authorize(&mut cmd(IMPORT), None, &gate).unwrap_err();
    assert_eq!(err.status, 403);
    assert!(err.body.contains("denied"), "{}", err.body);
    ui.join().unwrap();
}

#[test]
fn open_file_is_resolved_only_after_consent() {
    let dir = TestDir::new();
    let file = dir.path().join("a.osm");
    std::fs::write(&file, "<osm/>").unwrap();
    let missing = dir.path().join("missing.osm");
    let open = |path: &Path| {
        let name = urlencoding::encode(path.to_str().unwrap()).into_owned();
        cmd(&format!("/open_file?filename={name}"))
    };
    let (broker, gate) = gate_with(vec![], Duration::from_secs(5));
    let try_open = |path: &Path, answer: Answer| {
        let ui = answer_next(&broker, answer);
        let mut c = open(path);
        let result = authorize(&mut c, None, &gate);
        ui.join().unwrap();
        (result, c)
    };
    // Denied: the file is never looked at, so the answer is the same whether
    // or not it exists.
    assert_eq!(try_open(&file, Answer::Deny).0.unwrap_err().status, 403);
    assert_eq!(try_open(&missing, Answer::Deny).0.unwrap_err().status, 403);
    // Confirmed: the command now carries the canonical path.
    let (result, confirmed) = try_open(&file, Answer::AllowOnce);
    result.unwrap();
    assert!(matches!(
        confirmed,
        Command::OpenFile { ref path, .. } if *path == std::fs::canonicalize(&file).unwrap()
    ));
    // Confirmed but gone.
    assert_eq!(
        try_open(&missing, Answer::AllowOnce).0.unwrap_err().status,
        404
    );
}

#[cfg(unix)]
#[test]
fn a_confirmed_link_to_another_kind_of_file_is_refused_without_a_question() {
    let dir = TestDir::new();
    let secret = dir.path().join("secret.txt");
    std::fs::write(&secret, "x").unwrap();
    let link = dir.path().join("looks-fine.osm");
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    let (broker, gate) = gate_with(vec![Permission::OpenFile], Duration::from_secs(5));
    let name = urlencoding::encode(link.to_str().unwrap()).into_owned();
    let mut c = cmd(&format!("/open_file?filename={name}"));
    assert_eq!(authorize(&mut c, None, &gate).unwrap_err().status, 403);
    assert!(broker.current().is_none());
}

// ----- the real listener --------------------------------------------------

/// Read a whole HTTP response from `stream`.
fn read_all(mut stream: std::net::TcpStream) -> String {
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    out
}

/// A listener on a free port with a recording `submit`.
struct Listener {
    server: tiny_http::Server,
    seen: Arc<Mutex<Vec<Command>>>,
    submit: Arc<Submit>,
    gate: Arc<Gate>,
    broker: Arc<Broker>,
}

impl Listener {
    fn new(allowed: Vec<Permission>, answer_wait: Duration) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let submit: Arc<Submit> = Arc::new(move |c: Command| {
            s.lock().unwrap().push(c);
            true
        });
        let (broker, gate) = gate_with(allowed, answer_wait);
        Self {
            server: tiny_http::Server::http("127.0.0.1:0").unwrap(),
            seen,
            submit,
            gate: Arc::new(gate),
            broker,
        }
    }

    fn connect(&self, raw: &str) -> std::net::TcpStream {
        let addr = self.server.server_addr().to_ip().unwrap();
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        stream.write_all(raw.as_bytes()).unwrap();
        stream
    }

    /// Send `raw` and read the answer (the server closes after it).
    fn send_with(&self, raw: &str, submit: &Arc<Submit>) -> String {
        let stream = self.connect(raw);
        serve_once(&self.server, Duration::from_secs(5), submit, &self.gate).unwrap();
        read_all(stream)
    }

    fn send(&self, raw: &str) -> String {
        self.send_with(raw, &self.submit.clone())
    }

    fn request(&self, method: &str, target: &str, host: &str, headers: &str) -> String {
        self.send(&format!(
            "{method} {target} HTTP/1.1\r\nHost: {host}\r\n{headers}Connection: close\r\n\r\n"
        ))
    }

    fn seen(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

fn assert_status(response: &str, status: u16) {
    assert!(
        response.starts_with(&format!("HTTP/1.1 {status}")),
        "{response}"
    );
}

fn assert_cors(response: &str) {
    let lower = response.to_ascii_lowercase();
    for header in [
        "access-control-allow-origin: *",
        "access-control-allow-private-network: true",
    ] {
        assert!(lower.contains(header), "{response}");
    }
}

#[test]
fn the_listener_answers_with_cors_and_private_network_headers() {
    let safe = vec![
        Permission::LoadApi,
        Permission::ChangeViewport,
        Permission::ChangeSelection,
    ];
    let l = Listener::new(safe, Duration::from_secs(5));
    let pre = l.request(
        "OPTIONS",
        "/load_and_zoom",
        "127.0.0.1",
        "Origin: https://www.openstreetmap.org\r\nAccess-Control-Request-Private-Network: true\r\n",
    );
    assert_status(&pre, 204);
    assert_cors(&pre);
    assert_eq!(l.seen(), 0);

    let version = l.request("GET", "/version", "localhost:8111", "");
    assert_status(&version, 200);
    assert_cors(&version);
    assert!(version.contains("\"protocolversion\""));
    let jsonp = l.request("GET", "/version?jsonp=cb", "localhost:8111", "");
    assert!(jsonp.contains("cb({"), "{jsonp}");
    assert!(jsonp
        .to_ascii_lowercase()
        .contains("application/javascript"));

    assert_status(
        &l.request("GET", "/load_object?objects=n1", "127.0.0.1", ""),
        200,
    );
    assert_eq!(l.seen(), 1);
    // A rebound name, and a HEAD, carry nothing out.
    let rebind = l.request("GET", "/load_object?objects=n1", "attacker.example", "");
    assert_status(&rebind, 403);
    assert_status(
        &l.request("HEAD", "/load_object?objects=n1", "127.0.0.1", ""),
        200,
    );
    assert_eq!(l.seen(), 1);
    // The app cannot take it.
    let busy: Arc<Submit> = Arc::new(|_| false);
    let raw =
        "GET /load_object?objects=n1 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    assert_status(&l.send_with(raw, &busy), 503);
}

#[test]
fn the_risky_commands_are_refused_with_cors_headers_and_without_a_leak() {
    // Nothing is allowed and nobody answers: each is refused after a moment.
    let l = Listener::new(vec![], Duration::from_millis(60));
    for target in [
        "/import?url=http://127.0.0.1:9/a.osm",
        "/open_file?filename=/tmp/a.osm",
        "/load_data?data=%3Cosm/%3E",
        "/imagery?id=Bing",
        "/add_node?lat=1&lon=1",
        "/add_way?way=1,1;2,2",
    ] {
        let preflight = l.request(
            "OPTIONS",
            target,
            "127.0.0.1",
            "Origin: https://x.example\r\nAccess-Control-Request-Method: GET\r\nAccess-Control-Request-Private-Network: true\r\n",
        );
        assert_status(&preflight, 204);
        assert_cors(&preflight);

        let refused = l.request("GET", target, "127.0.0.1", "Origin: https://x.example\r\n");
        assert_status(&refused, 403);
        assert_cors(&refused);
        assert!(refused.contains("not approved in time"), "{refused}");

        assert_status(&l.request("GET", target, "attacker.example", ""), 403);
    }
    assert_eq!(l.seen(), 0, "nothing reached the app");
}

#[test]
fn a_user_decides_and_a_second_request_waits_its_turn() {
    // Allow, then deny: only the allowed one reaches the app.
    let l = Listener::new(vec![], Duration::from_secs(10));
    let ui = answer_next(&l.broker, Answer::AllowOnce);
    let response = l.request(
        "GET",
        "/add_node?lat=1&lon=2&addtags=a%3Db",
        "127.0.0.1",
        "Origin: https://x.example\r\n",
    );
    assert_status(&response, 200);
    assert_eq!(ui.join().unwrap().unwrap().command, "add_node");
    assert!(matches!(
        l.seen.lock().unwrap().as_slice(),
        [Command::AddNode { .. }]
    ));
    let ui = answer_next(&l.broker, Answer::Deny);
    let denied = l.request(
        "GET",
        "/import?url=http%3A%2F%2F127.0.0.1%3A9%2Fa.osm",
        "127.0.0.1",
        "",
    );
    ui.join().unwrap();
    assert_status(&denied, 403);
    assert!(denied.contains("denied"), "{denied}");
    assert_eq!(l.seen(), 1);

    // MapRoulette sends several imports in a row; both wait their turn.
    let l = Listener::new(vec![], Duration::from_secs(10));
    let raw = |name: &str| {
        format!("GET /import?url=http%3A%2F%2F127.0.0.1%3A9%2F{name} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
    };
    let first = l.connect(&raw("a.osm"));
    serve_once(&l.server, Duration::from_secs(5), &l.submit, &l.gate).unwrap();
    let second = l.connect(&raw("b.osm"));
    serve_once(&l.server, Duration::from_secs(5), &l.submit, &l.gate).unwrap();
    for expected in ["a.osm", "b.osm"] {
        let info = answer_next(&l.broker, Answer::AllowOnce)
            .join()
            .unwrap()
            .unwrap();
        assert!(info.details[0].1.ends_with(expected));
    }
    assert_status(&read_all(first), 200);
    assert_status(&read_all(second), 200);
    assert_eq!(l.seen(), 2);
}

// ----- end to end: /import against a fixture web server -------------------

/// A web server for the tests: serves `routes` (path to body) until dropped.
struct Fixture {
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Fixture {
    fn start(routes: Vec<(&'static str, &'static str, Vec<u8>)>) -> Self {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                let Ok(Some(req)) = server.recv_timeout(Duration::from_millis(50)) else {
                    continue;
                };
                let path = req.url().split('?').next().unwrap_or("").to_string();
                let response = match routes.iter().find(|(p, _, _)| *p == path) {
                    Some((_, content_type, body)) => tiny_http::Response::from_data(body.clone())
                        .with_header(header("Content-Type", content_type))
                        .boxed(),
                    None => tiny_http::Response::from_string("not found")
                        .with_status_code(404)
                        .boxed(),
                };
                let _ = req.respond(response);
            }
        });
        Fixture {
            addr,
            stop,
            thread: Some(thread),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

const BOUNDARY_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="tasking-manager">
  <node id="-1" lat="51.50" lon="-0.10" version="1"/>
  <node id="-2" lat="51.50" lon="-0.09" version="1"/>
  <node id="-3" lat="51.51" lon="-0.09" version="1"/>
  <node id="-4" lat="51.51" lon="-0.10" version="1"/>
  <way id="-5" version="1"><nd ref="-1"/><nd ref="-2"/><nd ref="-3"/><nd ref="-4"/><nd ref="-1"/>
    <tag k="boundary" v="task"/></way>
</osm>"#;

#[test]
fn import_end_to_end_the_tasking_manager_way() {
    // The Tasking Manager's task boundary address has no extension.
    let fixture = Fixture::start(vec![(
        "/api/v2/projects/7/tasks/queries/xml/",
        "text/xml",
        BOUNDARY_XML.as_bytes().to_vec(),
    )]);
    let boundary = fixture.url("/api/v2/projects/7/tasks/queries/xml/?tasks=1,2");
    let name = "Boundary for task: 1,2 of TM Project #7 - Do not edit or upload";

    // The request exactly as the Tasking Manager builds it.
    let target = format!(
        "/import?new_layer=true&layer_name={}&layer_locked=true&download_policy=never&upload_policy=never&url={}",
        urlencoding::encode(name),
        urlencoding::encode(&boundary)
    );
    let queue = Arc::new(CommandQueue::default());
    let q = queue.clone();
    let l = Listener::new(vec![], Duration::from_secs(10));
    let submit: Arc<Submit> = Arc::new(move |c| q.push(c));

    // The user answers the dialog; the question names the page and address.
    let ui = answer_next(&l.broker, Answer::AllowOnce);
    let raw = format!(
        "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:8111\r\nOrigin: https://tasks.hotosm.org\r\nReferer: https://tasks.hotosm.org/\r\nConnection: close\r\n\r\n"
    );
    assert_status(&l.send_with(&raw, &submit), 200);
    let info = ui.join().unwrap().unwrap();
    assert_eq!(info.origin.as_deref(), Some("https://tasks.hotosm.org"));
    assert_eq!(info.details, vec![(DetailKind::Url, boundary.clone())]);

    // The app takes the command and fetches the address.
    let mut commands = queue.take();
    assert_eq!(commands.len(), 1);
    let Command::Import { url, extras } = commands.remove(0) else {
        panic!("expected an import");
    };
    assert_eq!(url, boundary);
    assert_eq!(extras.layer.new_layer, Some(true));
    assert_eq!(extras.layer.layer_name.as_deref(), Some(name));
    let http = crate::http::UreqClient;
    let bytes = files::fetch_limited(&http, &url, files::MAX_IMPORT_BYTES, None).unwrap();
    let imported = files::parse_bytes(bytes, &files::name_hint_from_url(&url), None).unwrap();
    let files::Imported::Osm(loaded) = imported else {
        panic!("expected OSM data");
    };
    assert_eq!((loaded.report.nodes, loaded.report.ways), (4, 1));

    // Too large, and an error status, are reported and not opened.
    assert!(matches!(
        files::fetch_limited(&http, &url, 100, None),
        Err(files::ImportError::TooLarge)
    ));
    assert!(matches!(
        files::fetch_limited(&http, &fixture.url("/missing"), 1000, None),
        Err(files::ImportError::Http(_))
    ));
}

// ----- historical versions, against a fixture web server -------------------

fn node_xml(id: i64, version: u32, timestamp: &str, lat: f64) -> String {
    format!(
        r#"<node id="{id}" version="{version}" timestamp="{timestamp}" lat="{lat}" lon="{lat}"/>"#
    )
}

fn route_of(path: &'static str, body: String) -> (&'static str, &'static str, Vec<u8>) {
    (path, "text/xml", format!("<osm>{body}</osm>").into_bytes())
}

/// The routes every way test needs: way 7 at version 2 (mid 2021) of nodes 1
/// and 2, and node 1's history.
fn way_routes() -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let (v1, v2) = (
        node_xml(1, 1, "2020-01-01T00:00:00Z", 1.0),
        node_xml(1, 2, "2022-01-01T00:00:00Z", 9.0),
    );
    vec![
        route_of(
            "/api/0.6/way/7/2",
            r#"<way id="7" version="2" timestamp="2021-06-01T00:00:00Z"><nd ref="1"/><nd ref="2"/><tag k="highway" v="path"/></way>"#.into(),
        ),
        route_of("/api/0.6/node/1/history", format!("{v1}{v2}")),
        route_of("/api/0.6/node/1/1", v1),
        route_of("/api/0.6/node/1/2", v2),
    ]
}

fn fetch(
    fixture: &Fixture,
    kind: FeatureKind,
    id: i64,
    version: u32,
) -> Result<history::Historic, crate::osm_api::OsmApiError> {
    history::fetch_version(
        &crate::http::UreqClient,
        &fixture.url(""),
        None,
        kind,
        id,
        version,
    )
}

#[test]
fn a_historic_way_gets_its_nodes_as_they_were() {
    let node2 = node_xml(2, 1, "2019-01-01T00:00:00Z", 2.0);
    let mut routes = way_routes();
    routes.push(route_of("/api/0.6/node/2/history", node2.clone()));
    routes.push(route_of("/api/0.6/node/2/1", node2));
    let got = fetch(&Fixture::start(routes), FeatureKind::Way, 7, 2).unwrap();
    assert!(!got.nodes_are_current && !got.members_missing);
    assert_eq!(got.data.ways[&crate::ids::WayId(7)].version, 2);
    // Node 1 is the version that existed in mid 2021, not the newer one.
    let n1 = &got.data.nodes[&crate::ids::NodeId(1)];
    assert_eq!((n1.version, n1.lat), (1, 1.0));
    assert_eq!(got.data.nodes.len(), 2);
}

#[test]
fn a_historic_way_falls_back_to_current_nodes_with_a_warning() {
    // Node 2's history is unavailable: the current nodes are used.
    let mut routes = way_routes();
    routes.push(route_of(
        "/api/0.6/nodes",
        r#"<node id="2" version="5" lat="2.5" lon="2.5"/>"#.into(),
    ));
    let got = fetch(&Fixture::start(routes), FeatureKind::Way, 7, 2).unwrap();
    assert!(got.nodes_are_current);
    assert_eq!(got.data.nodes[&crate::ids::NodeId(2)].version, 5);
    // The one that could be dated still is.
    assert_eq!(got.data.nodes[&crate::ids::NodeId(1)].version, 1);
}

#[test]
fn a_historic_node_and_relation() {
    let fixture = Fixture::start(vec![
        route_of("/api/0.6/node/1/2", node_xml(1, 2, "2022-01-01T00:00:00Z", 9.0)),
        route_of(
            "/api/0.6/relation/3/4",
            r#"<relation id="3" version="4" timestamp="2022-01-01T00:00:00Z"><member type="way" ref="7" role="outer"/></relation>"#.into(),
        ),
    ]);
    let node = fetch(&fixture, FeatureKind::Node, 1, 2).unwrap();
    assert_eq!(node.data.nodes[&crate::ids::NodeId(1)].version, 2);
    assert!(!node.nodes_are_current && !node.members_missing);
    let relation = fetch(&fixture, FeatureKind::Relation, 3, 4).unwrap();
    assert_eq!(relation.data.relations.len(), 1);
    assert!(relation.members_missing);
    // A version that does not exist is an error, not an empty layer.
    assert!(fetch(&fixture, FeatureKind::Node, 1, 99).is_err());
}
