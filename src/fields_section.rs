//! The Fields accordion section: typed widgets (see `fields::Widget`) for the
//! selected feature's matched preset, built from the vendored
//! `osm_gpui::fields::FieldIndex`. Only renders when exactly one feature is
//! selected — multi-select keeps using the raw Tags table.

use gpui::{prelude::*, Context};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    label::Label,
    ActiveTheme, IconName, Sizable,
};
use osm_gpui::tags::Tags;

use crate::side_panel_state::OptionDescriptions;
use crate::MapViewer;
use osm_gpui::tr;
use osm_gpui::ui::modal::{classify_key, ModalKey};
use osm_gpui::ui::style::hint;

// The selection editor (the Fields and Tags sections) is laid out on one
// grid: every row is `FIELD_CONTROL_HEIGHT` tall, and `EDITOR_GAP` is the one
// spacing unit: between rows, between the two columns, and inside every
// control. All its text is the body size; names differ from values by colour.

/// Height of every row and control (text input, select box, checkbox row,
/// tag key and value).
pub(crate) const FIELD_CONTROL_HEIGHT: f32 = 24.0;

/// The editor's spacing unit: the gap between rows and between columns, and
/// the inset of text inside a control.
pub(crate) const EDITOR_GAP: f32 = 6.0;

/// Share of a row's width that its left column (a field's name, a tag's key)
/// takes; the control gets the rest.
pub(crate) const FIELD_LABEL_SHARE: f32 = 0.36;

/// Most street names the autocomplete list shows at once.
const STREET_SUGGESTION_LIMIT: usize = 6;

/// Narrowest the street autocomplete list gets, so a half-width address cell
/// does not cut the names short.
const STREET_LIST_MIN_WIDTH: f32 = 200.0;

/// How far a group's rows are set in from its rule.
const GROUP_INDENT: f32 = 8.0;

/// The frame every editor control shares: one row tall, bordered like a text
/// input, its content inset by the spacing unit and centred vertically.
pub(crate) fn editor_box(cx: &gpui::App) -> gpui::Div {
    gpui::div()
        .h(gpui::px(FIELD_CONTROL_HEIGHT))
        .px(gpui::px(EDITOR_GAP))
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui::px(EDITOR_GAP))
        .border_1()
        .border_color(cx.theme().input)
        .rounded(cx.theme().radius)
        .bg(cx.theme().background)
}

/// One value of a multi-value field, as a filled chip one row tall; clicking
/// it removes the value. The caller adds the id, the text and the handler.
fn value_chip(cx: &gpui::App) -> gpui::Div {
    gpui::div()
        .h(gpui::px(FIELD_CONTROL_HEIGHT))
        .px(gpui::px(EDITOR_GAP))
        .flex()
        .flex_row()
        .items_center()
        .rounded(cx.theme().radius)
        .bg(cx.theme().accent)
        .cursor_pointer()
}

/// The "+ Add" link after a multi-value field's chips, on their line.
fn add_value_link(cx: &gpui::App) -> gpui::Div {
    gpui::div()
        .h(gpui::px(FIELD_CONTROL_HEIGHT))
        .flex()
        .flex_row()
        .items_center()
        .cursor_pointer()
        .child(
            Label::new(tr!("panel.fields.multi_add"))
                .text_size(osm_gpui::ui::style::body_text_size())
                .text_color(cx.theme().muted_foreground),
        )
}

/// One field as a single row: its name at the left (cut with an ellipsis if
/// it does not fit), its control filling the rest. A control taller than one
/// row (chips, an open dropdown) grows downwards; the label stays on the
/// first row. `indent` sets the name in (a row of a group); the control
/// column stays where it is, so every control in the section lines up.
fn field_row(
    label: impl Into<gpui::SharedString>,
    control: impl gpui::IntoElement,
    indent: bool,
    cx: &gpui::App,
) -> gpui::Div {
    let label: gpui::SharedString = label.into();
    // The whole name is in the tooltip, for when it is cut short.
    let full = label.clone();
    gpui::div()
        .flex()
        .flex_row()
        .items_start()
        .gap(gpui::px(EDITOR_GAP))
        .child(
            gpui::div()
                .id(gpui::SharedString::from(format!("field-label-{label}")))
                .w(gpui::relative(FIELD_LABEL_SHARE))
                .flex_shrink_0()
                .h(gpui::px(FIELD_CONTROL_HEIGHT))
                .when(indent, |this| this.pl(gpui::px(GROUP_INDENT)))
                .flex()
                .flex_row()
                .items_center()
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                })
                .child(
                    field_label(label, cx)
                        .flex_1()
                        .min_w(gpui::px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis(),
                ),
        )
        .child(gpui::div().flex_1().min_w(gpui::px(0.)).child(control))
}

/// A radio group with more than this many options would wrap onto a second
/// row, so it is drawn as a select box instead.
const MAX_RADIO_OPTIONS: usize = 2;

/// The widget a field is drawn with: its own, except that a radio group with
/// more than [`MAX_RADIO_OPTIONS`] options becomes a select box.
fn effective_widget(field: &osm_gpui::fields::Field) -> osm_gpui::fields::Widget {
    use osm_gpui::fields::Widget;
    match field.widget() {
        Widget::Radio if field.options.len() > MAX_RADIO_OPTIONS => Widget::Combo,
        w => w,
    }
}

/// The value a checkbox click writes: absent -> yes -> no -> absent (an empty
/// string removes the tag). Any other value goes to yes.
fn next_check_value(current: Option<&str>) -> &'static str {
    match current {
        Some("yes") => "no",
        Some("no") => "",
        _ => "yes",
    }
}

/// The value a radio click writes: clicking the selected one clears the tag.
fn radio_click_value(is_selected: bool, value: &str) -> String {
    if is_selected {
        String::new()
    } else {
        value.to_string()
    }
}

/// A text field's control: the shared `editor_box` frame around a borderless
/// input, with an optional icon button inside it at the right edge, so the
/// frame spans the whole control column. The frame shows a focus ring while
/// the input is focused. The placeholder is drawn here, lighter than the
/// theme's label grey (the input would use that grey, which reads as data).
/// While the input is not focused, hovering it shows its whole value.
fn text_control(
    id: &str,
    input: &gpui::Entity<InputState>,
    placeholder: &str,
    trailing: Option<gpui::AnyElement>,
    window: &gpui::Window,
    cx: &gpui::App,
) -> gpui::AnyElement {
    use gpui::Focusable as _;
    let body = osm_gpui::ui::style::current_text_scale().body;
    let state = input.read(cx);
    let value = state.value().to_string();
    let focused = state.focus_handle(cx).is_focused(window);
    let ring = gpui::BoxShadow {
        color: cx.theme().ring,
        offset: gpui::point(gpui::px(0.), gpui::px(0.)),
        blur_radius: gpui::px(0.),
        spread_radius: gpui::px(1.5),
        inset: true,
    };
    let has_trailing = trailing.is_some();
    let tooltip_text: gpui::SharedString = value.clone().into();
    let show_tooltip = !value.is_empty() && !focused;
    editor_box(cx)
        .px(gpui::px(0.))
        // The button is 20px in a 22px-high interior, so 1px keeps it the
        // same distance from every edge (as in a Tags row).
        .when(has_trailing, |this| this.pr(gpui::px(1.)).gap(gpui::px(2.)))
        .when(focused, |this| this.shadow(vec![ring]))
        .child(
            gpui::div()
                .id(gpui::SharedString::from(format!("field-text-{id}")))
                .relative()
                .flex_1()
                .min_w(gpui::px(0.))
                .h_full()
                .when(show_tooltip, |this| {
                    this.tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tooltip_text.clone())
                            .build(window, cx)
                    })
                })
                .child(
                    Input::new(input)
                        .with_size(gpui_component::Size::Size(body / 0.875))
                        .appearance(false)
                        .h_full()
                        .px(gpui::px(EDITOR_GAP)),
                )
                .when(value.is_empty() && !placeholder.is_empty(), |this| {
                    this.child(
                        gpui::div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(gpui::px(EDITOR_GAP))
                            .right(gpui::px(EDITOR_GAP))
                            .flex()
                            .flex_row()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(body)
                            .text_color(cx.theme().muted_foreground.opacity(0.6))
                            .child(placeholder.to_string()),
                    )
                }),
        )
        .children(trailing)
        .into_any_element()
}

/// The URL to open for a website field's text, or `None` if it is empty or
/// not a web address. A bare `example.com` is opened as `https://`.
fn web_url(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(value.to_string())
    } else if value.contains("://") || value.contains(char::is_whitespace) {
        None
    } else {
        Some(format!("https://{value}"))
    }
}

/// A field's name: muted text, the same size as the value beside it.
fn field_label(text: impl Into<gpui::SharedString>, cx: &gpui::App) -> gpui::Div {
    gpui::div()
        .text_size(osm_gpui::ui::style::body_text_size())
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// One dropdown row: the value's icon (when iD has one), its label, and its
/// short description underneath (when iD has one).
fn combo_option_row(
    label: String,
    description: Option<String>,
    opt: &osm_gpui::fields::FieldOption,
    reserve_icon: bool,
    cx: &gpui::App,
) -> gpui::Div {
    let icon = opt
        .icon
        .as_deref()
        .and_then(osm_gpui::presets::icon_path)
        .map(|path| {
            gpui::div()
                .flex_shrink_0()
                .child(osm_gpui::presets::icon_element(
                    path,
                    20.0,
                    cx.theme().foreground,
                    cx.theme().is_dark(),
                ))
        })
        .or_else(|| reserve_icon.then(|| gpui::div().flex_shrink_0().size(gpui::px(20.0))));
    let mut text = gpui::div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(gpui::px(0.))
        .child(Label::new(label));
    if let Some(desc) = description {
        text = text.child(hint(desc, cx));
    }
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .children(icon)
        .child(text)
}

/// Whether `key` holds an `opening_hours`-syntax value the hours editor can
/// open (`opening_hours`, `opening_hours:drive_through`, …).
fn is_opening_hours_key(key: &str) -> bool {
    key == "opening_hours" || key.starts_with("opening_hours:")
}

/// The language taginfo descriptions are asked for in: the UI language
/// without its region (`de-AT` -> `de`).
fn description_language() -> String {
    let locale = osm_gpui::i18n::current_locale();
    locale
        .split(['-', '_'])
        .next()
        .unwrap_or("en")
        .to_lowercase()
}

impl MapViewer {
    /// Fetch taginfo's wiki descriptions of the values of `key`, once per
    /// session and language, so a combo for it can show them. Does nothing
    /// when taginfo is off (the setting, a unit test, a scripted run without
    /// canned answers) or `key` is not a plain schema key.
    fn request_option_descriptions(&mut self, key: &str, cx: &mut Context<Self>) {
        if !crate::tag_suggest_ui::taginfo_enabled() || !osm_gpui::taginfo::may_describe_values(key)
        {
            return;
        }
        let lang = description_language();
        let id = (key.to_string(), lang.clone());
        if self.fields_panel.option_descriptions.contains_key(&id) {
            return;
        }
        self.fields_panel
            .option_descriptions
            .insert(id.clone(), OptionDescriptions::Loading);
        let http = self.http.clone();
        let key = key.to_string();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    osm_gpui::taginfo::fetch_value_descriptions(http.as_ref(), &key, &lang)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let state = match result {
                    Ok(map) => OptionDescriptions::Ready(map),
                    Err(_) => OptionDescriptions::Failed,
                };
                this.fields_panel.option_descriptions.insert(id, state);
                cx.notify();
            });
        })
        .detach();
    }

    /// Open the hours editor for `field_key` of `feature`, starting from what
    /// the field's `input` shows (which may not be committed yet). Applying
    /// writes the tag and the field's input.
    fn open_opening_hours_dialog(
        &mut self,
        feature: osm_gpui::selection::FeatureRef,
        field_key: String,
        title: String,
        input: gpui::Entity<InputState>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::ui::opening_hours_dialog::{DialogEvent, OpeningHoursDialog};
        if self.dialogs.opening_hours_dialog.is_some() {
            return;
        }
        let current = input.read(cx).value().to_string();
        let dialog = cx.new(|cx| OpeningHoursDialog::new(title, &current, window, cx));
        cx.subscribe_in(
            &dialog,
            window,
            move |this: &mut Self, _dialog, event: &DialogEvent, window, cx| {
                if let DialogEvent::Submitted(value) = event {
                    input.update(cx, |state, cx| state.set_value(value.clone(), window, cx));
                    this.apply_field_values(
                        &feature,
                        std::collections::HashMap::from([(field_key.clone(), value.clone())]),
                    );
                }
                this.dialogs.opening_hours_dialog = None;
                cx.notify();
            },
        )
        .detach();
        self.dialogs.opening_hours_dialog = Some(dialog);
        cx.notify();
    }

    /// The country a feature is in (ISO 3166-1 alpha-2), judged from its node
    /// or its way's first node; `None` for relations or when unknown.
    fn phone_region(&self, feature: &osm_gpui::selection::FeatureRef) -> Option<String> {
        use osm_gpui::selection::FeatureKind;
        let editable = self
            .layer_manager
            .find_layer(feature.layer_id)?
            .as_editable()?;
        let node_id = match feature.kind {
            FeatureKind::Node => osm_gpui::ids::NodeId(feature.id),
            FeatureKind::Way => *editable
                .way_node_ids(osm_gpui::ids::WayId(feature.id))?
                .first()?,
            FeatureKind::Relation => return None,
        };
        let at = editable.node_lat_lon(node_id)?;
        osm_gpui::phone::region_at(at.lat, at.lon).map(str::to_string)
    }

    /// Write a date picked from a date field's calendar (or "Today") to the
    /// field's tag and input, and close the calendar.
    fn set_date_field(
        &mut self,
        feature: osm_gpui::selection::FeatureRef,
        field_id: &str,
        field_key: &str,
        date: chrono::NaiveDate,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let value = date.format("%Y-%m-%d").to_string();
        if let Some(input) = self.fields_panel.fields_text_inputs.get(field_id) {
            input.update(cx, |state, cx| state.set_value(value.clone(), window, cx));
        }
        self.fields_panel.fields_calendar_open = None;
        self.apply_field_values(
            &feature,
            std::collections::HashMap::from([(field_key.to_string(), value)]),
        );
        cx.notify();
    }

    /// The icon button beside a date field that opens a calendar popover with
    /// a "Today" shortcut.
    fn date_picker_button(
        &mut self,
        field: &osm_gpui::fields::Field,
        current: &str,
        feature: osm_gpui::selection::FeatureRef,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use gpui_component::calendar::{Calendar, CalendarEvent, CalendarState, Date};
        let key = (feature, field.id.clone());
        let calendar = match self.fields_panel.fields_calendars.get(&key) {
            Some(c) => c.clone(),
            None => {
                let state = cx.new(|cx| CalendarState::new(window, cx));
                let (field_id, field_key) = (field.id.clone(), field.key.clone());
                cx.subscribe_in(
                    &state,
                    window,
                    move |this: &mut Self, _, event: &CalendarEvent, window, cx| {
                        let CalendarEvent::Selected(Date::Single(Some(date))) = event else {
                            return;
                        };
                        this.set_date_field(feature, &field_id, &field_key, *date, window, cx);
                    },
                )
                .detach();
                self.fields_panel
                    .fields_calendars
                    .insert(key.clone(), state.clone());
                state
            }
        };
        // Show the field's current value as the selected day: a full date as
        // is, a partial or EDTF one (`1850`, `1850-06`, `1850~`, `1850/1860`)
        // at the first day it may mean.
        let date = chrono::NaiveDate::parse_from_str(current.trim(), "%Y-%m-%d")
            .ok()
            .or_else(|| {
                let (y, m, d) = osm_gpui::edtf::earliest_civil_date(current)?;
                chrono::NaiveDate::from_ymd_opt(i32::try_from(y).ok()?, m, d)
            });
        if let Some(date) = date {
            if calendar.read(cx).date() != Date::Single(Some(date)) {
                calendar.update(cx, |state, cx| state.set_date(date, window, cx));
            }
        }

        let is_open = self.fields_panel.fields_calendar_open.as_ref() == Some(&key);
        let view = cx.entity().downgrade();
        let (field_id, field_key) = (field.id.clone(), field.key.clone());
        gpui_component::popover::Popover::new(gpui::SharedString::from(format!(
            "field-date-popover-{}",
            field.id
        )))
        .open(is_open)
        .on_open_change({
            let view = view.clone();
            move |open: &bool, _, cx| {
                let open = *open;
                let key = key.clone();
                let _ = view.update(cx, |this, cx| {
                    this.fields_panel.fields_calendar_open = open.then_some(key);
                    cx.notify();
                });
            }
        })
        .trigger(
            Button::new(gpui::SharedString::from(format!(
                "field-date-pick-{}",
                field.id
            )))
            .icon(IconName::Calendar)
            .ghost()
            .xsmall()
            .tooltip(tr!("dialog.field.pick_date")),
        )
        .content(move |_, _, _| {
            let (view, field_id, field_key) = (view.clone(), field_id.clone(), field_key.clone());
            gpui_component::v_flex()
                .gap_2()
                .p_2()
                .child(Calendar::new(&calendar))
                .child(
                    Button::new("field-date-today")
                        .label(tr!("dialog.field.today"))
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            let today = chrono::Local::now().date_naive();
                            let (field_id, field_key) = (field_id.clone(), field_key.clone());
                            let _ = view.update(cx, |this, cx| {
                                this.set_date_field(
                                    feature, &field_id, &field_key, today, window, cx,
                                );
                            });
                        }),
                )
        })
        .into_any_element()
    }

    /// The swatch button beside a colour field: it shows the field's colour
    /// and opens a colour picker whose choice is written as `#rrggbb`.
    fn colour_picker_button(
        &mut self,
        field: &osm_gpui::fields::Field,
        current: &str,
        feature: osm_gpui::selection::FeatureRef,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use gpui_component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
        let key = (feature, field.id.clone());
        let picker = match self.fields_panel.fields_colour_pickers.get(&key) {
            Some(p) => p.clone(),
            None => {
                let state = cx.new(|cx| ColorPickerState::new(window, cx));
                let (field_id, field_key) = (field.id.clone(), field.key.clone());
                cx.subscribe_in(
                    &state,
                    window,
                    move |this: &mut Self, _, event: &ColorPickerEvent, window, cx| {
                        let ColorPickerEvent::Change(Some(colour)) = event else {
                            return;
                        };
                        let rgba: gpui::Rgba = (*colour).into();
                        let channel = |c: f32| (c * 255.0).round().clamp(0.0, 255.0) as u8;
                        let value = osm_gpui::colour::format_hex([
                            channel(rgba.r),
                            channel(rgba.g),
                            channel(rgba.b),
                        ]);
                        if let Some(input) = this.fields_panel.fields_text_inputs.get(&field_id) {
                            input
                                .update(cx, |state, cx| state.set_value(value.clone(), window, cx));
                        }
                        this.apply_field_values(
                            &feature,
                            std::collections::HashMap::from([(field_key.clone(), value)]),
                        );
                        cx.notify();
                    },
                )
                .detach();
                self.fields_panel
                    .fields_colour_pickers
                    .insert(key, state.clone());
                state
            }
        };
        // Show the field's current value as the swatch.
        if let Some([r, g, b]) = osm_gpui::colour::parse_colour(current) {
            let colour: gpui::Hsla = gpui::rgb(u32::from_be_bytes([0, r, g, b])).into();
            if picker.read(cx).value() != Some(colour) {
                picker.update(cx, |state, cx| state.set_value(colour, window, cx));
            }
        }
        ColorPicker::new(&picker)
            .xsmall()
            .anchor(gpui::Anchor::TopRight)
            .into_any_element()
    }

    /// Get or create the `InputState` entity for a text field. It is seeded
    /// from `current_value` and subscribed to `InputEvent` (committing on
    /// Blur/Enter) only on creation, so an existing entity keeps what the
    /// user typed and re-renders never add duplicate subscriptions.
    #[allow(clippy::too_many_arguments)]
    fn text_field_input(
        &mut self,
        field_id: &str,
        current_value: &str,
        placeholder: Option<&str>,
        feature: osm_gpui::selection::FeatureRef,
        field_key: String,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<InputState> {
        if let Some(existing) = self.fields_panel.fields_text_inputs.get(field_id) {
            return existing.clone();
        }
        let placeholder = placeholder.unwrap_or("").to_string();
        let current_value_is_empty = current_value.is_empty();
        let current_value = current_value.to_string();
        let entity = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(placeholder);
            state.set_value(current_value, window, cx);
            state
        });
        self.fields_panel
            .fields_text_inputs
            .insert(field_id.to_string(), entity.clone());
        self.fields_panel
            .fields_text_subscribed
            .insert(field_id.to_string());
        // The placeholder shows only while empty; redraw when that flips.
        let was_empty = std::cell::Cell::new(current_value_is_empty);
        cx.subscribe(
            &entity,
            move |this: &mut Self, entity, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let empty = entity.read(cx).value().is_empty();
                    if was_empty.replace(empty) != empty {
                        cx.notify();
                    }
                }
                let should_commit = matches!(event, InputEvent::Blur)
                    || matches!(event, InputEvent::PressEnter { .. });
                if !should_commit {
                    return;
                }
                let value = entity.read(cx).value().to_string();
                this.apply_field_values(
                    &feature,
                    std::collections::HashMap::from([(field_key.clone(), value)]),
                );
                cx.notify();
            },
        )
        .detach();
        entity
    }

    /// Render a single `Field` with the widget matching its `FieldType`, for
    /// both the preset's `fields` and promoted `more_fields`. `indent` marks
    /// a row of a multi-key group (see [`field_row`]).
    fn render_one_field(
        &mut self,
        field: &osm_gpui::fields::Field,
        tags: &Tags,
        feature: osm_gpui::selection::FeatureRef,
        indent: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use osm_gpui::fields::Widget;
        match effective_widget(field) {
            Widget::Text => self.render_text_field(field, tags, feature, indent, false, window, cx),
            Widget::Check => self.render_check_field(field, tags, feature, indent, cx),
            Widget::Radio => self.render_radio_field(field, tags, feature, indent, cx),
            Widget::Combo => self.render_combo_field(field, tags, feature, indent, cx),
            Widget::MultiKey if field.field_type == osm_gpui::fields::FieldType::StructureRadio => {
                self.render_structure_radio_field(field, tags, feature, indent, cx)
            }
            Widget::MultiKey => self.render_multi_key_field(field, tags, feature, window, cx),
            Widget::PrefixMulti => self.render_prefix_multi_field(field, tags, feature, indent, cx),
            Widget::SemiCombo => self.render_semi_combo_field(field, tags, feature, indent, cx),
        }
    }

    /// A single-line text box, with the pickers some field types add.
    /// `is_bare` drops the name column and shows the name as the placeholder, for
    /// a cell of the address grid.
    #[allow(clippy::too_many_arguments)]
    fn render_text_field(
        &mut self,
        field: &osm_gpui::fields::Field,
        tags: &Tags,
        feature: osm_gpui::selection::FeatureRef,
        indent: bool,
        is_bare: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // Labels, placeholders and option labels follow the UI language;
        // tag keys and values never do.
        let cat = osm_gpui::catalogue::Catalogue::bundled();
        {
            let current = tags.get(&field.key).map(str::to_string).unwrap_or_default();
            let input = self.text_field_input(
                &field.id,
                &current,
                // Drawn by `text_control`, in a lighter colour.
                None,
                feature,
                field.key.clone(),
                window,
                cx,
            );
            if self.fields_panel.pending_field_focus.as_deref() == Some(field.id.as_str()) {
                self.fields_panel.pending_field_focus = None;
                input.update(cx, |state, cx| state.focus(window, cx));
            }
            if field.field_type == osm_gpui::fields::FieldType::Tel
                && self
                    .fields_panel
                    .fields_text_subscribed
                    .insert(format!("{}#phone", field.id))
            {
                cx.subscribe_in(
                    &input,
                    window,
                    move |this: &mut Self, input, event: &InputEvent, window, cx| {
                        if !matches!(event, InputEvent::Change) {
                            return;
                        }
                        let value = input.read(cx).value().to_string();
                        let formatted = osm_gpui::phone::format_phone(
                            &value,
                            this.phone_region(&feature).as_deref(),
                        );
                        if formatted != value {
                            input.update(cx, |state, cx| state.set_value(formatted, window, cx));
                        }
                    },
                )
                .detach();
            }
            // Roads near the feature, offered as autocomplete for a street
            // name: a list under the box while it has focus, narrowed to
            // what is typed.
            let dropdown = if field.key == "addr:street" {
                self.street_suggestions(field, &input, feature, window, cx)
            } else {
                None
            };
            let label = cat.field_label(field).to_string();
            // The buttons sit inside the control's frame, at its right.
            let trailing: Option<gpui::AnyElement> = if is_opening_hours_key(&field.key) {
                // Hours fields get a button that opens the hours editor.
                let (input, field_key, title) = (input.clone(), field.key.clone(), label.clone());
                Some(
                    Button::new(gpui::SharedString::from(format!(
                        "field-hours-edit-{}",
                        field.id
                    )))
                    .icon(IconName::Calendar)
                    .ghost()
                    .xsmall()
                    .tooltip(tr!("dialog.opening_hours.open"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_opening_hours_dialog(
                            feature,
                            field_key.clone(),
                            title.clone(),
                            input.clone(),
                            window,
                            cx,
                        );
                    }))
                    .into_any_element(),
                )
            } else if field.field_type == osm_gpui::fields::FieldType::Url {
                // URL fields get a button that opens the value in the
                // default browser.
                let input = input.clone();
                let trailing = Button::new(gpui::SharedString::from(format!(
                    "field-url-open-{}",
                    field.id
                )))
                .icon(IconName::ExternalLink)
                .ghost()
                .xsmall()
                .tooltip(tr!("dialog.field.open_url"))
                .on_click(move |_, _, cx| {
                    if let Some(url) = web_url(input.read(cx).value().as_ref()) {
                        let _ = open::that(url);
                    }
                });
                Some(trailing.into_any_element())
            } else if field.field_type == osm_gpui::fields::FieldType::Colour
                || osm_gpui::colour::is_colour_key(&field.key)
            {
                Some(self.colour_picker_button(field, &current, feature, window, cx))
            } else if field.field_type == osm_gpui::fields::FieldType::Date {
                Some(self.date_picker_button(field, &current, feature, window, cx))
            } else {
                None
            };
            let control = text_control(
                &field.id,
                &input,
                if is_bare {
                    &label
                } else {
                    cat.field_placeholder(field).unwrap_or("")
                },
                trailing,
                window,
                cx,
            );
            // The list hangs off the control, so it floats over what is
            // below and never moves the form.
            let control = gpui::div().relative().child(control).children(dropdown);
            if is_bare {
                control.into_any_element()
            } else {
                field_row(label, control, indent, cx).into_any_element()
            }
        }
    }

    /// The autocomplete list for a street-name box: roads near `feature`
    /// that contain what is typed, shown while the box has focus. Clicking
    /// one fills and commits it.
    fn street_suggestions(
        &mut self,
        field: &osm_gpui::fields::Field,
        input: &gpui::Entity<InputState>,
        feature: osm_gpui::selection::FeatureRef,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        use gpui::Focusable as _;
        // Typing narrows the list, so a change redraws it.
        if self
            .fields_panel
            .fields_text_subscribed
            .insert(format!("{}#street-suggest", field.id))
        {
            cx.subscribe(input, |_: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change | InputEvent::Focus) {
                    cx.notify();
                }
            })
            .detach();
        }
        if !input.read(cx).focus_handle(cx).is_focused(window) {
            return None;
        }
        let typed = input.read(cx).value().to_string();
        let needle = typed.trim().to_lowercase();
        let names: Vec<String> = self
            .layer_manager
            .find_layer(feature.layer_id)
            .and_then(|l| l.as_editable())
            .map(|e| e.nearby_road_names(&feature, osm_gpui::tag_suggest::NEARBY_ROAD_RADIUS_M))
            .unwrap_or_default()
            .into_iter()
            .filter(|n| n.to_lowercase().contains(&needle) && *n != typed)
            .take(STREET_SUGGESTION_LIMIT)
            .collect();
        if names.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let (fg, accent, border, bg) =
            (theme.foreground, theme.accent, theme.border, theme.popover);
        let key = field.key.clone();
        let rows = names.into_iter().enumerate().map(|(i, name)| {
            let (input, key, value) = (input.clone(), key.clone(), name.clone());
            gpui::div()
                .id(("street-suggestion", i))
                .h(gpui::px(FIELD_CONTROL_HEIGHT))
                .px(gpui::px(EDITOR_GAP))
                .flex()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .cursor_pointer()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(fg)
                .hover(|row| row.bg(accent))
                .child(name)
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        input.update(cx, |state, cx| state.set_value(value.clone(), window, cx));
                        this.apply_field_values(
                            &feature,
                            std::collections::HashMap::from([(key.clone(), value.clone())]),
                        );
                        cx.notify();
                        cx.stop_propagation();
                    }),
                )
        });
        let list = gpui::div()
            .id(gpui::SharedString::from(format!(
                "street-suggest-{}",
                field.id
            )))
            // Clicks land on the list, not on the map or panel behind it.
            .occlude()
            .min_w(gpui::px(STREET_LIST_MIN_WIDTH))
            .py_1()
            .bg(bg)
            .border_1()
            .border_color(border)
            .rounded(cx.theme().radius)
            .shadow_md()
            .flex()
            .flex_col()
            .children(rows);
        Some(
            gpui::div()
                .absolute()
                .top_full()
                .left_0()
                .right_0()
                .child(
                    gpui::deferred(
                        gpui::anchored()
                            .anchor(gpui::Anchor::TopLeft)
                            .snap_to_window_with_margin(gpui::px(8.))
                            .child(list),
                    )
                    .with_priority(2),
                )
                .into_any_element(),
        )
    }

    /// A yes/no checkbox.
    fn render_check_field(
        &mut self,
        field: &osm_gpui::fields::Field,
        tags: &Tags,
        feature: osm_gpui::selection::FeatureRef,
        indent: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cat = osm_gpui::catalogue::Catalogue::bundled();
        {
            let raw = tags.get(&field.key).map(str::to_string);
            let current = raw.as_deref() == Some("yes");
            // The state in words beside the box when it is not plain
            // yes/absent: "No", or another value as it is.
            let state_text = match raw.as_deref() {
                None | Some("yes") => None,
                Some("no") => Some(tr!("panel.fields.check_no").to_string()),
                Some(other) => Some(other.to_string()),
            };
            let field_key = field.key.clone();
            let element_id: gpui::ElementId =
                gpui::SharedString::from(format!("field-check-{}", field.id)).into();
            // Same row as the other controls: the name in the label
            // column, the box where a value would be.
            let control = gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap(gpui::px(EDITOR_GAP))
                .h(gpui::px(FIELD_CONTROL_HEIGHT))
                .child(
                    gpui_component::checkbox::Checkbox::new(element_id)
                        .checked(current)
                        .on_click(cx.listener(move |this, _: &bool, _window, cx| {
                            // Cycles absent -> yes -> no -> absent.
                            this.apply_field_values(
                                &feature,
                                std::collections::HashMap::from([(
                                    field_key.clone(),
                                    next_check_value(raw.as_deref()).to_string(),
                                )]),
                            );
                            cx.notify();
                        })),
                )
                .children(state_text.map(|text| {
                    Label::new(text)
                        .text_size(osm_gpui::ui::style::body_text_size())
                        .text_color(cx.theme().muted_foreground)
                }));
            field_row(cat.field_label(field).to_string(), control, indent, cx).into_any_element()
        }
    }

    /// A row of mutually exclusive options.
    fn render_radio_field(
        &mut self,
        field: &osm_gpui::fields::Field,
        tags: &Tags,
        feature: osm_gpui::selection::FeatureRef,
        indent: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cat = osm_gpui::catalogue::Catalogue::bundled();
        let body = osm_gpui::ui::style::current_text_scale().body;
        {
            let current_value = tags.get(&field.key).map(str::to_string);
            let field_key = field.key.clone();
            let options = field.options.clone();
            let selected_index = options
                .iter()
                .position(|opt| Some(&opt.value) == current_value.as_ref());
            // Laid out here rather than by `RadioGroup`, whose wrapped
            // lines are neither one row tall nor one spacing unit apart.
            // Each radio is a row tall with body-size text, so a group
            // that wraps stays on the grid.
            let control = gpui::div()
                .id(gpui::SharedString::from(format!(
                    "field-radio-{}",
                    field.id
                )))
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_x_3()
                .gap_y(gpui::px(EDITOR_GAP))
                .children(options.iter().enumerate().map(|(index, opt)| {
                    let (field_key, value) = (field_key.clone(), opt.value.clone());
                    let is_selected = selected_index == Some(index);
                    gpui_component::radio::Radio::new(index)
                        .label(gpui::SharedString::from(cat.option_label(field, opt)))
                        .checked(is_selected)
                        .small()
                        .text_size(body)
                        .h(gpui::px(FIELD_CONTROL_HEIGHT))
                        .items_center()
                        .on_click(cx.listener(move |this, _: &bool, _window, cx| {
                            // Clicking the selected radio again clears it.
                            this.apply_field_values(
                                &feature,
                                std::collections::HashMap::from([(
                                    field_key.clone(),
                                    radio_click_value(is_selected, &value),
                                )]),
                            );
                            cx.notify();
                        }))
                }));
            field_row(cat.field_label(field).to_string(), control, indent, cx).into_any_element()
        }
    }

    /// A drop-down of one value from a list.
    fn render_combo_field(
        &mut self,
        field: &osm_gpui::fields::Field,
        tags: &Tags,
        feature: osm_gpui::selection::FeatureRef,
        indent: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cat = osm_gpui::catalogue::Catalogue::bundled();
        {
            let current_value = tags.get(&field.key).map(str::to_string);
            let is_open = self.fields_panel.fields_open_combo.as_deref() == Some(field.id.as_str());
            // A value the options don't list (a custom one) is shown as
            // it is rather than as "None".
            let current_label = current_value
                .as_ref()
                .map(|v| {
                    field
                        .options
                        .iter()
                        .find(|o| &o.value == v)
                        .map(|o| cat.option_label(field, o).to_string())
                        .unwrap_or_else(|| v.clone())
                })
                .unwrap_or_else(|| tr!("panel.fields.none").to_string());

            // Typing while open filters the options (substring match on
            // label or value); Enter picks the first match.
            let query = if is_open {
                self.fields_panel.fields_combo_query.to_lowercase()
            } else {
                String::new()
            };
            let matches: Vec<(usize, String)> = field
                .options
                .iter()
                .enumerate()
                .filter(|(_, o)| {
                    query.is_empty()
                        || o.value.to_lowercase().contains(&query)
                        || cat.option_label(field, o).to_lowercase().contains(&query)
                })
                .map(|(i, o)| (i, o.value.clone()))
                .collect();
            let current_label = if is_open && !query.is_empty() {
                self.fields_panel.fields_combo_query.clone()
            } else {
                current_label
            };
            let focus = self
                .fields_panel
                .fields_combo_focus
                .get_or_insert_with(|| cx.focus_handle())
                .clone();

            let field_id_for_toggle = field.id.clone();
            let key_for_toggle = field.key.clone();
            // Wiki descriptions from taginfo, for values the schema has
            // no description for (loaded when the list is first opened).
            let taginfo_descriptions = match self
                .fields_panel
                .option_descriptions
                .get(&(field.key.clone(), description_language()))
            {
                Some(OptionDescriptions::Ready(m)) if is_open => m.clone(),
                _ => Default::default(),
            };
            let focus_for_toggle = focus.clone();
            // A select box: framed like the text inputs, with a chevron,
            // so a read-only-looking value reads as a control.
            let header = editor_box(cx)
                .id(format!("field-combo-header-{}", field.id))
                .justify_between()
                .hover(|el| el.bg(cx.theme().accent))
                .cursor_pointer()
                .child(
                    gpui::div()
                        .flex_1()
                        .min_w(gpui::px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .when(current_value.is_none(), |this| {
                            this.text_color(cx.theme().muted_foreground)
                        })
                        .child(current_label),
                )
                .child(
                    gpui_component::Icon::new(if is_open {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .xsmall()
                    .text_color(cx.theme().muted_foreground),
                )
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev, window, cx| {
                        this.fields_panel.fields_combo_query.clear();
                        this.fields_panel.fields_open_combo =
                            if this.fields_panel.fields_open_combo.as_deref()
                                == Some(field_id_for_toggle.as_str())
                            {
                                None
                            } else {
                                window.focus(&focus_for_toggle, cx);
                                Some(field_id_for_toggle.clone())
                            };
                        if this.fields_panel.fields_open_combo.is_none() {
                            window.focus(&this.focus_handle, cx);
                        } else {
                            this.request_option_descriptions(&key_for_toggle, cx);
                        }
                        cx.notify();
                    }),
                );

            let mut column = gpui::div()
                .flex()
                .flex_col()
                .gap(gpui::px(EDITOR_GAP))
                .child(header);

            if is_open {
                let key_field_key = field.key.clone();
                let first_match = matches.first().map(|(_, v)| v.clone());
                column = column.track_focus(&focus).on_key_down(cx.listener(
                    move |this, ev: &gpui::KeyDownEvent, window, cx| {
                        let ks = &ev.keystroke;
                        match (classify_key(ev), ks.key.as_str()) {
                            (ModalKey::Escape, _) => {
                                this.fields_panel.fields_open_combo = None;
                                window.focus(&this.focus_handle, cx);
                            }
                            (ModalKey::Enter, _) => {
                                if let Some(value) = first_match.clone() {
                                    this.apply_field_values(
                                        &feature,
                                        std::collections::HashMap::from([(
                                            key_field_key.clone(),
                                            value,
                                        )]),
                                    );
                                    this.fields_panel.fields_open_combo = None;
                                    window.focus(&this.focus_handle, cx);
                                }
                            }
                            (_, "backspace") => {
                                this.fields_panel.fields_combo_query.pop();
                            }
                            _ => match &ks.key_char {
                                Some(ch)
                                    if !ch.is_empty()
                                        && !ks.modifiers.control
                                        && !ks.modifiers.platform =>
                                {
                                    this.fields_panel.fields_combo_query.push_str(ch);
                                }
                                _ => return,
                            },
                        }
                        cx.stop_propagation();
                        cx.notify();
                    },
                ));
                let field_key = field.key.clone();
                // The first row clears the field (removes the tag).
                let clear_key = field.key.clone();
                let clear_row = gpui::div()
                    .id(format!("field-combo-clear-{}", field.id))
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .hover(|el| el.bg(cx.theme().accent))
                    .child(
                        Label::new(tr!("panel.fields.none"))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _ev, window, cx| {
                            this.apply_field_values(
                                &feature,
                                std::collections::HashMap::from([(
                                    clear_key.clone(),
                                    String::new(),
                                )]),
                            );
                            this.fields_panel.fields_open_combo = None;
                            window.focus(&this.focus_handle, cx);
                            cx.notify();
                        }),
                    );
                column = column.child(
                    gpui::div()
                        .id(format!("field-combo-options-{}", field.id))
                        .flex()
                        .flex_col()
                        .max_h(gpui::px(160.0))
                        .overflow_y_scroll()
                        // gpui's scroll listener never stops propagation, so without
                        // this the inspector behind the list scrolls along with it.
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .border_1()
                        .border_color(cx.theme().border)
                        .when(query.is_empty(), |d| d.child(clear_row))
                        .children(matches.iter().map(|(i, _)| {
                            let i = *i;
                            let opt = &field.options[i];
                            let value = opt.value.clone();
                            let field_key = field_key.clone();
                            gpui::div()
                                .id(("field-combo-option", i))
                                .px_2()
                                .py_1()
                                .cursor_pointer()
                                .hover(|el| el.bg(cx.theme().accent))
                                .child(combo_option_row(
                                    cat.option_label(field, opt).to_string(),
                                    cat.option_description(field, opt)
                                        .map(str::to_string)
                                        .or_else(|| taginfo_descriptions.get(&opt.value).cloned()),
                                    opt,
                                    field.options.iter().any(|o| o.icon.is_some()),
                                    cx,
                                ))
                                .on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(move |this, _ev, window, cx| {
                                        this.apply_field_values(
                                            &feature,
                                            std::collections::HashMap::from([(
                                                field_key.clone(),
                                                value.clone(),
                                            )]),
                                        );
                                        this.fields_panel.fields_open_combo = None;
                                        window.focus(&this.focus_handle, cx);
                                        cx.notify();
                                    }),
                                )
                        })),
                );
            }

            field_row(cat.field_label(field).to_string(), column, indent, cx).into_any_element()
        }
    }

    /// The Structure field: at most one of bridge/tunnel/... as one
    /// single-choice row.
    fn render_structure_radio_field(
        &mut self,
        field: &osm_gpui::fields::Field,
        tags: &Tags,
        feature: osm_gpui::selection::FeatureRef,
        indent: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cat = osm_gpui::catalogue::Catalogue::bundled();
        let body = osm_gpui::ui::style::current_text_scale().body;
        {
            // At most one of bridge/tunnel/... applies, so it is one
            // single-choice row. A way that already carries several
            // keeps showing each (all are checked) until one is picked.
            let subs = cat.sub_fields(field, tags);
            let all_keys: Vec<String> = subs.iter().map(|s| s.key.clone()).collect();
            let none_checked = !subs.iter().any(|s| tags.get(&s.key) == Some("yes"));
            let mut entries: Vec<(Option<String>, String, bool)> =
                vec![(None, tr!("panel.fields.none").to_string(), none_checked)];
            entries.extend(subs.iter().map(|s| {
                (
                    Some(s.key.clone()),
                    s.label.clone(),
                    tags.get(&s.key) == Some("yes"),
                )
            }));
            let control = gpui::div()
                .id(gpui::SharedString::from(format!(
                    "field-structure-{}",
                    field.id
                )))
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_x_3()
                .gap_y(gpui::px(EDITOR_GAP))
                .children(entries.into_iter().enumerate().map(
                    |(index, (chosen, label, checked))| {
                        let all_keys = all_keys.clone();
                        gpui_component::radio::Radio::new(index)
                            .label(gpui::SharedString::from(label))
                            .checked(checked)
                            .small()
                            .text_size(body)
                            .h(gpui::px(FIELD_CONTROL_HEIGHT))
                            .items_center()
                            .on_click(cx.listener(move |this, _: &bool, _window, cx| {
                                // One tag write, so one undo step.
                                let values = all_keys
                                    .iter()
                                    .map(|k| {
                                        let v = if Some(k) == chosen.as_ref() {
                                            "yes"
                                        } else {
                                            ""
                                        };
                                        (k.clone(), v.to_string())
                                    })
                                    .collect();
                                this.apply_field_values(&feature, values);
                                cx.notify();
                            }))
                    },
                ));
            field_row(cat.field_label(field).to_string(), control, indent, cx).into_any_element()
        }
    }

    /// Several keys under one heading, one row per key.
    fn render_multi_key_field(
        &mut self,
        field: &osm_gpui::fields::Field,
        tags: &Tags,
        feature: osm_gpui::selection::FeatureRef,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cat = osm_gpui::catalogue::Catalogue::bundled();
        let body = osm_gpui::ui::style::current_text_scale().body;
        {
            // Several keys: the field's name as a sub-heading, then one
            // row per key, set in from a rule so the group reads as one.
            let heading = gpui::div()
                .h(gpui::px(FIELD_CONTROL_HEIGHT))
                .flex()
                .flex_row()
                .items_center()
                .text_size(body)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(cat.field_label(field).to_string());
            // The rule is drawn over the rows' left edge (not as a
            // border, which would push them sideways), and the rows set
            // only their names in from it.
            let rule = gpui::div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(gpui::px(2.))
                .bg(cx.theme().border);
            let mut group = gpui::div()
                .relative()
                .flex()
                .flex_col()
                .gap(gpui::px(EDITOR_GAP));
            let subs = cat.sub_fields(field, tags);
            if field.field_type == osm_gpui::fields::FieldType::Address {
                // Postal order on a compact grid: housenumber + street on
                // one row, city + state + postcode on the next, with each
                // name as its box's placeholder.
                let mut i = 0;
                while i < subs.len() {
                    let row = osm_gpui::fields::address_grid_row(&subs[i].key);
                    let mut end = i + 1;
                    if row.is_some() {
                        while end < subs.len()
                            && osm_gpui::fields::address_grid_row(&subs[end].key) == row
                        {
                            end += 1;
                        }
                    }
                    let mut line = gpui::div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(gpui::px(EDITOR_GAP));
                    for sub in &subs[i..end] {
                        let cell =
                            self.render_text_field(sub, tags, feature, false, true, window, cx);
                        line = line.child(gpui::div().flex_1().min_w(gpui::px(0.)).child(cell));
                    }
                    group = group.child(line);
                    i = end;
                }
            } else {
                for sub in subs {
                    group =
                        group.child(self.render_one_field(&sub, tags, feature, true, window, cx));
                }
            }
            gpui::div()
                .flex()
                .flex_col()
                .gap(gpui::px(EDITOR_GAP))
                .child(heading)
                .child(group.child(rule))
                .into_any_element()
        }
    }

    /// A prefix plus option (`payment:cash=yes`) shown as chips.
    fn render_prefix_multi_field(
        &mut self,
        field: &osm_gpui::fields::Field,
        tags: &Tags,
        feature: osm_gpui::selection::FeatureRef,
        indent: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cat = osm_gpui::catalogue::Catalogue::bundled();
        let body = osm_gpui::ui::style::current_text_scale().body;
        {
            // `payment:` + `cash` -> payment:cash=yes. Chips for the set
            // options; picking one sets its key, a chip's x clears it.
            let set: Vec<&osm_gpui::fields::FieldOption> = field
                .options
                .iter()
                .filter(|o| tags.get(&format!("{}{}", field.key, o.value)).is_some())
                .collect();
            let is_open = self.fields_panel.fields_open_combo.as_deref() == Some(field.id.as_str());
            let mut column = gpui::div().flex().flex_col().gap(gpui::px(EDITOR_GAP));
            // The set values and the "add" link share one wrapping line.
            let chip_row = gpui::div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(gpui::px(EDITOR_GAP))
                .children(set.iter().map(|opt| {
                    let tag_key = format!("{}{}", field.key, opt.value);
                    value_chip(cx)
                        .id(format!("field-prefixmulti-chip-{}", tag_key))
                        .child(
                            Label::new(format!("{} ×", cat.option_label(field, opt)))
                                .text_size(body),
                        )
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _ev, _window, cx| {
                                this.apply_field_values(
                                    &feature,
                                    std::collections::HashMap::from([(
                                        tag_key.clone(),
                                        String::new(),
                                    )]),
                                );
                                cx.notify();
                            }),
                        )
                }));
            let field_id_for_toggle = field.id.clone();
            column = column.child(
                chip_row.child(
                    add_value_link(cx)
                        .id(format!("field-prefixmulti-add-{}", field.id))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _ev, _window, cx| {
                                this.fields_panel.fields_open_combo =
                                    if this.fields_panel.fields_open_combo.as_deref()
                                        == Some(field_id_for_toggle.as_str())
                                    {
                                        None
                                    } else {
                                        Some(field_id_for_toggle.clone())
                                    };
                                cx.notify();
                            }),
                        ),
                ),
            );
            if is_open {
                column = column.child(
                    gpui::div()
                        .id(format!("field-prefixmulti-options-{}", field.id))
                        .flex()
                        .flex_col()
                        .max_h(gpui::px(160.0))
                        .overflow_y_scroll()
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .border_1()
                        .border_color(cx.theme().border)
                        .children(
                            field
                                .options
                                .iter()
                                .filter(|o| !set.iter().any(|s| s.value == o.value))
                                .enumerate()
                                .map(|(i, opt)| {
                                    let tag_key = format!("{}{}", field.key, opt.value);
                                    gpui::div()
                                        .id(("field-prefixmulti-option", i))
                                        .px_2()
                                        .py_1()
                                        .cursor_pointer()
                                        .hover(|el| el.bg(cx.theme().accent))
                                        .child(Label::new(cat.option_label(field, opt).to_string()))
                                        .on_mouse_down(
                                            gpui::MouseButton::Left,
                                            cx.listener(move |this, _ev, _window, cx| {
                                                this.apply_field_values(
                                                    &feature,
                                                    std::collections::HashMap::from([(
                                                        tag_key.clone(),
                                                        "yes".to_string(),
                                                    )]),
                                                );
                                                this.fields_panel.fields_open_combo = None;
                                                cx.notify();
                                            }),
                                        )
                                }),
                        ),
                );
            }
            field_row(cat.field_label(field).to_string(), column, indent, cx).into_any_element()
        }
    }

    /// A semicolon-separated list of values shown as chips.
    fn render_semi_combo_field(
        &mut self,
        field: &osm_gpui::fields::Field,
        tags: &Tags,
        feature: osm_gpui::selection::FeatureRef,
        indent: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cat = osm_gpui::catalogue::Catalogue::bundled();
        let body = osm_gpui::ui::style::current_text_scale().body;
        {
            let current_values: Vec<String> = tags
                .get(&field.key)
                .map(|v| {
                    v.split(';')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let is_open = self.fields_panel.fields_open_combo.as_deref() == Some(field.id.as_str());

            let mut column = gpui::div().flex().flex_col().gap(gpui::px(EDITOR_GAP));

            // Chips for already-selected values, each removable; the
            // "add" link shares their line.
            let chips = gpui::div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(gpui::px(EDITOR_GAP))
                .children(current_values.iter().map(|value| {
                    let field_key = field.key.clone();
                    let value_to_remove = value.clone();
                    let remaining: Vec<String> = current_values
                        .iter()
                        .filter(|v| *v != &value_to_remove)
                        .cloned()
                        .collect();
                    let label = field
                        .options
                        .iter()
                        .find(|o| &o.value == value)
                        .map(|o| cat.option_label(field, o).to_string())
                        .unwrap_or_else(|| value.clone());
                    value_chip(cx)
                        .id(format!("field-multicombo-chip-{}", value))
                        .child(Label::new(format!("{} ×", label)).text_size(body))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _ev, _window, cx| {
                                this.apply_field_values(
                                    &feature,
                                    std::collections::HashMap::from([(
                                        field_key.clone(),
                                        remaining.join(";"),
                                    )]),
                                );
                                cx.notify();
                            }),
                        )
                }));

            let field_id_for_toggle = field.id.clone();
            column = column.child(
                chips.child(
                    add_value_link(cx)
                        .id(format!("field-multicombo-add-{}", field.id))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _ev, _window, cx| {
                                this.fields_panel.fields_open_combo =
                                    if this.fields_panel.fields_open_combo.as_deref()
                                        == Some(field_id_for_toggle.as_str())
                                    {
                                        None
                                    } else {
                                        Some(field_id_for_toggle.clone())
                                    };
                                cx.notify();
                            }),
                        ),
                ),
            );

            if is_open {
                let field_key = field.key.clone();
                let current_values_for_options = current_values.clone();
                column = column.child(
                    gpui::div()
                        .id(format!("field-multicombo-options-{}", field.id))
                        .flex()
                        .flex_col()
                        .max_h(gpui::px(160.0))
                        .overflow_y_scroll()
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .border_1()
                        .border_color(cx.theme().border)
                        .children(
                            field
                                .options
                                .iter()
                                .filter(|opt| !current_values_for_options.contains(&opt.value))
                                .enumerate()
                                .map(|(i, opt)| {
                                    let value = opt.value.clone();
                                    let field_key = field_key.clone();
                                    let base_values = current_values_for_options.clone();
                                    gpui::div()
                                        .id(("field-multicombo-option", i))
                                        .px_2()
                                        .py_1()
                                        .cursor_pointer()
                                        .hover(|el| el.bg(cx.theme().accent))
                                        .child(Label::new(cat.option_label(field, opt).to_string()))
                                        .on_mouse_down(
                                            gpui::MouseButton::Left,
                                            cx.listener(move |this, _ev, _window, cx| {
                                                let mut updated = base_values.clone();
                                                updated.push(value.clone());
                                                this.apply_field_values(
                                                    &feature,
                                                    std::collections::HashMap::from([(
                                                        field_key.clone(),
                                                        updated.join(";"),
                                                    )]),
                                                );
                                                this.fields_panel.fields_open_combo = None;
                                                cx.notify();
                                            }),
                                        )
                                }),
                        ),
                );
            }

            field_row(cat.field_label(field).to_string(), column, indent, cx).into_any_element()
        }
    }

    /// Show an optional field and close the "Add field" list. A text box
    /// takes focus once it has rendered; focus otherwise returns to the panel.
    fn add_field(&mut self, field_id: String, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.fields_panel
            .fields_promoted_more_fields
            .insert(field_id.clone());
        self.fields_panel.fields_more_open_for = None;
        self.fields_panel.pending_field_focus = Some(field_id);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// The Fields accordion section body.
    pub(crate) fn render_fields_section(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // The side panel only shows this section for a single selected
        // feature; there is nothing to say otherwise.
        if self.selected.len() != 1 {
            return gpui::div().into_any_element();
        }

        let feature = self.selected[0];

        let Some((preset, tags, geometry)) = self.matched_preset_for_field_editing(&feature) else {
            return Label::new(tr!("panel.fields.no_preset"))
                .text_color(cx.theme().muted_foreground)
                .into_any_element();
        };

        // Which fields to show was settled when the index loaded (references
        // and inheritance); here only the feature's geometry and tags decide
        // what applies, plus what the user has added.
        let cat = osm_gpui::catalogue::Catalogue::bundled();
        let resolved = cat.fields_for(
            preset,
            geometry,
            &tags,
            &self.fields_panel.fields_promoted_more_fields,
            self.phone_region(&feature).as_deref(),
        );
        // Only a feature with nothing to show *and* nothing to add is empty;
        // universal fields (name, note, ...) are always on offer.
        if resolved.shown.is_empty() && resolved.addable.is_empty() {
            return Label::new(tr!("panel.fields.no_fields"))
                .text_color(cx.theme().muted_foreground)
                .into_any_element();
        }

        let field_elements: Vec<gpui::AnyElement> = resolved
            .shown
            .into_iter()
            .map(|view| self.render_one_field(view.field, &tags, feature, false, window, cx))
            .collect();
        // A field that isn't a text box has nothing to focus.
        self.fields_panel.pending_field_focus = None;

        let mut column = gpui::div().flex().flex_col().gap(gpui::px(EDITOR_GAP));
        column = column.children(field_elements);

        let addable = resolved.addable;

        if !addable.is_empty() {
            // One "Add field" control instead of a row per optional field
            // (a cafe has fifteen), so the sections below stay on screen.
            let more_open = self.fields_panel.fields_more_open_for == Some(feature);
            // Made up front so the button's click can focus it even on the
            // first open, before the list has rendered.
            self.fields_panel
                .add_field_focus
                .get_or_insert_with(|| cx.focus_handle());
            column = column.child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .child(osm_gpui::ui::style::flush_left(
                        Button::new("field-add-more-toggle")
                            .label(tr!("panel.fields.add_field", count = addable.len()))
                            .icon(if more_open {
                                IconName::ChevronDown
                            } else {
                                IconName::Plus
                            })
                            .ghost()
                            .small()
                            .on_click(cx.listener(move |this, _ev, window, cx| {
                                this.fields_panel.add_field_query.clear();
                                this.fields_panel.fields_more_open_for =
                                    if more_open { None } else { Some(feature) };
                                if more_open {
                                    window.focus(&this.focus_handle, cx);
                                } else if let Some(h) = this.fields_panel.add_field_focus.clone() {
                                    window.focus(&h, cx);
                                }
                                cx.notify();
                            })),
                    )),
            );
            if more_open {
                let focus = self
                    .fields_panel
                    .add_field_focus
                    .get_or_insert_with(|| cx.focus_handle())
                    .clone();
                let query = self.fields_panel.add_field_query.to_lowercase();
                let addable: Vec<_> = addable
                    .into_iter()
                    .filter(|v| query.is_empty() || v.label.to_lowercase().contains(&query))
                    .collect();
                let first_match = addable.first().map(|v| v.field.id.clone());
                column = column.child(
                    gpui::div()
                        .id("field-add-more-list")
                        .track_focus(&focus)
                        .on_key_down(cx.listener(
                            move |this, ev: &gpui::KeyDownEvent, window, cx| {
                                let ks = &ev.keystroke;
                                match (classify_key(ev), ks.key.as_str()) {
                                    (ModalKey::Escape, _) => {
                                        this.fields_panel.fields_more_open_for = None;
                                        window.focus(&this.focus_handle, cx);
                                    }
                                    (ModalKey::Enter, _) => {
                                        if let Some(id) = first_match.clone() {
                                            this.add_field(id, window, cx);
                                        }
                                    }
                                    (_, "backspace") => {
                                        this.fields_panel.add_field_query.pop();
                                    }
                                    _ => match &ks.key_char {
                                        Some(ch)
                                            if !ch.is_empty()
                                                && !ks.modifiers.control
                                                && !ks.modifiers.platform =>
                                        {
                                            this.fields_panel.add_field_query.push_str(ch);
                                        }
                                        _ => return,
                                    },
                                }
                                cx.stop_propagation();
                                cx.notify();
                            },
                        ))
                        .child(
                            Label::new(if query.is_empty() {
                                tr!("panel.fields.add_field_type_hint").to_string()
                            } else {
                                self.fields_panel.add_field_query.clone()
                            })
                            .text_color(cx.theme().muted_foreground),
                        )
                        .flex()
                        .flex_col()
                        .items_start()
                        .max_h(gpui::px(200.0))
                        .overflow_y_scroll()
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded_md()
                        .p_1()
                        .children(addable.into_iter().map(|view| {
                            let field_id = view.field.id.clone();
                            Button::new(gpui::SharedString::from(format!(
                                "field-add-more-{}",
                                field_id
                            )))
                            .label(view.label.to_string())
                            .ghost()
                            .small()
                            .on_click(cx.listener(
                                move |this, _ev, window, cx| {
                                    this.add_field(field_id.clone(), window, cx);
                                },
                            ))
                        })),
                );
            }
        }

        column.into_any_element()
    }

    /// Resolve the matched `Preset` and current tags for the single
    /// selected feature, or `None` if the feature/layer/tags/geometry
    /// can't be resolved (as `describe_selected_feature` does).
    fn matched_preset_for_field_editing(
        &self,
        feat: &osm_gpui::selection::FeatureRef,
    ) -> Option<(
        &'static osm_gpui::presets::Preset,
        Tags,
        osm_gpui::presets::Geometry,
    )> {
        let layer = self.layer_manager.find_layer(feat.layer_id)?;
        let editable = layer.as_editable()?;
        let tags = editable.feature_tags(feat)?;
        let geometry = editable.feature_geometry(feat, osm_gpui::presets::area_keys())?;
        let preset = osm_gpui::catalogue::Catalogue::bundled().match_preset(&tags, geometry)?;
        Some((preset, tags, geometry))
    }
}

#[cfg(test)]
mod check_radio_tests {
    use super::*;

    #[test]
    fn check_cycles_absent_yes_no_absent() {
        assert_eq!(next_check_value(None), "yes");
        assert_eq!(next_check_value(Some("yes")), "no");
        assert_eq!(next_check_value(Some("no")), "");
        assert_eq!(next_check_value(Some("limited")), "yes");
    }

    #[test]
    fn selected_radio_clears() {
        assert_eq!(radio_click_value(true, "fee"), "");
        assert_eq!(radio_click_value(false, "fee"), "fee");
    }

    fn radio_field(n: usize) -> osm_gpui::fields::Field {
        osm_gpui::fields::Field {
            id: "f".into(),
            key: "k".into(),
            field_type: osm_gpui::fields::FieldType::Radio,
            options: (0..n)
                .map(|i| osm_gpui::fields::FieldOption {
                    value: format!("v{i}"),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn radio_with_many_options_is_a_select_box() {
        use osm_gpui::fields::Widget;
        assert_eq!(effective_widget(&radio_field(2)), Widget::Radio);
        assert_eq!(effective_widget(&radio_field(3)), Widget::Combo);
    }
}

#[cfg(test)]
mod web_url_tests {
    use super::web_url;

    #[test]
    fn opens_web_addresses() {
        assert_eq!(web_url(""), None);
        assert_eq!(
            web_url("  https://a.org/x "),
            Some("https://a.org/x".into())
        );
        assert_eq!(web_url("example.com"), Some("https://example.com".into()));
        assert_eq!(web_url("file:///etc/passwd"), None);
        assert_eq!(web_url("not a url"), None);
    }
}
