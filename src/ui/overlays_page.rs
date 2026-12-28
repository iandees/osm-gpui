//! Settings > Overlays: the map overlays the user made (see
//! [`crate::map_overlay`]), each with Edit and Remove, and New Overlay.
//!
//! An overlay is edited in a form (name, what it applies to, the key it is
//! coloured by, the iD field its answers come from) or, for anything more
//! (named classes, written-out answers, sides), as its TOML. Each overlay is
//! still a file in the overlays folder, so they can be shared and edited by
//! hand; the page writes them, checks them before saving, and tells the app
//! to load them again ([`OverlaysPageEvent::Changed`]).

use std::path::PathBuf;

use gpui::{div, prelude::*, px, Context, Entity, EventEmitter, SharedString, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    label::Label,
    switch::Switch,
    v_flex, ActiveTheme as _, Sizable as _,
};

use crate::map_overlay::{self, Coloring, Editor, OverlayFile, SimpleOverlay};
use crate::tr;
use crate::ui::modal::field_row;
use crate::ui::style::{self, muted_text_size};

pub enum OverlaysPageEvent {
    /// An overlay file was saved or removed: the app loads the folder again.
    Changed,
}

/// The overlay being edited.
struct Editing {
    /// Its file; `None` for a new overlay, which gets a file named after it.
    path: Option<PathBuf>,
    /// Edited as TOML rather than in the form.
    as_toml: bool,
}

pub struct OverlaysPage {
    dir: Option<PathBuf>,
    files: Vec<OverlayFile>,
    editing: Option<Editing>,
    name: Entity<InputState>,
    applies: Entity<InputState>,
    color_key: Entity<InputState>,
    field: Entity<InputState>,
    highlight_missing: bool,
    toml: Entity<InputState>,
    /// Why the last save was refused.
    error: Option<SharedString>,
    /// The file whose Remove was clicked once, waiting for the second click.
    confirm_remove: Option<PathBuf>,
}

impl EventEmitter<OverlaysPageEvent> for OverlaysPage {}

impl OverlaysPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("settings.overlays.name_placeholder"))
        });
        let applies = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .auto_grow(2, 6)
                .placeholder("node[amenity=bench]\nway[amenity=bench]")
        });
        let color_key = cx.new(|cx| InputState::new(window, cx).placeholder("backrest"));
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("backrest"));
        let toml = cx.new(|cx| InputState::new(window, cx).code_editor("toml"));
        let dir = map_overlay::custom_dir();
        let files = dir
            .as_deref()
            .map(map_overlay::list_dir)
            .unwrap_or_default();
        Self {
            dir,
            files,
            editing: None,
            name,
            applies,
            color_key,
            field,
            highlight_missing: true,
            toml,
            error: None,
            confirm_remove: None,
        }
    }

    fn reread(&mut self) {
        self.files = self
            .dir
            .as_deref()
            .map(map_overlay::list_dir)
            .unwrap_or_default();
    }

    fn set(input: &Entity<InputState>, value: String, window: &mut Window, cx: &mut Context<Self>) {
        input.update(cx, |s, cx| s.set_value(value, window, cx));
    }

    /// Fill the form from `simple`.
    fn fill_form(&mut self, simple: SimpleOverlay, window: &mut Window, cx: &mut Context<Self>) {
        Self::set(&self.name, simple.name, window, cx);
        Self::set(&self.applies, simple.applies.join("\n"), window, cx);
        Self::set(
            &self.color_key,
            simple.color_key.unwrap_or_default(),
            window,
            cx,
        );
        Self::set(&self.field, simple.field.unwrap_or_default(), window, cx);
        self.highlight_missing = simple.highlight_missing;
    }

    /// The form as an overlay definition.
    fn form(&self, cx: &Context<Self>) -> SimpleOverlay {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let optional = |input: &Entity<InputState>| Some(text(input)).filter(|s| !s.is_empty());
        SimpleOverlay {
            name: text(&self.name),
            applies: map_overlay::split_selectors(&text(&self.applies)),
            color_key: optional(&self.color_key),
            field: optional(&self.field),
            highlight_missing: self.highlight_missing,
        }
    }

    fn new_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fill_form(
            SimpleOverlay {
                highlight_missing: true,
                ..Default::default()
            },
            window,
            cx,
        );
        Self::set(&self.toml, map_overlay::TEMPLATE.to_string(), window, cx);
        self.editing = Some(Editing {
            path: None,
            as_toml: false,
        });
        self.error = None;
        self.confirm_remove = None;
        self.name.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.files.get(index) else {
            return;
        };
        let (path, text) = (file.path.clone(), file.text.clone());
        let simple = SimpleOverlay::from_toml(&text);
        let as_toml = simple.is_none();
        if let Some(simple) = simple {
            self.fill_form(simple, window, cx);
        }
        Self::set(&self.toml, text, window, cx);
        self.editing = Some(Editing {
            path: Some(path),
            as_toml,
        });
        self.error = None;
        self.confirm_remove = None;
        cx.notify();
    }

    /// Switch the editor between the form and TOML. To TOML always works
    /// (the form written out); back to the form only when the TOML has
    /// nothing the form can't show.
    fn set_as_toml(&mut self, as_toml: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_none() {
            return;
        }
        if as_toml {
            let text = self.form(cx).to_toml();
            if let Some(editing) = self.editing.as_mut() {
                editing.as_toml = true;
            }
            Self::set(&self.toml, text, window, cx);
            self.error = None;
        } else {
            let text = self.toml.read(cx).value().to_string();
            match SimpleOverlay::from_toml(&text) {
                Some(simple) => {
                    if let Some(editing) = self.editing.as_mut() {
                        editing.as_toml = false;
                    }
                    self.fill_form(simple, window, cx);
                    self.error = None;
                }
                None => self.error = Some(tr!("settings.overlays.form_cannot_show")),
            }
        }
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = &self.editing else {
            return;
        };
        let Some(dir) = self.dir.clone() else {
            self.error = Some(tr!("settings.overlays.no_folder"));
            cx.notify();
            return;
        };
        let (text, name) = if editing.as_toml {
            let text = self.toml.read(cx).value().to_string();
            let name = toml::from_str::<toml::Table>(&text)
                .ok()
                .and_then(|t| t.get("name").and_then(|n| n.as_str().map(str::to_string)))
                .unwrap_or_default();
            (text, name)
        } else {
            let form = self.form(cx);
            if form.name.is_empty() {
                self.error = Some(tr!("settings.overlays.name_empty"));
                cx.notify();
                return;
            }
            (form.to_toml(), form.name)
        };
        let path = editing
            .path
            .clone()
            .unwrap_or_else(|| map_overlay::new_file_path(&dir, &name));
        match map_overlay::save_file(&path, &text) {
            Ok(()) => {
                self.editing = None;
                self.error = None;
                self.reread();
                cx.emit(OverlaysPageEvent::Changed);
            }
            Err(e) => self.error = Some(tr!("settings.overlays.save_error", error = e)),
        }
        cx.notify();
    }

    /// Open the built-in overlay `id` for editing as TOML. Nothing is written
    /// until Save, which creates `<id>.toml` in the folder; that file then
    /// replaces the built-in overlay.
    fn edit_built_in(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(overlay), Some(dir)) = (map_overlay::built_in(id), self.dir.clone()) else {
            self.error = Some(tr!("settings.overlays.no_folder"));
            cx.notify();
            return;
        };
        let text = map_overlay::overlay_to_toml(&overlay, &overlay.name.get());
        Self::set(&self.toml, text, window, cx);
        self.editing = Some(Editing {
            path: Some(dir.join(format!("{id}.toml"))),
            as_toml: true,
        });
        self.error = None;
        self.confirm_remove = None;
        cx.notify();
    }

    /// The row of a built-in overlay no file replaces yet.
    fn render_built_in(&self, id: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(overlay) = map_overlay::built_in(id) else {
            return div().into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        let summary = Self::describe(&overlay);
        let id = id.to_string();
        v_flex()
            .gap_0p5()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(SharedString::from(overlay.name.get())),
                    )
                    .child(style::hint(tr!("settings.overlays.built_in"), cx))
                    .child(
                        Button::new(SharedString::from(format!("overlay-edit-built-in-{id}")))
                            .small()
                            .ghost()
                            .label(tr!("settings.overlays.edit"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_built_in(&id, window, cx)
                            })),
                    ),
            )
            .child(
                Label::new(summary)
                    .text_size(muted_text_size())
                    .text_color(muted),
            )
            .into_any_element()
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        self.error = None;
        cx.notify();
    }

    fn remove(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.confirm_remove.as_ref() != Some(&path) {
            self.confirm_remove = Some(path);
            cx.notify();
            return;
        }
        self.confirm_remove = None;
        if let Err(e) = std::fs::remove_file(&path) {
            self.error = Some(tr!("settings.overlays.save_error", error = e));
        }
        if self.editing.as_ref().and_then(|e| e.path.as_ref()) == Some(&path) {
            self.editing = None;
        }
        self.reread();
        cx.emit(OverlaysPageEvent::Changed);
        cx.notify();
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = &self.dir else {
            return;
        };
        let result = std::fs::create_dir_all(dir)
            .map_err(|e| e.to_string())
            .and_then(|_| open::that(dir).map_err(|e| e.to_string()));
        if let Err(e) = result {
            self.error = Some(tr!("settings.overlays.save_error", error = e));
            cx.notify();
        }
    }

    /// Re-read the folder (after editing files by hand) and load them.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.reread();
        cx.emit(OverlaysPageEvent::Changed);
        cx.notify();
    }

    /// One line on what a loaded overlay does.
    fn summary(file: &OverlayFile) -> (SharedString, bool) {
        match &file.result {
            Ok(o) => (Self::describe(o), false),
            Err(e) => (e.clone().into(), true),
        }
    }

    fn describe(o: &map_overlay::Overlay) -> SharedString {
        let applies = o.applies.join(", ");
        let colour = match &o.coloring {
            Coloring::ByKey { key, .. } => tr!("settings.overlays.by_key", key = key),
            Coloring::Classes { classes, .. } => {
                tr!("settings.overlays.by_classes", count = classes.len())
            }
        };
        let answers = match &o.editor {
            Editor::Choices(c) => tr!("settings.overlays.answers_choices", count = c.len()),
            Editor::Sides { key } => tr!("settings.overlays.answers_sides", key = key),
            Editor::Tags { .. } => tr!("settings.overlays.answers_tags"),
        };
        format!("{applies} · {colour} · {answers}").into()
    }

    /// The built-in overlay `file` replaces, if it is named after one.
    fn replaced_built_in(file: &OverlayFile) -> Option<String> {
        let stem = file.path.file_stem()?.to_string_lossy().to_string();
        map_overlay::built_in_ids().contains(&stem).then_some(stem)
    }

    fn render_file(
        &self,
        index: usize,
        file: &OverlayFile,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let name: SharedString = match &file.result {
            Ok(o) => o.name.get().into(),
            Err(_) => file.file_name().into(),
        };
        let (summary, failed) = Self::summary(file);
        let path = file.path.clone();
        let confirming = self.confirm_remove.as_ref() == Some(&file.path);
        let replaces_built_in = Self::replaced_built_in(file).is_some();
        v_flex()
            .gap_0p5()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(style::hint(file.file_name(), cx))
                    .child(
                        Button::new(("overlay-edit", index))
                            .small()
                            .ghost()
                            .label(tr!("settings.overlays.edit"))
                            .on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.edit(index, window, cx)
                                }),
                            ),
                    )
                    .child(
                        Button::new(("overlay-remove", index))
                            .small()
                            .ghost()
                            .when(confirming, |b| b.danger())
                            .label(match (replaces_built_in, confirming) {
                                (true, true) => tr!("settings.overlays.confirm_reset"),
                                (true, false) => tr!("settings.overlays.reset"),
                                (false, true) => tr!("settings.overlays.confirm_remove"),
                                (false, false) => tr!("settings.overlays.remove"),
                            })
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove(path.clone(), cx)),
                            ),
                    ),
            )
            .child(
                Label::new(summary)
                    .text_size(muted_text_size())
                    .text_color(if failed { danger } else { muted }),
            )
            .into_any_element()
    }

    fn render_editor(&self, editing: &Editing, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let help = |key: &str| style::hint(crate::i18n::tr_dynamic(key), cx);
        let title = if editing.path.is_some() {
            tr!("settings.overlays.edit_title")
        } else {
            tr!("settings.overlays.new_title")
        };
        let mut body = v_flex()
            .gap_3()
            .p_3()
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(help("settings.overlays.as_toml"))
                            .child(
                                Switch::new("overlay-as-toml")
                                    .checked(editing.as_toml)
                                    .on_click(cx.listener(|this, on: &bool, window, cx| {
                                        this.set_as_toml(*on, window, cx)
                                    })),
                            ),
                    ),
            );
        body = if editing.as_toml {
            body.child(Input::new(&self.toml).h(px(300.0)))
                .child(help("settings.overlays.toml_help"))
        } else {
            body.child(field_row(tr!("settings.overlays.name"), &self.name, muted))
                .child(
                    v_flex()
                        .gap_1()
                        .child(field_row(
                            tr!("settings.overlays.applies"),
                            &self.applies,
                            muted,
                        ))
                        .child(help("settings.overlays.applies_help")),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(field_row(
                            tr!("settings.overlays.color_key"),
                            &self.color_key,
                            muted,
                        ))
                        .child(help("settings.overlays.color_key_help")),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Switch::new("overlay-highlight-missing")
                                .checked(self.highlight_missing)
                                .on_click(cx.listener(|this, on: &bool, _, cx| {
                                    this.highlight_missing = *on;
                                    cx.notify();
                                })),
                        )
                        .child(Label::new(tr!("settings.overlays.highlight_missing"))),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(field_row(
                            tr!("settings.overlays.field"),
                            &self.field,
                            muted,
                        ))
                        .child(help("settings.overlays.field_help")),
                )
        };
        if let Some(error) = &self.error {
            body = body.child(crate::ui::modal::error_text(error.clone(), cx));
        }
        body.child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("overlay-cancel")
                        .small()
                        .label(tr!("dialog.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                )
                .child(
                    Button::new("overlay-save")
                        .small()
                        .primary()
                        .label(tr!("settings.overlays.save"))
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                ),
        )
        .into_any_element()
    }
}

impl Render for OverlaysPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let files: Vec<OverlayFile> = std::mem::take(&mut self.files);
        // The built-in overlays first (each shown from its file when one
        // replaces it), then the others.
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        for id in map_overlay::built_in_ids() {
            match files
                .iter()
                .position(|f| Self::replaced_built_in(f).as_deref() == Some(id.as_str()))
            {
                Some(i) => rows.push(self.render_file(i, &files[i], cx)),
                None => rows.push(self.render_built_in(&id, cx)),
            }
        }
        for (i, f) in files.iter().enumerate() {
            if Self::replaced_built_in(f).is_none() {
                rows.push(self.render_file(i, f, cx));
            }
        }
        self.files = files;
        let editing = self.editing.take();
        let editor = editing.as_ref().map(|e| self.render_editor(e, cx));
        self.editing = editing;
        let mut col = v_flex()
            .w_full()
            .gap_3()
            .child(style::hint(tr!("settings.overlays.intro"), cx));
        col = col.child(v_flex().gap_2().children(rows));
        if let (None, Some(error)) = (&self.editing, &self.error) {
            col = col.child(crate::ui::modal::error_text(error.clone(), cx));
        }
        col.children(editor).child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("overlay-new")
                        .small()
                        .primary()
                        .label(tr!("settings.overlays.new"))
                        .on_click(cx.listener(|this, _, window, cx| this.new_overlay(window, cx))),
                )
                .child(
                    Button::new("overlay-folder")
                        .small()
                        .ghost()
                        .label(tr!("settings.overlays.open_folder"))
                        .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
                )
                .child(
                    Button::new("overlay-reload")
                        .small()
                        .ghost()
                        .label(tr!("settings.overlays.reload"))
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                ),
        )
    }
}
