use super::consent::{Answer, Broker};
use super::*;
use std::io::{Read, Write};
use std::prelude::v1::test;
use std::sync::atomic::AtomicBool;

fn get(url: &str) -> Routed {
    route("GET", url, Some("127.0.0.1:8111"))
}

fn n(id: i64) -> ObjRef {
    ObjRef {
        kind: FeatureKind::Node,
        id,
        version: None,
    }
}

fn nv(id: i64, version: u32) -> ObjRef {
    ObjRef {
        version: Some(version),
        ..n(id)
    }
}

fn w(id: i64) -> ObjRef {
    ObjRef {
        kind: FeatureKind::Way,
        id,
        version: None,
    }
}

fn wv(id: i64, version: u32) -> ObjRef {
    ObjRef {
        version: Some(version),
        ..w(id)
    }
}

fn rel(id: i64) -> ObjRef {
    ObjRef {
        kind: FeatureKind::Relation,
        id,
        version: None,
    }
}

fn sel(objects: Vec<ObjRef>) -> Select {
    Select {
        objects,
        keep_current: false,
    }
}

// ----- version, root ------------------------------------------------------

#[test]
fn version_is_json_with_protocol_1_8_and_the_commands() {
    let r = get("/version");
    assert_eq!(r.reply.status, 200);
    assert_eq!(r.reply.content_type, "application/json");
    let v: serde_json::Value = serde_json::from_str(&r.reply.body).unwrap();
    assert_eq!(v["protocolversion"]["major"], 1);
    assert_eq!(v["protocolversion"]["minor"], 8);
    assert_eq!(v["application"], "osm-gpui");
    assert!(v["osm_server"].is_string());
    let commands: Vec<&str> = v["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    for implemented in [
        "version",
        "load_and_zoom",
        "load_object",
        "zoom",
        "import",
        "open_file",
        "load_data",
        "imagery",
        "add_node",
        "add_way",
    ] {
        assert!(commands.contains(&implemented), "{implemented}");
    }
    assert!(r.command.is_none());
}

#[test]
fn every_advertised_command_is_routed() {
    // Whatever /version lists must not answer "Unknown command".
    for c in COMMANDS {
        let r = get(&format!("/{c}"));
        assert_ne!(r.reply.body, "Unknown command", "{c}");
    }
}

#[test]
fn version_answers_a_jsonp_callback() {
    let r = get("/version?jsonp=checkJOSM");
    assert_eq!(r.reply.status, 200);
    assert_eq!(
        r.reply.content_type,
        "application/javascript; charset=utf-8"
    );
    assert!(r.reply.body.starts_with("checkJOSM({"), "{}", r.reply.body);
    assert!(r.reply.body.ends_with("});"));
    let json = &r.reply.body["checkJOSM(".len()..r.reply.body.len() - 2];
    let v: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(v["protocolversion"]["major"], 1);
}

#[test]
fn an_unsafe_jsonp_callback_is_rejected() {
    for cb in [
        "a(1)%3Bx",
        "%3C%2Fscript%3E",
        "alert(1)",
        "a%20b",
        "1abc",
        "a-b",
    ] {
        let r = get(&format!("/version?jsonp={cb}"));
        assert_eq!(r.reply.status, 400, "{cb}");
        assert!(!r.reply.body.contains("protocolversion"), "{cb}");
    }
    // Empty means none.
    assert_eq!(
        get("/version?jsonp=").reply.content_type,
        "application/json"
    );
}

// ----- load_and_zoom, zoom, load_object -----------------------------------

#[test]
fn load_and_zoom_parses_bounds_and_select() {
    let r = get("/load_and_zoom?left=-0.5&right=0.5&top=51.6&bottom=51.4&select=way123,n4,relation5&new_layer=false");
    assert_eq!(r.reply.status, 200);
    assert_eq!(r.reply.body, "OK\r\n");
    assert_eq!(
        r.command,
        Some(Command::LoadAndZoom {
            bounds: GeoBounds::new(51.4, 51.6, -0.5, 0.5),
            select: sel(vec![w(123), n(4), rel(5)]),
            zoom_mode: ZoomMode::Selection,
            extras: Extras {
                layer: LayerOpts {
                    new_layer: Some(false),
                    layer_name: None,
                    ..Default::default()
                },
                ..Default::default()
            },
        })
    );
}

#[test]
fn new_layer_and_layer_name_are_routed_to_the_command() {
    let r = get(
        "/load_and_zoom?left=1&right=1.1&top=2.1&bottom=2&new_layer=true&layer_name=Task%20%2312",
    );
    let Some(Command::LoadAndZoom { extras, .. }) = r.command else {
        panic!("expected load_and_zoom");
    };
    assert_eq!(
        extras.layer,
        LayerOpts {
            new_layer: Some(true),
            layer_name: Some("Task #12".to_string()),
            ..Default::default()
        }
    );
    // Absent: the command's own default.
    let r = get("/load_object?objects=n1");
    let Some(Command::LoadObject { extras, .. }) = r.command else {
        panic!()
    };
    assert_eq!(extras.layer, LayerOpts::default());
    // Not a boolean: ignored.
    let r = get("/load_object?objects=n1&new_layer=maybe&layer_name=%20");
    let Some(Command::LoadObject { extras, .. }) = r.command else {
        panic!()
    };
    assert_eq!(extras.layer, LayerOpts::default());
}

#[test]
fn new_layer_routes_the_data_to_the_right_layer() {
    let opts = |new_layer, name: Option<&str>| LayerOpts {
        new_layer,
        layer_name: name.map(str::to_string),
        ..Default::default()
    };
    // Downloads default to the active layer, opened documents to a new one.
    assert_eq!(opts(None, None).target(false), LayerTarget::Active);
    assert_eq!(opts(None, None).target(true), LayerTarget::New(None));
    assert_eq!(opts(Some(true), None).target(false), LayerTarget::New(None));
    assert_eq!(opts(Some(false), None).target(true), LayerTarget::Active);
    // The name only matters for a new layer.
    assert_eq!(opts(None, Some("X")).target(false), LayerTarget::Active);
    assert_eq!(
        opts(Some(true), Some("X")).target(false),
        LayerTarget::New(Some("X".to_string()))
    );
    assert_eq!(
        opts(None, Some("X")).target(true),
        LayerTarget::New(Some("X".to_string()))
    );
    assert_eq!(
        opts(Some(false), Some("X")).target(true),
        LayerTarget::Active
    );
}

#[test]
fn addtags_changeset_and_search_are_parsed() {
    let r = get("/load_and_zoom?left=1&right=1.1&top=2.1&bottom=2&select=w5&addtags=highway%3Dpath%7Cname%3D%20A%3DB%20%7Cnote%3D&changeset_comment=Fix%20%23hot&changeset_source=Bing&changeset_hashtags=%23tm%3B%23hot&search=highway%3Dpath");
    let Some(Command::LoadAndZoom { extras, .. }) = r.command else {
        panic!("{:?}", r.reply);
    };
    assert_eq!(
        extras.addtags,
        vec![
            ("highway".to_string(), Some("path".to_string())),
            ("name".to_string(), Some("A=B".to_string())),
            ("note".to_string(), None),
        ]
    );
    assert_eq!(extras.changeset.comment.as_deref(), Some("Fix #hot"));
    assert_eq!(extras.changeset.source.as_deref(), Some("Bing"));
    assert_eq!(extras.changeset.hashtags, vec!["#tm", "#hot"]);
    assert_eq!(extras.search.as_deref(), Some("highway=path"));
}

#[test]
fn changeset_tags_use_the_addtags_syntax() {
    let r = get("/load_object?objects=n1&changeset_tags=comment%3DFrom%20tags%7Csource%3DSurvey");
    let Some(Command::LoadObject { extras, .. }) = r.command else {
        panic!()
    };
    assert_eq!(extras.changeset.comment.as_deref(), Some("From tags"));
    assert_eq!(extras.changeset.source.as_deref(), Some("Survey"));
}

#[test]
fn bad_extras_are_rejected_without_a_command() {
    for url in [
        "/load_object?objects=n1&addtags=novalue",
        "/load_object?objects=n1&changeset_tags=broken",
        "/load_object?objects=n1&search=%22unterminated",
    ] {
        let r = get(url);
        assert_eq!(r.reply.status, 400, "{url}");
        assert!(r.command.is_none(), "{url}");
    }
}

#[test]
fn select_takes_versions_and_currentselection() {
    let r = get("/zoom?left=1&right=1.1&top=2.1&bottom=2&select=n12v2,way3V4,currentselection,r5");
    let Some(Command::Zoom { select, .. }) = r.command else {
        panic!("{:?}", r.reply);
    };
    assert_eq!(select.objects, vec![nv(12, 2), wv(3, 4), rel(5)]);
    assert!(select.keep_current);
    assert!(!select.is_empty());
}

#[test]
fn zoom_mode_defaults_to_selection() {
    let mode = |q: &str| {
        let Some(Command::LoadAndZoom { zoom_mode, .. }) =
            get(&format!("/load_and_zoom?left=1&right=2&top=2&bottom=1{q}")).command
        else {
            panic!()
        };
        zoom_mode
    };
    assert_eq!(mode(""), ZoomMode::Selection);
    assert_eq!(mode("&zoom_mode=download"), ZoomMode::Download);
    assert_eq!(mode("&zoom_mode=Selection"), ZoomMode::Selection);
    assert_eq!(mode("&zoom_mode=other"), ZoomMode::Selection);
}

#[test]
fn query_values_are_percent_decoded() {
    let r = get("/zoom?left=1&right=1.1&top=2.1&bottom=2&select=w%31%32");
    assert!(matches!(
        r.command,
        Some(Command::Zoom { ref select, .. }) if select.objects == vec![w(12)]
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
    let r = get("/load_object?objects=n1,w2,r3&relation_members=true&referrers=true");
    assert_eq!(
        r.command,
        Some(Command::LoadObject {
            objects: vec![n(1), w(2), rel(3)],
            relation_members: true,
            extras: Extras::default(),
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
fn load_object_takes_versioned_ids() {
    let r = get("/load_object?objects=n12v2,w3v1");
    assert!(matches!(
        r.command,
        Some(Command::LoadObject { ref objects, .. }) if *objects == vec![nv(12, 2), wv(3, 1)]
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
        "/load_object?objects=n12v",
        "/load_object?objects=n12vx",
        "/load_object?objects=n12x2",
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
    // Another version of the same object is another request.
    assert_eq!(
        parse_obj_list("n1,n1v3,n1v3").unwrap(),
        vec![n(1), nv(1, 3)]
    );
    assert!(parse_obj_list("n1v0").is_err());
    let many: Vec<String> = (1..=MAX_OBJECTS + 1).map(|i| format!("n{i}")).collect();
    assert!(parse_obj_list(&many.join(",")).is_err());
    let ok: Vec<String> = (1..=MAX_OBJECTS).map(|i| format!("n{i}")).collect();
    assert_eq!(parse_obj_list(&ok.join(",")).unwrap().len(), MAX_OBJECTS);
}

// ----- the commands that need consent -------------------------------------

#[test]
fn import_takes_the_url_to_the_end_of_the_query() {
    let r = get("/import?new_layer=true&layer_name=Boundary&layer_locked=true&download_policy=never&upload_policy=never&url=https://tm.example/api/v2/projects/1/tasks/queries/xml/?tasks=1&b=2");
    let Some(Command::Import { url, extras }) = r.command else {
        panic!("{:?}", r.reply);
    };
    assert_eq!(
        url,
        "https://tm.example/api/v2/projects/1/tasks/queries/xml/?tasks=1&b=2"
    );
    assert_eq!(extras.layer.new_layer, Some(true));
    assert_eq!(extras.layer.layer_name.as_deref(), Some("Boundary"));
}

#[test]
fn import_decodes_an_encoded_url() {
    // What the Tasking Manager and MapRoulette send: `encodeURIComponent`.
    let r =
        get("/import?new_layer=true&url=https%3A%2F%2Ftm.example%2Fapi%2Fxml%2F%3Ftasks%3D1%2C2");
    let Some(Command::Import { url, .. }) = r.command else {
        panic!("{:?}", r.reply);
    };
    assert_eq!(url, "https://tm.example/api/xml/?tasks=1,2");
}

#[test]
fn import_only_takes_http_addresses() {
    for url in [
        "/import",
        "/import?url=",
        "/import?url=file:///etc/passwd",
        "/import?url=ftp://x/a.osm",
        "/import?url=javascript:alert(1)",
        "/import?new_layer=true",
    ] {
        let r = get(url);
        assert_eq!(r.reply.status, 400, "{url}");
        assert!(r.command.is_none(), "{url}");
    }
}

#[test]
fn open_file_checks_the_name_but_not_the_disk() {
    let r = get("/open_file?filename=/tmp/not-there-at-all.osm");
    assert_eq!(
        r.command,
        Some(Command::OpenFile {
            path: PathBuf::from("/tmp/not-there-at-all.osm"),
            extras: Extras::default(),
        })
    );
    for url in [
        "/open_file",
        "/open_file?filename=/etc/passwd",
        "/open_file?filename=relative.osm",
        "/open_file?filename=",
        "/open_file?filename=/tmp/key.pem",
    ] {
        let r = get(url);
        assert_eq!(r.reply.status, 400, "{url}");
        assert!(r.command.is_none(), "{url}");
    }
}

#[test]
fn load_data_takes_inline_xml() {
    let xml = urlencoding::encode(r#"<osm version="0.6"><node id="1" lat="1" lon="2"/></osm>"#)
        .into_owned();
    let r = get(&format!(
        "/load_data?new_layer=true&layer_name=Sent&mime_type=application/x-osm%2Bxml&data={xml}"
    ));
    let Some(Command::LoadData { data, extras }) = r.command else {
        panic!("{:?}", r.reply);
    };
    assert!(data.starts_with("<osm version=\"0.6\">"));
    assert_eq!(extras.layer.layer_name.as_deref(), Some("Sent"));
    for url in [
        "/load_data".to_string(),
        "/load_data?data=".to_string(),
        format!("/load_data?data={xml}&mime_type=text/html"),
    ] {
        let r = get(&url);
        assert_eq!(r.reply.status, 400, "{url}");
    }
}

#[test]
fn load_data_may_be_longer_than_other_requests() {
    let big = "a".repeat(100 * 1024);
    let r = get(&format!("/load_data?data=%3Cosm%3E{big}"));
    assert!(matches!(r.command, Some(Command::LoadData { .. })));
    let r = get(&format!("/zoom?select=n1&x={big}"));
    assert_eq!(r.reply.status, 414);
    let huge = "a".repeat(MAX_DATA_URL_LEN);
    assert_eq!(get(&format!("/load_data?data={huge}")).reply.status, 414);
}

#[test]
fn imagery_is_parsed_the_way_the_tasking_manager_sends_it() {
    let r = get("/imagery?title=https%3A%2F%2Ft.example%2F%7Bz%7D%2F%7Bx%7D%2F%7By%7D.png&type=tms&min_zoom=5&max_zoom=18&url=https%3A%2F%2Ft.example%2F%7Bz%7D%2F%7Bx%7D%2F%7By%7D.png");
    let Some(Command::Imagery(spec)) = r.command else {
        panic!("{:?}", r.reply);
    };
    assert_eq!(spec.kind, params::ImageryKind::Tms);
    assert_eq!(spec.min_zoom, Some(5));
    assert_eq!(spec.max_zoom, Some(18));
    assert_eq!(
        spec.url_template().unwrap(),
        "https://t.example/{z}/{x}/{y}.png"
    );
}

#[test]
fn imagery_by_id_and_bad_imagery() {
    let r = get("/imagery?id=Bing");
    let Some(Command::Imagery(spec)) = r.command else {
        panic!("{:?}", r.reply);
    };
    assert_eq!(spec.id.as_deref(), Some("Bing"));
    for url in [
        "/imagery",
        "/imagery?title=x",
        "/imagery?type=tms&url=file:///x/{z}/{x}/{y}",
        "/imagery?type=tms&url=https://t.example/plain.png",
    ] {
        let r = get(url);
        assert_eq!(r.reply.status, 400, "{url}");
        assert!(r.command.is_none(), "{url}");
    }
}

#[test]
fn add_node_and_add_way() {
    let r = get("/add_node?lat=51.5&lon=-0.1&addtags=amenity%3Dbench%7Cbackrest%3Dyes");
    assert_eq!(
        r.command,
        Some(Command::AddNode {
            lat: 51.5,
            lon: -0.1,
            tags: vec![
                ("amenity".to_string(), Some("bench".to_string())),
                ("backrest".to_string(), Some("yes".to_string())),
            ],
        })
    );
    let r = get("/add_way?way=51.5,-0.1;51.6,-0.2;51.7,-0.3&addtags=highway%3Dpath");
    assert_eq!(
        r.command,
        Some(Command::AddWay {
            points: vec![(51.5, -0.1), (51.6, -0.2), (51.7, -0.3)],
            tags: vec![("highway".to_string(), Some("path".to_string()))],
        })
    );
    for url in [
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
    ] {
        let r = get(url);
        assert_eq!(r.reply.status, 400, "{url}");
        assert!(r.command.is_none(), "{url}");
    }
}

#[test]
fn addtags_and_select_on_documents_need_the_edit_permission() {
    let r = get("/import?addtags=highway%3Dpath%7Cnote%3D&select=w5&url=https://x.example/a.osm");
    let Some(Command::Import { extras, .. }) = r.command.clone() else {
        panic!("{:?}", r.reply);
    };
    assert_eq!(
        extras.addtags,
        vec![
            ("highway".to_string(), Some("path".to_string())),
            ("note".to_string(), None)
        ]
    );
    assert_eq!(extras.select.objects, vec![w(5)]);
    assert_eq!(
        r.command.unwrap().permissions(),
        [Permission::ImportUrl, Permission::EditData]
    );
    assert_eq!(
        perms("/open_file?addtags=a%3Db&filename=/tmp/a.osm"),
        [Permission::OpenFile, Permission::EditData]
    );
    assert_eq!(
        perms("/load_data?addtags=a%3Db&data=%3Cosm/%3E"),
        [Permission::LoadData, Permission::EditData]
    );
    // Without addtags they do not.
    assert_eq!(perms("/load_data?data=%3Cosm/%3E"), [Permission::LoadData]);
    assert!(get("/import?addtags=broken&url=https://x.example/a.osm")
        .command
        .is_none());
}

#[test]
fn change_files_need_the_edit_permission() {
    assert_eq!(
        perms("/import?url=https://x.example/task/1/changes.osc"),
        [Permission::ImportUrl, Permission::EditData]
    );
    assert_eq!(
        perms("/open_file?filename=/tmp/changes.osc"),
        [Permission::OpenFile, Permission::EditData]
    );
    let xml = urlencoding::encode("<osmChange version=\"0.6\"><create/></osmChange>");
    assert_eq!(
        perms(&format!("/load_data?data={xml}")),
        [Permission::LoadData, Permission::EditData]
    );
    let d = get(&format!("/load_data?data={xml}"))
        .command
        .unwrap()
        .details();
    assert!(d[0].1.contains("osmChange"), "{}", d[0].1);
}

#[test]
fn layer_policies_become_a_protection() {
    let p = |q: &str| {
        let Some(Command::Import { extras, .. }) =
            get(&format!("/import?{q}&url=https://x.example/a.osm")).command
        else {
            panic!("{q}")
        };
        extras.layer.protection()
    };
    let none = p("new_layer=true");
    assert!(!none.is_any());
    assert_eq!(none.reason, None);
    // Exactly what the Tasking Manager sends for the boundary layer.
    let tm = p("new_layer=true&layer_locked=true&download_policy=never&upload_policy=never");
    assert!(tm.locked && tm.no_upload && tm.no_download);
    assert_eq!(tm.reason, Some("remote"));
    let only_upload = p("upload_policy=block");
    assert!(only_upload.no_upload && !only_upload.locked && !only_upload.no_download);
    let upload_false = p("upload_policy=FALSE");
    assert!(upload_false.no_upload);
    // Other values do not protect.
    let lax = p("layer_locked=false&upload_policy=true&download_policy=true");
    assert!(!lax.is_any());
    let odd = p("layer_locked=yes&upload_policy=sometimes");
    assert!(!odd.is_any());
}

#[test]
fn nothing_is_declined_any_more() {
    for c in [
        "import?url=http://x/y.osm",
        "open_file?filename=/tmp/y.osm",
        "load_data?data=%3Cosm/%3E",
        "add_node?lat=1&lon=1",
        "add_way?way=1,1;2,2",
        "imagery?id=Bing",
    ] {
        let r = get(&format!("/{c}"));
        assert_eq!(r.reply.status, 200, "{c}");
        assert!(r.command.is_some(), "{c}");
    }
}

#[test]
fn unknown_command_and_method_and_host() {
    assert_eq!(get("/nope").reply.status, 400);
    assert_eq!(route("POST", "/version", None).reply.status, 405);
    assert_eq!(
        route("POST", "/import?url=http://x/a.osm", None)
            .reply
            .status,
        405
    );
    assert_eq!(
        route("GET", "/version", Some("evil.example:8111"))
            .reply
            .status,
        403
    );
    assert_eq!(
        route("GET", "/import?url=http://x/a.osm", Some("evil.example"))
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

// ----- the requests the "Edit in JOSM" buttons really send -----------------

#[test]
fn openstreetmap_org_requests() {
    // `URLSearchParams` order and the select of an object.
    let r = get("/load_and_zoom?left=-0.1&top=51.51&right=-0.09&bottom=51.5&select=way12345");
    assert!(matches!(
        r.command,
        Some(Command::LoadAndZoom { ref select, .. }) if select.objects == vec![w(12345)]
    ));
    // A note: the address of its API document, not encoded.
    let r = get("/import?url=https%3A%2F%2Fwww.openstreetmap.org%2Fapi%2F0.6%2Fnotes%2F42");
    assert!(matches!(
        r.command,
        Some(Command::Import { ref url, .. }) if url == "https://www.openstreetmap.org/api/0.6/notes/42"
    ));
}

#[test]
fn osmose_requests() {
    let r = get("/load_object?objects=w123");
    assert!(matches!(r.command, Some(Command::LoadObject { .. })));
    // A fix and a relation, with the address written as it is.
    let r = get("/import?url=https://osmose.openstreetmap.fr/api/0.3/issue/0123abcd-4567/fix/0");
    assert!(matches!(
        r.command,
        Some(Command::Import { ref url, .. }) if url == "https://osmose.openstreetmap.fr/api/0.3/issue/0123abcd-4567/fix/0"
    ));
    let r = get("/import?url=https://www.openstreetmap.org/api/0.6/relation/5/full");
    assert!(matches!(r.command, Some(Command::Import { .. })));
    let r = get("/load_and_zoom?left=1&bottom=2&right=1.1&top=2.1");
    assert!(matches!(r.command, Some(Command::LoadAndZoom { .. })));
}

#[test]
fn maproulette_requests() {
    let r = get("/load_and_zoom?left=-0.1&right=-0.09&top=51.51&bottom=51.5&new_layer=true&layer_name=MR%20Task%20123%20OSM%20Data&changeset_comment=%23maproulette%20Fix%20it&changeset_source=Bing&select=node1,way2");
    let Some(Command::LoadAndZoom { select, extras, .. }) = r.command else {
        panic!("{:?}", r.reply);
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
    let r = get("/load_object?objects=n1,w2&layer_name=n1,w2&new_layer=true");
    assert!(matches!(r.command, Some(Command::LoadObject { .. })));
    let r = get("/zoom?left=1&bottom=2&right=1.1&top=2.1");
    assert!(matches!(r.command, Some(Command::Zoom { .. })));
    let r = get("/import?new_layer=true&layer_name=Ref&layer_locked=true&download_policy=never&upload_policy=never&url=https%3A%2F%2Fmr.example%2Fapi%2Ftask%2F1%2Fattachment%3Fa%3D1");
    assert!(matches!(
        r.command,
        Some(Command::Import { ref url, .. }) if url == "https://mr.example/api/task/1/attachment?a=1"
    ));
    let r = get("/imagery?id=Bing&title=Bing&type=bing&url=https%3A%2F%2Fi.example%2F%7Bzoom%7D%2F%7Bx%7D%2F%7By%7D");
    assert!(matches!(r.command, Some(Command::Imagery(_))));
}

#[test]
fn tasking_manager_requests() {
    // 1: the task boundary layer.
    let r = get("/import?new_layer=true&layer_name=Boundary%20for%20task%3A%201%20of%20TM%20Project%20%237%20-%20Do%20not%20edit%20or%20upload&layer_locked=true&download_policy=never&upload_policy=never&url=https%3A%2F%2Ftm.example%2Fapi%2Fv2%2Fprojects%2F7%2Ftasks%2Fqueries%2Fxml%2F%3Ftasks%3D1");
    assert!(matches!(r.command, Some(Command::Import { .. })));
    // 2: the imagery, with `zoom` already turned into `z`.
    let r = get("/imagery?title=https%3A%2F%2Ft.example%2F%7Bz%7D%2F%7Bx%7D%2F%7By%7D.jpg&type=tms&max_zoom=19&url=https%3A%2F%2Ft.example%2F%7Bz%7D%2F%7Bx%7D%2F%7By%7D.jpg");
    assert!(matches!(r.command, Some(Command::Imagery(_))));
    // 3: the data.
    let r = get("/load_and_zoom?left=-0.1&bottom=51.5&right=-0.09&top=51.51&changeset_comment=%23hotosm-project-7%20Roads&changeset_source=https%3A%2F%2Ft.example%2F%7Bz%7D%2F%7Bx%7D%2F%7By%7D.jpg&new_layer=true&layer_name=OSM%20Data");
    let Some(Command::LoadAndZoom { extras, .. }) = r.command else {
        panic!("{:?}", r.reply);
    };
    assert_eq!(
        extras.changeset.source.as_deref(),
        Some("https://t.example/{z}/{x}/{y}.jpg")
    );
    // The import and the imagery ask; the data download, like the `version`
    // probe before them, does not.
    let allowed = consent::default_allowed();
    let asks = |c: &Command| {
        c.permissions()
            .iter()
            .any(|p| !consent::is_allowed(&allowed, *p))
    };
    assert!(asks(
        &get("/import?url=https://tm.example/x").command.unwrap()
    ));
    assert!(asks(
        &get("/imagery?type=tms&url=https://t.example/{z}/{x}/{y}")
            .command
            .unwrap()
    ));
    assert!(!asks(
        &get("/load_and_zoom?left=1&bottom=2&right=1.1&top=2.1&new_layer=true&layer_name=OSM%20Data&changeset_comment=x")
            .command
            .unwrap()
    ));
    assert!(get("/version").command.is_none());
}

// ----- which kinds of request each command is -----------------------------

fn perms(url: &str) -> Vec<Permission> {
    get(url).command.expect("a command").permissions()
}

#[test]
fn commands_map_to_permissions() {
    let bbox = "left=1&right=1.1&top=2.1&bottom=2";
    assert_eq!(
        perms(&format!("/load_and_zoom?{bbox}")),
        [Permission::LoadApi]
    );
    assert_eq!(
        perms(&format!("/load_and_zoom?{bbox}&select=n1")),
        [Permission::LoadApi, Permission::ChangeSelection]
    );
    assert_eq!(
        perms(&format!("/load_and_zoom?{bbox}&addtags=a%3Db")),
        [Permission::LoadApi, Permission::EditData]
    );
    assert_eq!(
        perms(&format!("/zoom?{bbox}&select=n1")),
        [Permission::ChangeViewport, Permission::ChangeSelection]
    );
    assert_eq!(perms("/load_object?objects=n1"), [Permission::LoadApi]);
    assert_eq!(
        perms("/load_object?objects=n1&addtags=a%3Db"),
        [Permission::LoadApi, Permission::EditData]
    );
    assert_eq!(perms("/import?url=http://x/a"), [Permission::ImportUrl]);
    assert_eq!(
        perms("/open_file?filename=/tmp/a.osm"),
        [Permission::OpenFile]
    );
    assert_eq!(perms("/load_data?data=x"), [Permission::LoadData]);
    assert_eq!(perms("/imagery?id=Bing"), [Permission::Imagery]);
    assert_eq!(perms("/add_node?lat=1&lon=1"), [Permission::EditData]);
    assert_eq!(perms("/add_way?way=1,1;2,2"), [Permission::EditData]);
}

#[test]
fn the_default_settings_ask_for_everything_risky() {
    let allowed = consent::default_allowed();
    let needs_asking = |url: &str| {
        get(url)
            .command
            .unwrap()
            .permissions()
            .into_iter()
            .any(|p| !consent::is_allowed(&allowed, p))
    };
    // What every "Edit in JOSM" button sends needs no question.
    assert!(!needs_asking(
        "/load_and_zoom?left=1&right=1.1&top=2.1&bottom=2&select=n1"
    ));
    assert!(!needs_asking("/load_object?objects=n1"));
    assert!(!needs_asking("/zoom?left=1&right=1.1&top=2.1&bottom=2"));
    for risky in [
        "/import?url=http://x/a",
        "/open_file?filename=/tmp/a.osm",
        "/load_data?data=x",
        "/imagery?id=Bing",
        "/add_node?lat=1&lon=1",
        "/add_way?way=1,1;2,2",
        "/load_object?objects=n1&addtags=a%3Db",
    ] {
        assert!(needs_asking(risky), "{risky}");
    }
}

#[test]
fn the_dialog_shows_what_is_asked() {
    let d = get("/import?addtags=a%3Db&url=https://x.example/a.osm")
        .command
        .unwrap()
        .details();
    assert_eq!(
        d,
        vec![
            (DetailKind::Url, "https://x.example/a.osm".to_string()),
            (DetailKind::Tags, "a=b".to_string())
        ]
    );
    let d = get("/load_object?objects=n1&addtags=a%3Db")
        .command
        .unwrap()
        .details();
    assert_eq!(d, vec![(DetailKind::Tags, "a=b".to_string())]);
    let d = get("/open_file?filename=/tmp/a.osm")
        .command
        .unwrap()
        .details();
    assert_eq!(d, vec![(DetailKind::File, "/tmp/a.osm".to_string())]);
    let d = get("/load_data?data=%3Cosm%3E%3Cnode/%3E%3Cnode/%3E%3Cway/%3E%3C/osm%3E")
        .command
        .unwrap()
        .details();
    assert_eq!(d.len(), 1);
    assert!(
        d[0].1.contains("2 nodes, 1 ways, 0 relations"),
        "{}",
        d[0].1
    );
    let d = get("/add_node?lat=1&lon=2").command.unwrap().details();
    assert_eq!(d[0].0, DetailKind::Position);
}

#[test]
fn the_page_is_named_from_origin_or_referer() {
    assert_eq!(
        page_origin(Some("https://www.openstreetmap.org"), None).as_deref(),
        Some("https://www.openstreetmap.org")
    );
    assert_eq!(
        page_origin(None, Some("https://tasks.hotosm.org/projects/1?x=2")).as_deref(),
        Some("https://tasks.hotosm.org")
    );
    assert_eq!(page_origin(Some("null"), None).as_deref(), Some("null"));
    // An Origin wins over a Referer.
    assert_eq!(
        page_origin(Some("https://a.example"), Some("https://b.example/x")).as_deref(),
        Some("https://a.example")
    );
    assert_eq!(page_origin(None, None), None);
    assert_eq!(page_origin(Some(""), Some("nonsense")), None);
}

// ----- the queue ----------------------------------------------------------

#[test]
fn queue_is_bounded() {
    let q = CommandQueue::default();
    let cmd = Command::LoadObject {
        objects: vec![],
        relation_members: false,
        extras: Extras::default(),
    };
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

/// A stand-in for the dialog: answers the next question with `answer`.
fn answer_next(broker: &Arc<Broker>, answer: Answer) -> std::thread::JoinHandle<Option<String>> {
    let broker = broker.clone();
    std::thread::spawn(move || {
        for _ in 0..3000 {
            if let Some((id, info)) = broker.current() {
                broker.answer(id, answer);
                return Some(info.command);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    })
}

fn import_command() -> Command {
    get("/import?url=https://x.example/a.osm").command.unwrap()
}

#[test]
fn a_command_that_is_allowed_needs_no_question() {
    let (broker, gate) = gate_with(vec![Permission::ImportUrl], Duration::from_secs(5));
    let mut c = import_command();
    assert!(authorize(&mut c, None, &gate).is_ok());
    assert!(broker.current().is_none());
}

#[test]
fn allow_once_lets_the_command_through_and_asks_again_next_time() {
    let (broker, gate) = gate_with(vec![], Duration::from_secs(5));
    let ui = answer_next(&broker, Answer::AllowOnce);
    let mut c = import_command();
    assert!(authorize(&mut c, Some("https://evil.example".into()), &gate).is_ok());
    assert_eq!(ui.join().unwrap().as_deref(), Some("import"));
    // Nothing was stored: the next one is a question again.
    let ui = answer_next(&broker, Answer::Deny);
    let mut c = import_command();
    let err = authorize(&mut c, None, &gate).unwrap_err();
    assert_eq!(err.status, 403);
    assert!(err.body.contains("denied"), "{}", err.body);
    ui.join().unwrap();
}

#[test]
fn the_question_names_the_command_the_page_and_the_address() {
    let (broker, gate) = gate_with(vec![], Duration::from_secs(5));
    let b = broker.clone();
    let asked = std::thread::spawn(move || {
        for _ in 0..3000 {
            if let Some((id, info)) = b.current() {
                b.answer(id, Answer::Deny);
                return Some(info);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    });
    let mut c = import_command();
    let _ = authorize(&mut c, Some("https://evil.example".into()), &gate);
    let info = asked.join().unwrap().unwrap();
    assert_eq!(info.command, "import");
    assert_eq!(info.origin.as_deref(), Some("https://evil.example"));
    assert_eq!(info.permissions, vec![Permission::ImportUrl]);
    assert_eq!(
        info.details,
        vec![(DetailKind::Url, "https://x.example/a.osm".to_string())]
    );
}

#[test]
fn an_unanswered_question_is_a_403() {
    let (_broker, gate) = gate_with(vec![], Duration::from_millis(100));
    let mut c = import_command();
    let err = authorize(&mut c, None, &gate).unwrap_err();
    assert_eq!(err.status, 403);
    assert!(err.body.contains("not approved in time"), "{}", err.body);
}

#[test]
fn only_the_missing_kinds_are_asked_about() {
    let (broker, gate) = gate_with(vec![Permission::LoadApi], Duration::from_secs(5));
    let b = broker.clone();
    let asked = std::thread::spawn(move || {
        for _ in 0..3000 {
            if let Some((id, info)) = b.current() {
                b.answer(id, Answer::AllowOnce);
                return Some(info.permissions);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    });
    let mut c = get("/load_object?objects=n1&addtags=a%3Db")
        .command
        .unwrap();
    assert!(authorize(&mut c, None, &gate).is_ok());
    assert_eq!(asked.join().unwrap().unwrap(), vec![Permission::EditData]);
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("osm-gpui-rc-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn open_file_is_resolved_only_after_consent() {
    let dir = scratch_dir("open");
    let file = dir.join("a.osm");
    std::fs::write(&file, "<osm/>").unwrap();
    let url = format!(
        "/open_file?filename={}",
        urlencoding::encode(file.to_str().unwrap())
    );

    // Denied: the file is never looked at, and the answer does not say
    // whether it exists.
    let (broker, gate) = gate_with(vec![], Duration::from_secs(5));
    let ui = answer_next(&broker, Answer::Deny);
    let mut c = get(&url).command.unwrap();
    assert_eq!(authorize(&mut c, None, &gate).unwrap_err().status, 403);
    ui.join().unwrap();
    let missing = dir.join("missing.osm");
    let ui = answer_next(&broker, Answer::Deny);
    let mut c = get(&format!(
        "/open_file?filename={}",
        urlencoding::encode(missing.to_str().unwrap())
    ))
    .command
    .unwrap();
    assert_eq!(authorize(&mut c, None, &gate).unwrap_err().status, 403);
    ui.join().unwrap();

    // Confirmed: the command now carries the canonical path.
    let (broker, gate) = gate_with(vec![], Duration::from_secs(5));
    let ui = answer_next(&broker, Answer::AllowOnce);
    let mut c = get(&url).command.unwrap();
    authorize(&mut c, None, &gate).unwrap();
    ui.join().unwrap();
    assert!(matches!(
        c,
        Command::OpenFile { ref path, .. } if *path == std::fs::canonicalize(&file).unwrap()
    ));

    // Confirmed but gone.
    let ui = answer_next(&broker, Answer::AllowOnce);
    let mut c = get(&format!(
        "/open_file?filename={}",
        urlencoding::encode(missing.to_str().unwrap())
    ))
    .command
    .unwrap();
    assert_eq!(authorize(&mut c, None, &gate).unwrap_err().status, 404);
    ui.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_confirmed_link_to_another_kind_of_file_is_refused() {
    let dir = scratch_dir("link");
    let secret = dir.join("secret.txt");
    std::fs::write(&secret, "x").unwrap();
    let link = dir.join("looks-fine.osm");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    let (broker, gate) = gate_with(vec![Permission::OpenFile], Duration::from_secs(5));
    let mut c = get(&format!(
        "/open_file?filename={}",
        urlencoding::encode(link.to_str().unwrap())
    ))
    .command
    .unwrap();
    assert_eq!(authorize(&mut c, None, &gate).unwrap_err().status, 403);
    assert!(broker.current().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// ----- the real listener --------------------------------------------------

/// Read a whole HTTP response from `stream`.
fn read_all(mut stream: std::net::TcpStream) -> String {
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    out
}

fn request(
    server: &tiny_http::Server,
    raw: &str,
    submit: &Arc<Submit>,
    gate: &Arc<Gate>,
) -> String {
    let addr = server.server_addr().to_ip().unwrap();
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.write_all(raw.as_bytes()).unwrap();
    serve_once(server, Duration::from_secs(5), submit, gate).unwrap();
    // The server closes the connection after its answer (Connection: close).
    read_all(stream)
}

fn recording_submit() -> (Arc<Mutex<Vec<Command>>>, Arc<Submit>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let submit: Arc<Submit> = Arc::new(move |c: Command| {
        s.lock().unwrap().push(c);
        true
    });
    (seen, submit)
}

fn assert_cors(response: &str) {
    let lower = response.to_ascii_lowercase();
    assert!(
        lower.contains("access-control-allow-origin: *"),
        "{response}"
    );
    assert!(
        lower.contains("access-control-allow-private-network: true"),
        "{response}"
    );
}

#[test]
fn server_answers_with_cors_and_private_network_headers() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let (seen, submit) = recording_submit();
    let (_broker, gate) = gate_with(
        vec![
            Permission::LoadApi,
            Permission::ChangeViewport,
            Permission::ChangeSelection,
        ],
        Duration::from_secs(5),
    );
    let gate = Arc::new(gate);

    let pre = request(
        &server,
        "OPTIONS /load_and_zoom HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://www.openstreetmap.org\r\nAccess-Control-Request-Private-Network: true\r\nConnection: close\r\n\r\n",
        &submit,
        &gate,
    );
    assert!(pre.starts_with("HTTP/1.1 204"), "{pre}");
    assert_cors(&pre);
    assert!(seen.lock().unwrap().is_empty());

    let version = request(
        &server,
        "GET /version HTTP/1.1\r\nHost: localhost:8111\r\nConnection: close\r\n\r\n",
        &submit,
        &gate,
    );
    assert!(version.starts_with("HTTP/1.1 200"), "{version}");
    assert_cors(&version);
    assert!(version.contains("\"protocolversion\""));

    let jsonp = request(
        &server,
        "GET /version?jsonp=cb HTTP/1.1\r\nHost: localhost:8111\r\nConnection: close\r\n\r\n",
        &submit,
        &gate,
    );
    assert!(jsonp.contains("cb({"), "{jsonp}");
    assert!(jsonp
        .to_ascii_lowercase()
        .contains("application/javascript"));

    let load = request(
        &server,
        "GET /load_object?objects=n1 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        &submit,
        &gate,
    );
    assert!(load.starts_with("HTTP/1.1 200"), "{load}");
    assert_eq!(seen.lock().unwrap().len(), 1);

    let rebind = request(
        &server,
        "GET /load_object?objects=n1 HTTP/1.1\r\nHost: attacker.example\r\nConnection: close\r\n\r\n",
        &submit,
        &gate,
    );
    assert!(rebind.starts_with("HTTP/1.1 403"), "{rebind}");
    assert_eq!(seen.lock().unwrap().len(), 1);

    // A HEAD request never carries out a command.
    let head = request(
        &server,
        "HEAD /load_object?objects=n1 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        &submit,
        &gate,
    );
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(seen.lock().unwrap().len(), 1);

    let busy: Arc<Submit> = Arc::new(|_| false);
    let busy = request(
        &server,
        "GET /load_object?objects=n1 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        &busy,
        &gate,
    );
    assert!(busy.starts_with("HTTP/1.1 503"), "{busy}");
}

#[test]
fn cors_headers_are_on_every_answer_of_the_new_commands() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let (seen, submit) = recording_submit();
    // Nothing is allowed, and nobody answers: each is refused after a moment.
    let (_broker, gate) = gate_with(vec![], Duration::from_millis(60));
    let gate = Arc::new(gate);
    for target in [
        "/import?url=http://127.0.0.1:9/a.osm",
        "/open_file?filename=/tmp/a.osm",
        "/load_data?data=%3Cosm/%3E",
        "/imagery?id=Bing",
        "/add_node?lat=1&lon=1",
        "/add_way?way=1,1;2,2",
    ] {
        let preflight = request(
            &server,
            &format!("OPTIONS {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://x.example\r\nAccess-Control-Request-Method: GET\r\nAccess-Control-Request-Private-Network: true\r\nConnection: close\r\n\r\n"),
            &submit,
            &gate,
        );
        assert!(
            preflight.starts_with("HTTP/1.1 204"),
            "{target}: {preflight}"
        );
        assert_cors(&preflight);

        let refused = request(
            &server,
            &format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://x.example\r\nConnection: close\r\n\r\n"),
            &submit,
            &gate,
        );
        assert!(refused.starts_with("HTTP/1.1 403"), "{target}: {refused}");
        assert_cors(&refused);
        assert!(refused.contains("not approved in time"), "{refused}");

        let rebound = request(
            &server,
            &format!(
                "GET {target} HTTP/1.1\r\nHost: attacker.example\r\nConnection: close\r\n\r\n"
            ),
            &submit,
            &gate,
        );
        assert!(rebound.starts_with("HTTP/1.1 403"), "{target}: {rebound}");
    }
    // Nothing reached the app.
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_user_who_allows_lets_the_request_through_the_real_listener() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let (seen, submit) = recording_submit();
    let (broker, gate) = gate_with(vec![], Duration::from_secs(10));
    let gate = Arc::new(gate);
    let ui = answer_next(&broker, Answer::AllowOnce);
    let response = request(
        &server,
        "GET /add_node?lat=1&lon=2&addtags=a%3Db HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://x.example\r\nConnection: close\r\n\r\n",
        &submit,
        &gate,
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(ui.join().unwrap().as_deref(), Some("add_node"));
    assert!(matches!(
        seen.lock().unwrap().as_slice(),
        [Command::AddNode { .. }]
    ));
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
    let fixture = Fixture::start(vec![
        // The Tasking Manager's task boundary address has no extension.
        (
            "/api/v2/projects/7/tasks/queries/xml/",
            "text/xml",
            BOUNDARY_XML.as_bytes().to_vec(),
        ),
        (
            "/small.gpx",
            "application/gpx+xml",
            b"<gpx version=\"1.1\"><wpt lat=\"1\" lon=\"2\"/></gpx>".to_vec(),
        ),
    ]);
    let boundary = fixture.url("/api/v2/projects/7/tasks/queries/xml/?tasks=1,2");

    // The request exactly as the Tasking Manager builds it.
    let target = format!(
        "/import?new_layer=true&layer_name={}&layer_locked=true&download_policy=never&upload_policy=never&url={}",
        urlencoding::encode("Boundary for task: 1,2 of TM Project #7 - Do not edit or upload"),
        urlencoding::encode(&boundary)
    );
    let raw = format!(
        "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:8111\r\nOrigin: https://tasks.hotosm.org\r\nReferer: https://tasks.hotosm.org/\r\nConnection: close\r\n\r\n"
    );

    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let queue = Arc::new(CommandQueue::default());
    let q = queue.clone();
    let submit: Arc<Submit> = Arc::new(move |c| q.push(c));
    let (broker, gate) = gate_with(vec![], Duration::from_secs(10));
    let gate = Arc::new(gate);

    // The user answers the dialog; the question names the page and address.
    let b = broker.clone();
    let ui = std::thread::spawn(move || {
        for _ in 0..5000 {
            if let Some((id, info)) = b.current() {
                b.answer(id, Answer::AllowOnce);
                return Some(info);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    });
    let response = request(&server, &raw, &submit, &gate);
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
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
    assert_eq!(
        extras.layer.layer_name.as_deref(),
        Some("Boundary for task: 1,2 of TM Project #7 - Do not edit or upload")
    );
    let bytes = files::fetch_limited(
        &crate::http::UreqClient,
        &url,
        files::MAX_IMPORT_BYTES,
        None,
    )
    .unwrap();
    let imported = files::parse_bytes(bytes, &files::name_hint_from_url(&url), None).unwrap();
    let files::Imported::Osm(loaded) = imported else {
        panic!("expected OSM data");
    };
    assert_eq!(loaded.report.nodes, 4);
    assert_eq!(loaded.report.ways, 1);

    // A file with an extension opens as what its name says.
    let gpx = files::fetch_limited(
        &crate::http::UreqClient,
        &fixture.url("/small.gpx"),
        files::MAX_IMPORT_BYTES,
        None,
    )
    .unwrap();
    assert!(matches!(
        files::parse_bytes(gpx, "small.gpx", None).unwrap(),
        files::Imported::Reference(_)
    ));

    // Too large, and an error status, are reported and not opened.
    assert!(matches!(
        files::fetch_limited(&crate::http::UreqClient, &url, 100, None),
        Err(files::ImportError::TooLarge)
    ));
    assert!(matches!(
        files::fetch_limited(
            &crate::http::UreqClient,
            &fixture.url("/missing"),
            1000,
            None
        ),
        Err(files::ImportError::Http(_))
    ));
}

#[test]
fn import_is_refused_end_to_end_when_the_user_denies() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let (seen, submit) = recording_submit();
    let (broker, gate) = gate_with(vec![], Duration::from_secs(10));
    let gate = Arc::new(gate);
    let ui = answer_next(&broker, Answer::Deny);
    let response = request(
        &server,
        "GET /import?url=http%3A%2F%2F127.0.0.1%3A9%2Fa.osm HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        &submit,
        &gate,
    );
    ui.join().unwrap();
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    assert!(response.contains("denied"), "{response}");
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_second_request_waits_for_the_first_question() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let (seen, submit) = recording_submit();
    let (broker, gate) = gate_with(vec![], Duration::from_secs(10));
    let gate = Arc::new(gate);
    let addr = server.server_addr().to_ip().unwrap();

    // MapRoulette sends several imports in a row; both wait their turn.
    let connect = |path: &str| {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        s.write_all(
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .unwrap();
        s
    };
    let first = connect("/import?url=http%3A%2F%2F127.0.0.1%3A9%2Fa.osm");
    serve_once(&server, Duration::from_secs(5), &submit, &gate).unwrap();
    let second = connect("/import?url=http%3A%2F%2F127.0.0.1%3A9%2Fb.osm");
    serve_once(&server, Duration::from_secs(5), &submit, &gate).unwrap();

    for expected in ["a.osm", "b.osm"] {
        let mut shown = None;
        for _ in 0..5000 {
            if let Some((id, info)) = broker.current() {
                shown = Some(info.details[0].1.clone());
                broker.answer(id, Answer::AllowOnce);
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(shown.unwrap().ends_with(expected));
    }
    assert!(read_all(first).starts_with("HTTP/1.1 200"));
    assert!(read_all(second).starts_with("HTTP/1.1 200"));
    assert_eq!(seen.lock().unwrap().len(), 2);
}

// ----- historical versions, against a fixture web server -------------------

const WAY_V2: &str = r#"<osm><way id="7" version="2" timestamp="2021-06-01T00:00:00Z">
    <nd ref="1"/><nd ref="2"/><tag k="highway" v="path"/></way></osm>"#;
const NODE1_HISTORY: &str = r#"<osm>
    <node id="1" version="1" timestamp="2020-01-01T00:00:00Z" lat="1.0" lon="1.0"/>
    <node id="1" version="2" timestamp="2022-01-01T00:00:00Z" lat="9.0" lon="9.0"/></osm>"#;
const NODE2_HISTORY: &str = r#"<osm>
    <node id="2" version="1" timestamp="2019-01-01T00:00:00Z" lat="2.0" lon="2.0"/></osm>"#;

fn route_of(path: &'static str, body: &str) -> (&'static str, &'static str, Vec<u8>) {
    (path, "text/xml", body.as_bytes().to_vec())
}

#[test]
fn a_historic_way_gets_its_nodes_as_they_were() {
    let fixture = Fixture::start(vec![
        route_of("/api/0.6/way/7/2", WAY_V2),
        route_of("/api/0.6/node/1/history", NODE1_HISTORY),
        route_of(
            "/api/0.6/node/1/1",
            r#"<osm><node id="1" version="1" timestamp="2020-01-01T00:00:00Z" lat="1.0" lon="1.0"/></osm>"#,
        ),
        route_of(
            "/api/0.6/node/1/2",
            r#"<osm><node id="1" version="2" timestamp="2022-01-01T00:00:00Z" lat="9.0" lon="9.0"/></osm>"#,
        ),
        route_of("/api/0.6/node/2/history", NODE2_HISTORY),
        route_of(
            "/api/0.6/node/2/1",
            r#"<osm><node id="2" version="1" timestamp="2019-01-01T00:00:00Z" lat="2.0" lon="2.0"/></osm>"#,
        ),
    ]);
    let got = history::fetch_version(
        &crate::http::UreqClient,
        &fixture.url(""),
        None,
        FeatureKind::Way,
        7,
        2,
    )
    .unwrap();
    assert!(!got.nodes_are_current);
    assert!(!got.members_missing);
    let way = &got.data.ways[&crate::ids::WayId(7)];
    assert_eq!(way.version, 2);
    // Node 1 is the version that existed in mid 2021, not the newer one.
    let n1 = &got.data.nodes[&crate::ids::NodeId(1)];
    assert_eq!((n1.version, n1.lat), (1, 1.0));
    assert_eq!(got.data.nodes.len(), 2);
}

#[test]
fn a_historic_way_falls_back_to_current_nodes_with_a_warning() {
    // Node 2's history is unavailable: the current nodes are used.
    let fixture = Fixture::start(vec![
        route_of("/api/0.6/way/7/2", WAY_V2),
        route_of("/api/0.6/node/1/history", NODE1_HISTORY),
        route_of(
            "/api/0.6/node/1/1",
            r#"<osm><node id="1" version="1" timestamp="2020-01-01T00:00:00Z" lat="1.0" lon="1.0"/></osm>"#,
        ),
        route_of(
            "/api/0.6/nodes",
            r#"<osm><node id="2" version="5" lat="2.5" lon="2.5"/></osm>"#,
        ),
    ]);
    let got = history::fetch_version(
        &crate::http::UreqClient,
        &fixture.url(""),
        None,
        FeatureKind::Way,
        7,
        2,
    )
    .unwrap();
    assert!(got.nodes_are_current);
    assert_eq!(got.data.nodes.len(), 2);
    assert_eq!(got.data.nodes[&crate::ids::NodeId(2)].version, 5);
    // The one that could be dated still is.
    assert_eq!(got.data.nodes[&crate::ids::NodeId(1)].version, 1);
}

#[test]
fn a_historic_node_and_relation() {
    let fixture = Fixture::start(vec![
        route_of(
            "/api/0.6/node/1/2",
            r#"<osm><node id="1" version="2" timestamp="2022-01-01T00:00:00Z" lat="9.0" lon="9.0"><tag k="a" v="b"/></node></osm>"#,
        ),
        route_of(
            "/api/0.6/relation/3/4",
            r#"<osm><relation id="3" version="4" timestamp="2022-01-01T00:00:00Z"><member type="way" ref="7" role="outer"/><tag k="type" v="multipolygon"/></relation></osm>"#,
        ),
    ]);
    let http = crate::http::UreqClient;
    let node =
        history::fetch_version(&http, &fixture.url(""), None, FeatureKind::Node, 1, 2).unwrap();
    assert_eq!(node.data.nodes[&crate::ids::NodeId(1)].version, 2);
    assert!(!node.nodes_are_current && !node.members_missing);
    let relation =
        history::fetch_version(&http, &fixture.url(""), None, FeatureKind::Relation, 3, 4).unwrap();
    assert_eq!(relation.data.relations.len(), 1);
    assert!(relation.members_missing);
    // A version that does not exist is an error, not an empty layer.
    assert!(
        history::fetch_version(&http, &fixture.url(""), None, FeatureKind::Node, 1, 99).is_err()
    );
}
