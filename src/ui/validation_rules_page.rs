//! Settings > Validation: the validator rule files the user added (JOSM
//! MapCSS rules), with a switch for each, a field to add one from a path or
//! URL, "Get JOSM's rules" and the policy for imported errors.
//!
//! The page owns its state and talks to [`crate::validator::rule_store`]
//! directly; each change re-activates the running rule set at once.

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
use crate::ui::style::muted_text_size;
use crate::validator::rule_store::{self, RuleFile};
use crate::{tr, tr_count};

pub struct ValidationRulesPage {
    input: Entity<InputState>,
    files: Vec<RuleFile>,
    block: bool,
    /// The last result, and whether it is a failure.
    status: Option<(SharedString, bool)>,
    busy: bool,
    http: Arc<dyn HttpClient>,
    dir: Option<PathBuf>,
}

impl ValidationRulesPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("settings.validation.location_placeholder"))
        });
        let dir = rule_store::default_dir();
        let index = dir
            .as_deref()
            .map(rule_store::load_index)
            .unwrap_or_default();
        Self {
            input,
            files: index.files,
            block: index.imported_errors_block,
            status: None,
            busy: false,
            http: crate::http::default_client(),
            dir,
        }
    }

    fn reload(&mut self) {
        if let Some(dir) = &self.dir {
            rule_store::activate(dir);
            let index = rule_store::load_index(dir);
            self.files = index.files;
            self.block = index.imported_errors_block;
        }
    }

    fn fail(&mut self, error: impl std::fmt::Display, cx: &mut Context<Self>) {
        self.status = Some((
            tr!("settings.validation.error", error = error.to_string()),
            true,
        ));
        cx.notify();
    }

    /// Add the file or URL typed into the field.
    fn add_typed(&mut self, cx: &mut Context<Self>) {
        let location = self.input.read(cx).value().trim().to_string();
        if !location.is_empty() {
            self.load_location(location, cx);
        }
    }

    /// Read `location` (a path or a URL) off the UI thread and keep it.
    fn load_location(&mut self, location: String, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else {
            self.status = Some((tr!("settings.validation.no_storage"), true));
            cx.notify();
            return;
        };
        self.busy = true;
        self.status = Some((tr!("settings.validation.working"), false));
        cx.notify();
        let http = self.http.clone();
        cx.spawn(async move |this, cx| {
            let loc = location.clone();
            let text = cx
                .background_executor()
                .spawn(async move { rule_store::read_source(&loc, http.as_ref()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                let fetched = crate::style::custom::is_url(&location).then(rule_store::now);
                let name = rule_store::name_for(&location);
                match text.and_then(|t| rule_store::add(&dir, &name, &location, &t, fetched)) {
                    Ok(_) => {
                        this.status =
                            Some((tr!("settings.validation.added", name = name.clone()), false));
                        this.reload();
                        cx.notify();
                    }
                    Err(e) => this.fail(e, cx),
                }
            });
        })
        .detach();
    }

    /// Download JOSM's rule files from its public repository.
    fn get_josm(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else {
            self.status = Some((tr!("settings.validation.no_storage"), true));
            cx.notify();
            return;
        };
        self.busy = true;
        self.status = Some((tr!("settings.validation.working"), false));
        cx.notify();
        let http = self.http.clone();
        cx.spawn(async move |this, cx| {
            let fetched = cx
                .background_executor()
                .spawn(async move {
                    rule_store::josm_files(http.as_ref())
                        .into_iter()
                        .map(|(name, url)| {
                            let text = rule_store::read_source(&url, http.as_ref());
                            (name, url, text)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                let mut added = 0usize;
                let mut failed = Vec::new();
                for (name, url, text) in fetched {
                    match text.and_then(|t| {
                        rule_store::add(&dir, &name, &url, &t, Some(rule_store::now()))
                    }) {
                        Ok(_) => added += 1,
                        Err(_) => failed.push(name),
                    }
                }
                this.reload();
                let mut message = tr_count!("settings.validation.josm_done", added).to_string();
                if !failed.is_empty() {
                    message.push(' ');
                    message.push_str(&tr!(
                        "settings.validation.josm_failed",
                        names = failed.join(", ")
                    ));
                }
                this.status = Some((message.into(), added == 0));
                cx.notify();
            });
        })
        .detach();
    }

    fn set_enabled(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        if let Some(dir) = &self.dir {
            if let Err(e) = rule_store::set_enabled(dir, id, on) {
                self.fail(e, cx);
                return;
            }
        }
        self.reload();
        cx.notify();
    }

    fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(dir) = &self.dir {
            if let Err(e) = rule_store::remove(dir, id) {
                self.fail(e, cx);
                return;
            }
        }
        self.reload();
        cx.notify();
    }

    fn set_block(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(dir) = &self.dir {
            if let Err(e) = rule_store::set_blocking(dir, on) {
                self.fail(e, cx);
                return;
            }
        }
        self.block = on;
        rule_store::set_imported_errors_block(on);
        cx.notify();
    }

    fn render_file(
        &self,
        index: usize,
        file: &RuleFile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let id = file.id.clone();
        let toggle_id = id.clone();
        let remove_id = id.clone();
        let refresh_source = file.source.clone();
        let origin = match &file.fetched_at {
            Some(t) => tr!(
                "settings.validation.fetched",
                date = t.chars().take(10).collect::<String>()
            ),
            None => tr!("settings.validation.from_file"),
        };
        let summary = tr!(
            "settings.validation.summary",
            rules = file.rules,
            skipped = file.skipped,
            passed = file.tests - file.tests_failed.min(file.tests),
            total = file.tests
        );
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Switch::new(("rules-enabled", index))
                            .checked(file.enabled)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                this.set_enabled(&toggle_id, *on, cx)
                            })),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(file.name.clone()))
                    .child(
                        Button::new(("rules-refresh", index))
                            .small()
                            .ghost()
                            .label(tr!("settings.validation.refresh"))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_location(refresh_source.clone(), cx)
                            })),
                    )
                    .child(
                        Button::new(("rules-remove", index))
                            .small()
                            .ghost()
                            .label(tr!("settings.validation.remove"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove(&remove_id, cx)),
                            ),
                    ),
            )
            .child(
                Label::new(format!("{} · {} · {}", file.source, origin, summary))
                    .text_size(muted_text_size())
                    .text_color(muted),
            )
    }
}

impl Render for ValidationRulesPage {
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
        let mut col = v_flex()
            .w_full()
            .gap_3()
            .child(
                Label::new(tr!("settings.validation.intro"))
                    .text_size(muted_text_size())
                    .text_color(muted),
            )
            .child(
                Label::new(tr!("settings.validation.license"))
                    .text_size(muted_text_size())
                    .text_color(theme.warning),
            );
        col = if files.is_empty() {
            col.child(
                Label::new(tr!("settings.validation.none"))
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
                        Label::new(tr!("settings.validation.location_label"))
                            .text_size(muted_text_size())
                            .text_color(muted),
                    )
                    .child(Input::new(&self.input)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("rules-add")
                            .small()
                            .primary()
                            .label(tr!("settings.validation.add_button"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.add_typed(cx))),
                    )
                    .child(
                        Button::new("rules-josm")
                            .small()
                            .label(tr!("settings.validation.get_josm"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.get_josm(cx))),
                    ),
            );
        if let Some((text, failure)) = &self.status {
            col = col.child(
                Label::new(text.clone())
                    .text_size(muted_text_size())
                    .text_color(if *failure { theme.danger } else { muted }),
            );
        }
        col.child(
            h_flex()
                .gap_2()
                .items_start()
                .child(
                    Switch::new("rules-block")
                        .checked(self.block)
                        .on_click(cx.listener(|this, on: &bool, _, cx| this.set_block(*on, cx))),
                )
                .child(
                    v_flex()
                        .child(Label::new(tr!("settings.validation.block_title")))
                        .child(
                            Label::new(tr!("settings.validation.block_description"))
                                .text_size(muted_text_size())
                                .text_color(muted),
                        ),
                ),
        )
    }
}
