//! The modal dialogs are enumerated once, by `MapViewer::open_modals`; these
//! tests check that every kind of dialog shows up in it.

use super::*;
use gpui::TestAppContext;
use osm_gpui::coordinates::LatLon;
use osm_gpui::ui;

type Opener = fn(&mut MapViewer, &mut Window, &mut Context<MapViewer>);

fn view_window(cx: &mut TestAppContext) -> gpui::WindowHandle<gpui_component::Root> {
    cx.update(gpui_component::init);
    cx.add_window(|window, cx| {
        let view = cx.new(|cx| MapViewer::new(window, cx));
        gpui_component::Root::new(view, window, cx)
    })
}

fn view_of(
    window: gpui::WindowHandle<gpui_component::Root>,
    vcx: &mut gpui::VisualTestContext,
) -> gpui::Entity<MapViewer> {
    let root = window.root(vcx).unwrap();
    root.read_with(vcx, |root, _| root.view().clone())
        .downcast::<MapViewer>()
        .unwrap()
}

/// One opener per dialog of `MapViewer::open_modals`.
fn openers() -> Vec<(&'static str, Opener)> {
    vec![
        ("custom imagery", |v, w, cx| {
            v.dialogs.custom_imagery_dialog =
                Some(cx.new(|cx| ui::custom_imagery_dialog::CustomImageryDialog::new(w, cx)));
        }),
        ("esri layer", |v, w, cx| {
            let http = v.http.clone();
            v.dialogs.esri_layer_dialog =
                Some(cx.new(|cx| ui::esri_layer_dialog::EsriLayerDialog::new(http, w, cx)));
        }),
        ("pmtiles", |v, w, cx| {
            v.dialogs.pmtiles_dialog =
                Some(cx.new(|cx| ui::pmtiles_dialog::PmtilesDialog::new(w, cx)));
        }),
        ("quit confirm", |v, w, cx| {
            v.dialogs.quit_confirm_dialog =
                Some(cx.new(|cx| ui::quit_confirm_dialog::QuitConfirmDialog::new(w, cx)));
        }),
        ("delete layer", |v, w, cx| {
            let id = v.layer_manager.alloc_id();
            v.dialogs.delete_layer_dialog = Some(
                cx.new(|cx| ui::delete_layer_dialog::DeleteLayerDialog::new(id, "L", 0, w, cx)),
            );
        }),
        ("restore", |v, w, cx| {
            v.dialogs.restore_dialog =
                Some(cx.new(|cx| ui::restore_dialog::RestoreDialog::new(Vec::new(), w, cx)));
        }),
        ("find", |v, w, cx| {
            v.dialogs.find_dialog =
                Some(cx.new(|cx| {
                    ui::find_dialog::FindDialog::new(Default::default(), Vec::new(), w, cx)
                }));
        }),
        ("command palette", |v, w, cx| {
            v.dialogs.command_palette =
                Some(cx.new(|cx| {
                    ui::command_palette::CommandPalette::new(Vec::new(), Vec::new(), w, cx)
                }));
        }),
        ("about", |v, w, cx| {
            v.dialogs.about_dialog = Some(cx.new(|cx| ui::about_dialog::AboutDialog::new(w, cx)));
        }),
        ("update", |v, w, cx| {
            v.dialogs.update_dialog = Some(cx.new(|cx| {
                ui::update_dialog::UpdateDialog::new(
                    ui::update_dialog::UpdateStatus::UpToDate,
                    w,
                    cx,
                )
            }));
        }),
        ("settings", |v, w, cx| {
            v.dialogs.settings =
                Some(cx.new(|cx| ui::settings_window::SettingsWindow::new(None, w, cx)));
        }),
        ("nsi", |v, w, cx| {
            v.dialogs.nsi_dialog = Some(cx.new(|cx| ui::nsi_dialog::NsiPresetDialog::new(w, cx)));
        }),
        ("preset picker", |v, w, cx| {
            v.dialogs.preset_picker_dialog = Some(cx.new(|cx| {
                ui::preset_picker_dialog::PresetPickerDialog::new(Vec::new(), Vec::new(), w, cx)
            }));
        }),
        ("opening hours", |v, w, cx| {
            v.dialogs.opening_hours_dialog =
                Some(cx.new(|cx| {
                    ui::opening_hours_dialog::OpeningHoursDialog::new("Hours", "", w, cx)
                }));
        }),
        ("relation picker", |v, w, cx| {
            v.dialogs.relation_picker_dialog = Some(cx.new(|cx| {
                ui::relation_picker_dialog::RelationPickerDialog::new(Vec::new(), w, cx)
            }));
        }),
        ("parallel way", |v, w, cx| {
            v.dialogs.parallel_dialog = Some(
                cx.new(|cx| ui::parallel_dialog::ParallelDialog::new(Default::default(), w, cx)),
            );
        }),
        ("terrace", |v, w, cx| {
            v.dialogs.terrace_dialog =
                Some(cx.new(|cx| ui::terrace_dialog::TerraceDialog::new(4, w, cx)));
        }),
        ("revert changeset", |v, w, cx| {
            v.dialogs.revert_dialog =
                Some(cx.new(|cx| ui::revert_changeset_dialog::RevertChangesetDialog::new(w, cx)));
        }),
        ("download object", |v, w, cx| {
            v.dialogs.download_object_dialog =
                Some(cx.new(|cx| ui::download_object_dialog::DownloadObjectDialog::new(w, cx)));
        }),
        ("join live session", |v, w, cx| {
            v.dialogs.join_live_dialog =
                Some(cx.new(|cx| ui::join_live_dialog::JoinLiveDialog::new(None, w, cx)));
        }),
        ("upload", |v, w, cx| {
            v.dialogs.upload_dialog =
                Some(cx.new(|cx| ui::upload_dialog::UploadDialog::new(w, cx, Vec::new())));
        }),
        ("sign in", |v, w, cx| {
            v.dialogs.sign_in_dialog = Some(cx.new(|cx| {
                ui::sign_in_dialog::SignInDialog::new(
                    ui::sign_in_dialog::SignInPurpose::Upload,
                    w,
                    cx,
                )
            }));
        }),
        ("notice", |v, w, cx| {
            v.dialogs.notice_dialog =
                Some(cx.new(|cx| ui::notice_dialog::NoticeDialog::new("t", "m", w, cx)));
        }),
        ("new note", |v, w, cx| {
            v.open_new_note_dialog(LatLon::new(1.0, 2.0), w, cx)
        }),
    ]
}

fn assert_each_opens(names: &[&str], cx: &mut TestAppContext) {
    for (name, open) in openers().into_iter().filter(|(n, _)| names.contains(n)) {
        let window = view_window(cx);
        let vcx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let view = view_of(window, vcx);
        view.update_in(vcx, |view, window, cx| {
            assert!(!view.any_dialog_open(cx), "{name}: nothing open at start");
            open(view, window, cx);
            assert!(view.any_dialog_open(cx), "{name}: dialog counts as open");
            assert_eq!(view.open_modals(cx).len(), 1, "{name}");
        });
    }
}

#[gpui::test]
fn parallel_restore_and_new_note_dialogs_count_as_open(cx: &mut TestAppContext) {
    assert_each_opens(&["parallel way", "terrace", "restore", "new note"], cx);
}

#[gpui::test]
fn every_dialog_in_the_modal_list_counts_as_open(cx: &mut TestAppContext) {
    let all: Vec<&str> = openers().into_iter().map(|(n, _)| n).collect();
    assert_each_opens(&all, cx);
}

#[gpui::test]
fn all_dialogs_open_together_are_all_listed(cx: &mut TestAppContext) {
    let window = view_window(cx);
    let vcx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    let view = view_of(window, vcx);
    view.update_in(vcx, |view, window, cx| {
        let openers = openers();
        for (_, open) in &openers {
            open(view, window, cx);
        }
        assert_eq!(view.open_modals(cx).len(), openers.len());
    });
}

/// Open `build` as the only dialog of a window, draw it, run `act`, and return
/// the names `name` gives to the events it emitted meanwhile. Dialogs are
/// built on their own here because the opener table above bypasses the
/// subscriptions the host sets up to close them.
fn dialog_events<D, E>(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut Context<D>) -> D + 'static,
    name: fn(&E) -> String,
    act: impl FnOnce(&mut gpui::VisualTestContext, &gpui::Entity<D>),
) -> Vec<String>
where
    D: gpui::Render + gpui::EventEmitter<E> + 'static,
    E: 'static,
{
    use std::cell::RefCell;
    use std::rc::Rc;

    cx.update(gpui_component::init);
    let window = cx.add_window(|window, cx| {
        let dialog = cx.new(|cx| build(window, cx));
        gpui_component::Root::new(dialog, window, cx)
    });
    let vcx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    let root = window.root(vcx).unwrap();
    let dialog: gpui::Entity<D> = root
        .read_with(vcx, |root, _| root.view().clone())
        .downcast()
        .unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    let _sub = vcx.update(|_, cx| {
        cx.subscribe(&dialog, move |_, event: &E, _| {
            sink.borrow_mut().push(name(event))
        })
    });
    vcx.draw(
        gpui::point(gpui::px(0.0), gpui::px(0.0)),
        gpui::size(
            gpui::AvailableSpace::Definite(gpui::px(1200.0)),
            gpui::AvailableSpace::Definite(gpui::px(800.0)),
        ),
        |_, _| gpui::AnyView::from(root.clone()),
    );
    act(vcx, &dialog);
    let events = seen.borrow().clone();
    events
}

fn press<D: 'static>(
    keys: &'static [&'static str],
) -> impl FnOnce(&mut gpui::VisualTestContext, &gpui::Entity<D>) {
    move |vcx, _| {
        for key in keys {
            vcx.simulate_keystrokes(key);
        }
    }
}

fn click_outside(vcx: &mut gpui::VisualTestContext) {
    vcx.simulate_click(
        gpui::point(gpui::px(10.0), gpui::px(10.0)),
        gpui::Modifiers::none(),
    );
}

macro_rules! closes_on_escape {
    ($cx:expr, $build:expr, $event:ty, $closing:pat) => {{
        let events = dialog_events(
            $cx,
            $build,
            |e: &$event| {
                if matches!(e, $closing) {
                    "closed"
                } else {
                    "other"
                }
                .to_string()
            },
            press(&["escape"]),
        );
        assert_eq!(events, ["closed"]);
    }};
}

gpui::actions!(palette_test, [PaletteA, PaletteB, PaletteOff]);

fn palette_test_entries() -> Vec<ui::command_palette::PaletteEntry> {
    let entry = |path: &str, disabled: bool, action: Box<dyn gpui::Action>| {
        ui::command_palette::PaletteEntry {
            path: path.to_string().into(),
            shortcut: None,
            checked: false,
            disabled,
            action,
        }
    };
    vec![
        entry("Mode › Select", false, Box::new(PaletteA)),
        entry("Mode › Add", false, Box::new(PaletteB)),
        entry("Mode › Add Off", true, Box::new(PaletteOff)),
    ]
}

fn palette_run_names(cx: &mut TestAppContext, keys: &'static [&'static str]) -> Vec<String> {
    dialog_events(
        cx,
        |w, cx| ui::command_palette::CommandPalette::new(palette_test_entries(), Vec::new(), w, cx),
        |e: &ui::command_palette::PaletteEvent| match e {
            ui::command_palette::PaletteEvent::Run { path, .. } => format!("run {path}"),
            ui::command_palette::PaletteEvent::Cancelled => "cancelled".to_string(),
            _ => String::new(),
        },
        |vcx, _| {
            for key in keys {
                if *key == "enter" {
                    // `simulate_keystrokes` would type a newline into the
                    // search field, which gpui cannot shape.
                    vcx.simulate_event(gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke {
                            modifiers: gpui::Modifiers::none(),
                            key: "enter".into(),
                            key_char: Some(String::new()),
                        },
                        is_held: false,
                        prefer_character_input: false,
                    });
                } else {
                    vcx.simulate_keystrokes(key);
                }
            }
        },
    )
    .into_iter()
    // Query changes are reported on every keystroke; only picks matter here.
    .filter(|e| !e.is_empty())
    .collect()
}

#[gpui::test]
fn palette_enter_runs_the_best_typed_match(cx: &mut TestAppContext) {
    assert_eq!(
        palette_run_names(cx, &["a", "d", "d", "enter"]),
        ["run Mode › Add"]
    );
}

#[gpui::test]
fn palette_arrows_move_the_highlight(cx: &mut TestAppContext) {
    assert_eq!(
        palette_run_names(cx, &["down", "enter"]),
        ["run Mode › Add"]
    );
}

#[gpui::test]
fn palette_does_not_run_a_disabled_row(cx: &mut TestAppContext) {
    assert!(palette_run_names(cx, &["down", "down", "enter"]).is_empty());
}

#[gpui::test]
fn escape_closes_every_dialog_in_its_initial_state(cx: &mut TestAppContext) {
    use ui::*;
    closes_on_escape!(
        cx,
        custom_imagery_dialog::CustomImageryDialog::new,
        custom_imagery_dialog::DialogEvent,
        custom_imagery_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| esri_layer_dialog::EsriLayerDialog::new(osm_gpui::http::default_client(), w, cx),
        esri_layer_dialog::DialogEvent,
        esri_layer_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        pmtiles_dialog::PmtilesDialog::new,
        pmtiles_dialog::DialogEvent,
        pmtiles_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        quit_confirm_dialog::QuitConfirmDialog::new,
        quit_confirm_dialog::DialogEvent,
        quit_confirm_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| delete_layer_dialog::DeleteLayerDialog::new(
            osm_gpui::layers::LayerId(1),
            "L",
            0,
            w,
            cx
        ),
        delete_layer_dialog::DialogEvent,
        delete_layer_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| restore_dialog::RestoreDialog::new(Vec::new(), w, cx),
        restore_dialog::DialogEvent,
        restore_dialog::DialogEvent::Later
    );
    closes_on_escape!(
        cx,
        |w, cx| find_dialog::FindDialog::new(Default::default(), Vec::new(), w, cx),
        find_dialog::DialogEvent,
        find_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| command_palette::CommandPalette::new(Vec::new(), Vec::new(), w, cx),
        command_palette::PaletteEvent,
        command_palette::PaletteEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        about_dialog::AboutDialog::new,
        about_dialog::DialogEvent,
        about_dialog::DialogEvent::Closed
    );
    closes_on_escape!(
        cx,
        |w, cx| update_dialog::UpdateDialog::new(update_dialog::UpdateStatus::UpToDate, w, cx),
        update_dialog::DialogEvent,
        update_dialog::DialogEvent::Closed
    );
    closes_on_escape!(
        cx,
        |w, cx| settings_window::SettingsWindow::new(None, w, cx),
        settings_window::SettingsEvent,
        settings_window::SettingsEvent::Closed
    );
    closes_on_escape!(
        cx,
        nsi_dialog::NsiPresetDialog::new,
        nsi_dialog::DialogEvent,
        nsi_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| preset_picker_dialog::PresetPickerDialog::new(Vec::new(), Vec::new(), w, cx),
        preset_picker_dialog::DialogEvent,
        preset_picker_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| opening_hours_dialog::OpeningHoursDialog::new("Hours", "", w, cx),
        opening_hours_dialog::DialogEvent,
        opening_hours_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| relation_picker_dialog::RelationPickerDialog::new(Vec::new(), w, cx),
        relation_picker_dialog::DialogEvent,
        relation_picker_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| parallel_dialog::ParallelDialog::new(Default::default(), w, cx),
        parallel_dialog::DialogEvent,
        parallel_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| terrace_dialog::TerraceDialog::new(4, w, cx),
        terrace_dialog::DialogEvent,
        terrace_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        revert_changeset_dialog::RevertChangesetDialog::new,
        revert_changeset_dialog::DialogEvent,
        revert_changeset_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        download_object_dialog::DownloadObjectDialog::new,
        download_object_dialog::DialogEvent,
        download_object_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| join_live_dialog::JoinLiveDialog::new(None, w, cx),
        join_live_dialog::DialogEvent,
        join_live_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| upload_dialog::UploadDialog::new(w, cx, Vec::new()),
        upload_dialog::DialogEvent,
        upload_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| sign_in_dialog::SignInDialog::new(sign_in_dialog::SignInPurpose::Upload, w, cx),
        sign_in_dialog::DialogEvent,
        sign_in_dialog::DialogEvent::Cancelled
    );
    closes_on_escape!(
        cx,
        |w, cx| notice_dialog::NoticeDialog::new("t", "m", w, cx),
        notice_dialog::DialogEvent,
        notice_dialog::DialogEvent::Closed
    );
    closes_on_escape!(
        cx,
        |w, cx| note_dialog::NewNoteDialog::new(LatLon::new(1.0, 2.0), w, cx),
        note_dialog::DialogEvent,
        note_dialog::DialogEvent::Cancelled
    );
}

fn sign_in_event(e: &ui::sign_in_dialog::DialogEvent) -> String {
    match e {
        ui::sign_in_dialog::DialogEvent::OpenSettings => "open-settings",
        ui::sign_in_dialog::DialogEvent::Cancelled => "cancelled",
    }
    .to_string()
}

#[gpui::test]
fn sign_in_enter_opens_settings_and_escape_cancels(cx: &mut TestAppContext) {
    use ui::sign_in_dialog::{SignInDialog, SignInPurpose};
    let build = |w: &mut Window, cx: &mut Context<SignInDialog>| {
        SignInDialog::new(SignInPurpose::Upload, w, cx)
    };
    assert_eq!(
        dialog_events(cx, build, sign_in_event, press(&["enter"])),
        ["open-settings"]
    );
    assert_eq!(
        dialog_events(cx, build, sign_in_event, press(&["a", "escape"])),
        ["cancelled"]
    );
}

fn relation_event(e: &ui::relation_picker_dialog::DialogEvent) -> String {
    match e {
        ui::relation_picker_dialog::DialogEvent::Submitted(id) => format!("submitted {id}"),
        ui::relation_picker_dialog::DialogEvent::Cancelled => "cancelled".to_string(),
    }
}

#[gpui::test]
fn relation_picker_arrows_move_the_selection_and_enter_submits_it(cx: &mut TestAppContext) {
    use osm_gpui::relations::RelationChoice;
    use ui::relation_picker_dialog::RelationPickerDialog;
    let build = |w: &mut Window, cx: &mut Context<RelationPickerDialog>| {
        let choices = [(10, "A"), (20, "B")]
            .map(|(id, name)| RelationChoice {
                id: RelationId(id),
                name: name.to_string(),
                member_count: 1,
            })
            .to_vec();
        RelationPickerDialog::new(choices, w, cx)
    };
    for (keys, expected) in [
        (&["enter"][..], "submitted 10"),
        (&["down", "enter"][..], "submitted 20"),
        (&["down", "down", "enter"][..], "submitted 20"),
        (&["down", "up", "enter"][..], "submitted 10"),
        (&["up", "enter"][..], "submitted 10"),
    ] {
        let events = dialog_events(cx, build, relation_event, |vcx, _| {
            for key in keys {
                if *key == "enter" {
                    // `simulate_keystrokes` would type a newline into the
                    // search field, which gpui cannot shape.
                    vcx.simulate_event(gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke {
                            modifiers: gpui::Modifiers::none(),
                            key: "enter".into(),
                            key_char: Some(String::new()),
                        },
                        is_held: false,
                        prefer_character_input: false,
                    });
                } else {
                    vcx.simulate_keystrokes(key);
                }
            }
        });
        assert_eq!(events, [expected], "{keys:?}");
    }
}

#[gpui::test]
fn find_up_arrow_twice_shows_the_second_newest_query(cx: &mut TestAppContext) {
    use ui::find_dialog::{DialogEvent, FindDialog};
    let build = |w: &mut Window, cx: &mut Context<FindDialog>| {
        let history = ["newest", "older", "oldest"].map(String::from).to_vec();
        FindDialog::new(Default::default(), history, w, cx)
    };
    let _ = dialog_events(
        cx,
        build,
        |_: &DialogEvent| String::new(),
        |vcx, dialog| {
            let shown =
                |vcx: &mut gpui::VisualTestContext| dialog.read_with(vcx, |d, cx| d.query_text(cx));
            vcx.simulate_keystrokes("up");
            vcx.run_until_parked();
            assert_eq!(shown(vcx), "newest");
            vcx.simulate_keystrokes("up");
            vcx.run_until_parked();
            assert_eq!(shown(vcx), "older");
            vcx.simulate_keystrokes("down");
            vcx.run_until_parked();
            assert_eq!(shown(vcx), "newest");
            vcx.simulate_keystrokes("down");
            vcx.run_until_parked();
            assert_eq!(shown(vcx), "");
        },
    );
}

#[gpui::test]
fn new_note_ignores_escape_while_sending_and_enter_never_submits(cx: &mut TestAppContext) {
    use ui::note_dialog::{DialogEvent, NewNoteDialog};
    let build = |w: &mut Window, cx: &mut Context<NewNoteDialog>| {
        NewNoteDialog::new(LatLon::new(1.0, 2.0), w, cx)
    };
    let name = |e: &DialogEvent| match e {
        DialogEvent::Submit(_) => "submit".to_string(),
        DialogEvent::Cancelled => "cancelled".to_string(),
    };
    let busy = dialog_events(cx, build, name, |vcx, dialog| {
        dialog.update(vcx, |d, cx| d.begin(cx));
        vcx.simulate_keystrokes("escape");
    });
    assert!(busy.is_empty());
    let enter = dialog_events(cx, build, name, |vcx, dialog| {
        dialog.update_in(vcx, |d, w, cx| d.set_text("hello", w, cx));
        vcx.simulate_keystrokes("enter");
    });
    assert!(enter.is_empty());
}

#[gpui::test]
fn the_pickers_close_when_the_backdrop_is_clicked_but_sign_in_does_not(cx: &mut TestAppContext) {
    use ui::preset_picker_dialog::{DialogEvent, PresetPickerDialog};
    let events = dialog_events(
        cx,
        |w, cx| PresetPickerDialog::new(Vec::new(), Vec::new(), w, cx),
        |e: &DialogEvent| match e {
            DialogEvent::Cancelled => "cancelled".to_string(),
            _ => "other".to_string(),
        },
        |vcx, _| click_outside(vcx),
    );
    assert_eq!(events, ["cancelled"]);

    let events = dialog_events(
        cx,
        |w, cx| ui::relation_picker_dialog::RelationPickerDialog::new(Vec::new(), w, cx),
        relation_event,
        |vcx, _| click_outside(vcx),
    );
    assert_eq!(events, ["cancelled"]);

    let events = dialog_events(
        cx,
        ui::nsi_dialog::NsiPresetDialog::new,
        |e: &ui::nsi_dialog::DialogEvent| match e {
            ui::nsi_dialog::DialogEvent::Cancelled => "cancelled".to_string(),
            _ => "other".to_string(),
        },
        |vcx, _| click_outside(vcx),
    );
    assert_eq!(events, ["cancelled"]);

    use ui::sign_in_dialog::{SignInDialog, SignInPurpose};
    let events = dialog_events(
        cx,
        |w, cx| SignInDialog::new(SignInPurpose::Upload, w, cx),
        sign_in_event,
        |vcx, _| click_outside(vcx),
    );
    assert!(events.is_empty());
}

/// The closed way 10 over nodes 1 to 4, tagged `tags`.
fn closed_way(tags: &[(&str, &str)]) -> OsmData {
    crate::test_support::Build::new()
        .nodes(&[1, 2, 3, 4])
        .way(10, &[1, 2, 3, 4, 1], tags)
        .done()
}

/// Open Change Feature Type on `target` in a layer holding `data` while the
/// filters keyed `hidden` are hidden, and run `act`. Returns whether the
/// picker is still open and the target's tags.
fn change_type_of(
    cx: &mut TestAppContext,
    data: OsmData,
    target: (osm_gpui::selection::FeatureKind, i64),
    hidden: &[&str],
    act: impl FnOnce(&mut gpui::VisualTestContext, &gpui::Entity<MapViewer>),
) -> (bool, Vec<(String, String)>) {
    use crate::test_support::{activate_osm_layer, select_features, sorted_tags};
    use osm_gpui::feature_filters::FeatureFilterSet;

    let window = view_window(cx);
    let vcx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    let view = view_of(window, vcx);
    let hidden: Vec<String> = hidden.iter().map(|k| k.to_string()).collect();
    let layer = view.update_in(vcx, |view, window, cx| {
        let layer = activate_osm_layer(view, "L", data, EditMode::Select);
        // Tests have no settings store, so the filters are set directly.
        view.layer_manager
            .find_layer_mut(layer)
            .and_then(|l| l.as_osm_mut())
            .expect("an OSM layer")
            .set_feature_filters(Arc::new(FeatureFilterSet::new(&[], &hidden)));
        select_features(view, layer, &[target]);
        view.on_change_feature_type(&ChangeFeatureType, window, cx);
        assert!(view.dialogs.preset_picker_dialog.is_some(), "it opens");
        layer
    });
    act(vcx, &view);
    view.read_with(vcx, |view, _| {
        (
            view.dialogs.preset_picker_dialog.is_some(),
            sorted_tags(view, layer, target.0, target.1).unwrap(),
        )
    })
}

/// Press `keys` in the focused search field.
fn press_in_search_field(vcx: &mut gpui::VisualTestContext, keys: &[&str]) {
    for key in keys {
        if *key == "enter" {
            // `simulate_keystrokes` would type a newline into the search
            // field, which gpui cannot shape.
            vcx.simulate_event(gpui::KeyDownEvent {
                keystroke: gpui::Keystroke {
                    modifiers: gpui::Modifiers::none(),
                    key: "enter".into(),
                    key_char: Some(String::new()),
                },
                is_held: false,
                prefer_character_input: false,
            });
        } else {
            vcx.simulate_keystrokes(key);
        }
    }
}

#[gpui::test]
fn a_feature_type_hidden_in_map_features_cannot_be_chosen(cx: &mut TestAppContext) {
    use crate::test_support::{pairs, N, W};

    /// Change the type of `target` in `closed_way(way_tags)` with `keys`.
    fn pressing(
        cx: &mut TestAppContext,
        way_tags: &[(&str, &str)],
        target: (osm_gpui::selection::FeatureKind, i64),
        hidden: &[&str],
        keys: &[&str],
    ) -> (bool, Vec<(String, String)>) {
        change_type_of(cx, closed_way(way_tags), target, hidden, |vcx, _| {
            press_in_search_field(vcx, keys)
        })
    }
    // Park is the first type on an area's list that is no building, five
    // rows down.
    const PARK: &[&str] = &["down", "down", "down", "down", "down", "enter"];

    // An untagged outline. Nothing hidden: Enter applies the first type,
    // Building.
    assert_eq!(
        pressing(cx, &[], (W, 10), &[], &["enter"]),
        (false, pairs(&[("building", "yes")]))
    );
    // Buildings hidden: the building types at the top of the list are greyed
    // out, so the highlight starts on the first type that can be chosen, Park,
    // and Enter applies it.
    assert_eq!(
        pressing(cx, &[], (W, 10), &["buildings"], &["enter"]),
        (false, pairs(&[("leisure", "park")]))
    );
    // Up from there has no type to go to: the greyed-out rows are skipped, so
    // Enter still applies Park.
    assert_eq!(
        pressing(cx, &[], (W, 10), &["buildings"], &["up", "up", "enter"]),
        (false, pairs(&[("leisure", "park")]))
    );

    // A building. The switch to Park takes its building tag away, so with
    // land use hidden Park is greyed out and the arrow keys skip it: the same
    // five presses end one row further down, on Water.
    let building = [("building", "yes")];
    assert_eq!(
        pressing(cx, &building, (W, 10), &["landuse"], PARK),
        (false, pairs(&[("natural", "water")]))
    );
    // ...while House, one row down, can be with buildings hidden: the way is
    // among them already.
    assert_eq!(
        pressing(cx, &building, (W, 10), &["buildings"], &["down", "enter"]),
        (false, pairs(&[("building", "house")]))
    );

    // A vertex is never hidden for its own tags, so with points hidden Enter
    // applies its first type, Crossing.
    assert_eq!(
        pressing(cx, &[], (N, 1), &["points"], &["enter"]),
        (false, pairs(&[("highway", "crossing")]))
    );
}

#[gpui::test]
fn a_feature_type_is_applied_to_every_selected_point_as_one_undo_step(cx: &mut TestAppContext) {
    use crate::test_support::{activate_osm_layer, pairs, select_features, sorted_tags, N};

    let window = view_window(cx);
    let vcx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    let view = view_of(window, vcx);
    let layer = view.update_in(vcx, |view, window, cx| {
        let data = crate::test_support::Build::new().nodes(&[1, 2]).done();
        let layer = activate_osm_layer(view, "L", data, EditMode::Select);
        select_features(view, layer, &[(N, 1), (N, 2)]);
        view.on_change_feature_type(&ChangeFeatureType, window, cx);
        assert!(view.dialogs.preset_picker_dialog.is_some(), "it opens");
        layer
    });
    vcx.run_until_parked();
    let row = vcx
        .debug_bounds("preset-picker-row-0")
        .expect("the first row is drawn");
    vcx.simulate_click(row.center(), gpui::Modifiers::none());

    let tags = |view: &MapViewer| [1, 2].map(|id| sorted_tags(view, layer, N, id).unwrap());
    view.update_in(vcx, |view, window, cx| {
        let [first, second] = tags(view);
        assert!(!first.is_empty(), "the preset's tags are written");
        assert_eq!(first, second);
        view.on_undo(&Undo, window, cx);
        assert_eq!(tags(view), [pairs(&[]), pairs(&[])]);
    });
}

#[gpui::test]
fn a_click_on_a_feature_type_hidden_in_map_features_does_nothing(cx: &mut TestAppContext) {
    use crate::test_support::{pairs, W};

    fn click_the_first_row(vcx: &mut gpui::VisualTestContext, _: &gpui::Entity<MapViewer>) {
        let row = vcx
            .debug_bounds("preset-picker-row-0")
            .expect("the first row is drawn");
        vcx.simulate_click(row.center(), gpui::Modifiers::none());
    }

    // Nothing hidden: the click applies the first type, Building.
    assert_eq!(
        change_type_of(cx, closed_way(&[]), (W, 10), &[], click_the_first_row),
        (false, pairs(&[("building", "yes")]))
    );
    // Buildings hidden: the same click does nothing and the picker stays.
    assert_eq!(
        change_type_of(
            cx,
            closed_way(&[]),
            (W, 10),
            &["buildings"],
            click_the_first_row
        ),
        (true, Vec::new())
    );
}

fn extensions_event(e: &ui::extensions_page::PageEvent) -> String {
    format!("{e:?}")
}

#[gpui::test]
fn uninstalling_an_extension_asks_first_and_cancel_backs_out(cx: &mut TestAppContext) {
    use ui::extensions_page::{Confirm, ExtensionsPage, Model, Row};
    let build = |w: &mut Window, cx: &mut Context<ExtensionsPage>| {
        let model = Model {
            rows: vec![Row {
                id: "maproulette".into(),
                name: "MapRoulette".into(),
                installed_version: Some("0.1.0".into()),
                enabled: true,
                compatible: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        ExtensionsPage::new(model, w, cx)
    };

    // Asking, then Cancel: nothing is uninstalled.
    let events = dialog_events(cx, build, extensions_event, |vcx, dialog| {
        dialog.update(vcx, |d, cx| d.ask_uninstall("maproulette", cx));
        assert_eq!(
            dialog.read_with(vcx, |d, _| d.confirming().cloned()),
            Some(Confirm::Uninstall("maproulette".into()))
        );
        dialog.update(vcx, |d, cx| d.cancel_confirm(cx));
        assert_eq!(dialog.read_with(vcx, |d, _| d.confirming().cloned()), None);
    });
    assert!(events.is_empty(), "{events:?}");

    // Asking, then confirming: one Uninstall.
    let events = dialog_events(cx, build, extensions_event, |vcx, dialog| {
        dialog.update(vcx, |d, cx| {
            d.ask_uninstall("maproulette", cx);
            d.confirm(cx);
        });
    });
    assert_eq!(events, [r#"Uninstall("maproulette")"#]);
}

fn join_live_event(e: &ui::join_live_dialog::DialogEvent) -> String {
    match e {
        ui::join_live_dialog::DialogEvent::Submit { link } => format!("Submit({link})"),
        ui::join_live_dialog::DialogEvent::Cancelled => "Cancelled".into(),
    }
}

#[gpui::test]
fn join_live_dialog_joins_only_a_session_link(cx: &mut TestAppContext) {
    use ui::join_live_dialog::JoinLiveDialog;
    // Not a session link: an error, and the dialog stays.
    let events = dialog_events(
        cx,
        |w, cx| JoinLiveDialog::new(None, w, cx),
        join_live_event,
        |vcx, dialog| {
            dialog.update_in(vcx, |d, w, cx| {
                d.set_text("https://www.openstreetmap.org/", w, cx);
                d.press_join(cx);
            });
            assert!(dialog.read_with(vcx, |d, _| d.error().is_some()));
        },
    );
    assert!(events.is_empty(), "{events:?}");

    // Opened with a link from the clipboard: Join submits it, trimmed.
    let events = dialog_events(
        cx,
        |w, cx| {
            JoinLiveDialog::new(
                Some(" https://live.mapki.com/s/abcdef0123456789 ".into()),
                w,
                cx,
            )
        },
        join_live_event,
        |vcx, dialog| dialog.update(vcx, |d, cx| d.press_join(cx)),
    );
    assert_eq!(
        events,
        ["Submit(https://live.mapki.com/s/abcdef0123456789)"]
    );
}
