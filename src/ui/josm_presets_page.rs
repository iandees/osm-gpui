//! Settings > Presets: the JOSM tagging preset files the user added, with a
//! switch for each, a field to add one from a path or URL, and what each file
//! left out.
//!
//! The page owns its state and talks to [`crate::josm_preset_store`]
//! directly; each change re-applies the running presets at once.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{div, prelude::*, Context, Entity, SharedString, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    label::Label,
    switch::Switch,
    v_flex, ActiveTheme as _, Disableable as _, Sizable as _,
};

use crate::http::HttpClient;
use crate::josm_preset_store::{self, PresetFile};
use crate::tr;
use crate::ui::style::muted_text_size;

/// Skipped elements listed under a file before "and N more".
const SHOWN_SKIPPED: usize = 8;

pub struct JosmPresetsPage {
    input: Entity<InputState>,
    files: Vec<PresetFile>,
    status: Option<(SharedString, bool)>,
    busy: bool,
    http: Arc<dyn HttpClient>,
    dir: Option<PathBuf>,
}

impl JosmPresetsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("settings.presets.location_placeholder"))
        });
        let dir = josm_preset_store::default_dir();
        let files = dir
            .as_deref()
            .map(josm_preset_store::load_index)
            .unwrap_or_default()
            .files;
        Self {
            input,
            files,
            status: None,
            busy: false,
            http: crate::http::default_client(),
            dir,
        }
    }

    /// Run `job` (file and network work and parsing) on a background thread,
    /// read the enabled files there too, and only apply the result here: a
    /// slow or odd file cannot freeze the window. `job` returns the status
    /// line to show, or an error.
    fn run_job<F>(&mut self, cx: &mut Context<Self>, job: F)
    where
        F: FnOnce(&std::path::Path, &dyn HttpClient) -> Result<SharedString, String>
            + Send
            + 'static,
    {
        let Some(dir) = self.dir.clone() else {
            self.status = Some((tr!("settings.presets.no_storage"), true));
            cx.notify();
            return;
        };
        self.busy = true;
        self.status = Some((tr!("settings.presets.working"), false));
        cx.notify();
        let http = self.http.clone();
        cx.spawn(async move |this, cx| {
            let (outcome, prepared) = cx
                .background_executor()
                .spawn(async move {
                    let outcome = job(&dir, http.as_ref());
                    (outcome, josm_preset_store::prepare(&dir))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                josm_preset_store::apply(&prepared);
                this.files = prepared.index.files;
                match outcome {
                    Ok(status) => this.status = (!status.is_empty()).then_some((status, false)),
                    Err(e) => this.status = Some((tr!("settings.presets.error", error = e), true)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_typed(&mut self, cx: &mut Context<Self>) {
        let location = self.input.read(cx).value().trim().to_string();
        if !location.is_empty() {
            self.load_location(location, cx);
        }
    }

    /// Read `location` (a path or a URL) off the UI thread and keep it.
    fn load_location(&mut self, location: String, cx: &mut Context<Self>) {
        self.run_job(cx, move |dir, http| {
            let text = josm_preset_store::read_source(&location, http)?;
            let fetched = crate::style::custom::is_url(&location).then(josm_preset_store::now);
            let name = josm_preset_store::name_for(&location);
            josm_preset_store::add(dir, &name, &location, &text, fetched)?;
            Ok(tr!("settings.presets.added", name = name))
        });
    }

    fn set_enabled(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        let id = id.to_string();
        self.run_job(cx, move |dir, _| {
            josm_preset_store::set_enabled(dir, &id, on)?;
            Ok(SharedString::default())
        });
    }

    fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_string();
        self.run_job(cx, move |dir, _| {
            josm_preset_store::remove(dir, &id)?;
            Ok(SharedString::default())
        });
    }

    fn render_file(
        &self,
        index: usize,
        file: &PresetFile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let id = file.id.clone();
        let toggle_id = id.clone();
        let remove_id = id.clone();
        let refresh_source = file.source.clone();
        let origin = match &file.fetched_at {
            Some(t) => tr!(
                "settings.presets.fetched",
                date = t.chars().take(10).collect::<String>()
            ),
            None => tr!("settings.presets.from_file"),
        };
        let summary = tr!(
            "settings.presets.summary",
            presets = file.presets,
            fields = file.fields,
            skipped = file.skipped_count()
        );
        let mut col = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Switch::new(("josm-presets-enabled", index))
                            .checked(file.enabled)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                this.set_enabled(&toggle_id, *on, cx)
                            })),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(file.name.clone()))
                    .child(
                        Button::new(("josm-presets-refresh", index))
                            .small()
                            .ghost()
                            .label(tr!("settings.presets.refresh"))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_location(refresh_source.clone(), cx)
                            })),
                    )
                    .child(
                        Button::new(("josm-presets-remove", index))
                            .small()
                            .ghost()
                            .label(tr!("settings.presets.remove"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove(&remove_id, cx)),
                            ),
                    ),
            )
            .child(
                Label::new(format!("{} · {} · {}", file.source, origin, summary))
                    .text_size(muted_text_size())
                    .text_color(muted),
            );
        if let Some(reason) = &file.truncated {
            col = col.child(
                Label::new(tr!("settings.presets.truncated", reason = reason.clone()))
                    .text_size(muted_text_size())
                    .text_color(theme.danger),
            );
        }
        if file.skipped_count() > 0 {
            let mut list = v_flex().gap_0p5().child(
                Label::new(tr!(
                    "settings.presets.skipped_title",
                    name = file.name.clone()
                ))
                .text_size(muted_text_size())
                .text_color(muted),
            );
            for s in file.skipped.iter().take(SHOWN_SKIPPED) {
                list = list.child(
                    Label::new(format!("• {s}"))
                        .text_size(muted_text_size())
                        .text_color(muted),
                );
            }
            let more = file.skipped_count().saturating_sub(SHOWN_SKIPPED);
            if more > 0 {
                list = list.child(
                    Label::new(tr!("settings.presets.skipped_more", count = more))
                        .text_size(muted_text_size())
                        .text_color(muted),
                );
            }
            col = col.child(list.pl_4());
        }
        col
    }
}

impl Render for JosmPresetsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let files: Vec<gpui::AnyElement> = self
            .files
            .clone()
            .iter()
            .enumerate()
            .map(|(i, f)| self.render_file(i, f, cx).into_any_element())
            .collect();
        let mut col = v_flex().w_full().gap_3().child(
            Label::new(tr!("settings.presets.intro"))
                .text_size(muted_text_size())
                .text_color(muted),
        );
        col = if files.is_empty() {
            col.child(
                Label::new(tr!("settings.presets.none"))
                    .text_size(muted_text_size())
                    .text_color(muted),
            )
        } else {
            col.child(v_flex().gap_2().children(files))
        };
        col = col
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Label::new(tr!("settings.presets.location_label"))
                            .text_size(muted_text_size())
                            .text_color(muted),
                    )
                    .child(Input::new(&self.input)),
            )
            .child(
                Button::new("josm-presets-add")
                    .small()
                    .primary()
                    .label(tr!("settings.presets.add_button"))
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.add_typed(cx))),
            );
        if let Some((text, failure)) = &self.status {
            col = col.child(
                Label::new(text.clone())
                    .text_size(muted_text_size())
                    .text_color(if *failure { theme.danger } else { muted }),
            );
        }
        col
    }
}
