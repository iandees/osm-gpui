//! The right-hand side panel: Layers, the selection's sections (Fields, Tags,
//! Relations, Members), Validation, and History.

use gpui::{div, prelude::*, px, Context, MouseDownEvent, SharedString};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::Input,
    label::Label,
    menu::{ContextMenuExt, DropdownMenu as _},
    ActiveTheme, Icon, IconName, Sizable,
};

use crate::fields_section::EDITOR_GAP;
use osm_gpui::layers::LayerId;
use osm_gpui::tags::Tags;
use osm_gpui::ui::style::{
    body_text_size, empty_state, flush_left, hint, interactive_row, muted_text_size, panel_row,
    section_header, PANEL_ROW_HEIGHT,
};
use osm_gpui::{tr, tr_count};

use crate::imagery_offset_ui::{AdjustLayerImageryOffset, ResetLayerImageryOffset};
use crate::{
    DeleteLayer, FindTagQuery, MapViewer, MoveLayer, OpenTagUrl, PendingTagEditOpen,
    SetActiveLayer, ToggleLayerVisibilityAction, ZoomToLayer,
};

use crate::side_panel_layout as layout;

/// A collapsible section of the side panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SidePanelSection {
    Layers,
    Fields,
    Tags,
    History,
    Relations,
    Members,
    Validation,
    Junction,
    Lanes,
    Todo,
    /// The selection zone (also an open note or extension panels).
    Selection,
}

impl SidePanelSection {
    /// How many sections there are.
    const COUNT: usize = SidePanelSection::Selection as usize + 1;

    /// Layers, History, Validation and To-do are zones of their own, like
    /// the selection; the rest sit inside the selection zone.
    fn is_document_level(self) -> bool {
        matches!(
            self,
            SidePanelSection::Layers
                | SidePanelSection::Selection
                | SidePanelSection::History
                | SidePanelSection::Validation
                | SidePanelSection::Todo
        )
    }
}

/// Which side-panel sections are expanded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OpenSections([bool; SidePanelSection::COUNT]);

impl OpenSections {
    pub(crate) fn is_open(&self, section: SidePanelSection) -> bool {
        self.0[section as usize]
    }

    pub(crate) fn set(&mut self, section: SidePanelSection, open: bool) {
        self.0[section as usize] = open;
    }

    pub(crate) fn toggle(&mut self, section: SidePanelSection) {
        let slot = &mut self.0[section as usize];
        *slot = !*slot;
    }
}

impl Default for OpenSections {
    /// Everything open except History, Validation, Junction and Lanes, which
    /// keep to their headers until the user opens them.
    fn default() -> Self {
        let mut open = OpenSections([true; SidePanelSection::COUNT]);
        open.set(SidePanelSection::History, false);
        open.set(SidePanelSection::Validation, false);
        open.set(SidePanelSection::Junction, false);
        open.set(SidePanelSection::Lanes, false);
        open
    }
}

/// What a Layers row needs of a layer: its index in `LayerManager::layers()`
/// (what the row's actions take), id, name, visible, modified, is an OSM
/// layer, and (imagery layers only) its imagery offset.
pub(crate) type LayerRowInfo = (
    usize,
    LayerId,
    String,
    bool,
    bool,
    bool,
    Option<osm_gpui::imagery_offset::ImageryOffset>,
);

/// What a Members row needs to know about its relation, shared by every row.
struct MemberRowContext<'a> {
    layer_id: osm_gpui::layers::LayerId,
    relation_id: osm_gpui::ids::RelationId,
    editable: &'a dyn osm_gpui::layers::EditableLayer,
    total: usize,
    has_missing: bool,
}

/// One membership of the selected feature in a relation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Membership {
    pub relation_id: osm_gpui::ids::RelationId,
    /// The relation's display name.
    pub name: String,
    pub role: String,
    /// Where the feature is in the relation's member list.
    pub index: usize,
}

/// Whether the Selection header offers the change-feature-type control, and
/// if so whether it is enabled: shown for exactly one selected feature (the
/// case the Fields section is shown for), disabled while an upload freezes
/// the layers.
pub(crate) fn header_change_type_control(selected: usize, edits_blocked: bool) -> Option<bool> {
    (selected == 1).then_some(!edits_blocked)
}

impl MapViewer {
    const SELECTION_MAX_VISIBLE_ROWS: usize = 10;
    /// A selection of tens of thousands (Edit > Select All, Edit > Find)
    /// lists only this many features; the rest are summarized.
    const SELECTION_LIST_CAP: usize = 200;
    /// Above this many selected features the Tags section stops combining
    /// their tags (that work is repeated on every frame).
    const TAGS_AGGREGATE_LIMIT: usize = 5000;

    /// The Layers list's rows, top of the stack first: the first row is the
    /// layer drawn on top of the map.
    pub(crate) fn layer_rows(&self) -> Vec<LayerRowInfo> {
        self.layer_manager
            .top_first()
            .map(|(index, layer)| {
                let osm = layer.as_osm();
                (
                    index,
                    layer.id(),
                    layer.name().to_string(),
                    layer.is_visible(),
                    osm.is_some_and(|o| self.has_unsaved_work(o)),
                    osm.is_some(),
                    layer.as_imagery().map(|i| i.imagery_offset()),
                )
            })
            .collect()
    }

    /// The right pane: Layers, the selection zone, Validation and History
    /// stacked top-to-bottom (heights are planned in `side_panel_layout`).
    pub(crate) fn render_side_panel(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let layer_info = self.layer_rows();

        let selection_section = self.render_selection_section(cx);
        let fields_section = self.render_fields_section(window, cx);
        let tags_section = self.render_tags_section(cx);
        let relations_section = self.render_relations_section(cx);
        let open_relations = self.side_panel_open.is_open(SidePanelSection::Relations);
        let members_section = self.render_members_section(window, cx);
        let open_members = self.side_panel_open.is_open(SidePanelSection::Members);
        let junction_section = self.render_junction_section(cx);
        let open_junction = self.side_panel_open.is_open(SidePanelSection::Junction);
        let lanes_section = self.render_lanes_section(cx);
        let open_lanes = self.side_panel_open.is_open(SidePanelSection::Lanes);

        let open_layers = self.side_panel_open.is_open(SidePanelSection::Layers);
        let open_fields = self.side_panel_open.is_open(SidePanelSection::Fields);
        let open_tags = self.side_panel_open.is_open(SidePanelSection::Tags);
        let open_history = self.side_panel_open.is_open(SidePanelSection::History);
        let open_selection = self.side_panel_open.is_open(SidePanelSection::Selection);
        // Collapsed, the header says how many steps are in it.
        let steps = self.undo_stack.actions.len();
        let history_steps = (!open_history && steps > 0).then(|| {
            hint(tr_count!("panel.history.steps", steps), cx)
                .flex_1()
                .min_w_0()
                .truncate()
                .into_any_element()
        });

        let selected_count = self.selected.len();
        let (empty_title, empty_hint) = self.selection_empty_text();
        let muted = cx.theme().muted_foreground;
        let selection_header = self.render_selection_header(cx);
        let part_tools = self.render_part_tools(cx);

        // An open note takes the Selection zone's place.
        let note_section = self
            .render_note_section(cx)
            .or_else(|| self.render_vector_feature_section(cx));
        let note_open = note_section.is_some();
        // Extension panels: sections of their own after the selection's.
        let extension_panels = self.render_extension_panels(cx);
        let extensions_shown = !extension_panels.is_empty();
        let (note_title, note_status, note_body) = match note_section {
            Some((title, status, body)) => (Some(title), Some(status), Some(body)),
            None => (None, None, None),
        };
        // The middle zone always has a title strip, so it can be collapsed
        // like every other section.
        let strip_shown = true;
        let selection_title = match (note_title, self.selected.len()) {
            (Some(title), _) => title,
            (None, 0) if extensions_shown => tr!("panel.extensions.title"),
            (None, 0 | 1) => tr!("panel.selection.title"),
            (None, n) => tr_count!("panel.selection.title_count", n),
        };

        // How tall Layers, Validation and History lists may be (see
        // `side_panel_layout`); the middle zone gets the rest.
        let panel_height = (window.viewport_size().height
            - px(crate::status_bar::STATUS_BAR_HEIGHT)
            - crate::menu::top_chrome_height())
        .as_f32();
        let rows = |n: usize| n.max(1) as f32 * (PANEL_ROW_HEIGHT + 4.0);
        // Map Features lists folded out under their layers' rows.
        let filters_extra: f32 = layer_info
            .iter()
            .filter(|row| row.5 && self.layer_filters_open.contains(&row.1))
            .map(|row| self.layer_filters_height(row.1))
            .sum();
        let plan = layout::plan_with_strip(
            panel_height,
            layout::Want {
                open: self.side_panel_open.is_open(SidePanelSection::Layers),
                content: rows(layer_info.len()) + filters_extra,
                extra: filters_extra,
            },
            self.todo_want(),
            self.validation_want(),
            layout::Want {
                open: self.side_panel_open.is_open(SidePanelSection::History),
                content: self.undo_stack.actions.len().max(1) as f32 * PANEL_ROW_HEIGHT,
                extra: 0.0,
            },
            strip_shown,
        );
        let layers_section = self.render_layers_section(&layer_info, plan.layers, window, cx);
        let history_section = self.render_history_section(plan.history, cx);
        let validation_section =
            self.render_validation_section(plan.validation.unwrap_or_default(), cx);
        let todo_section = self.render_todo_section(plan.todo.unwrap_or_default(), cx);

        // The selection header stays put while there is room for it and the
        // scrolling part below; otherwise it scrolls with that part.
        let header_shown = selected_count == 1 && !note_open;
        let (pinned_header, scrolled_header) = match (header_shown, plan.pins_selection_header()) {
            (true, true) => (Some(selection_header), None),
            (true, false) => (None, Some(selection_header)),
            (false, _) => (None, None),
        };

        let resize_handle = self.render_resize_handle(cx);

        div()
            .w(px(self.side_panel_width))
            .flex_shrink_0()
            .h_full()
            .relative()
            .bg(cx.theme().sidebar)
            .border_l_1()
            .border_color(cx.theme().border)
            .flex()
            .flex_col()
            .overflow_hidden()
            // Stacked zones (see `side_panel_layout`): Layers keeps its
            // height up to a cap; the middle zone takes the rest and
            // scrolls; Validation and History are bounded lists under
            // always-visible headers.
            .child(
                self.collapsible_section(
                    tr!("panel.layers.title"),
                    SidePanelSection::Layers,
                    open_layers,
                    layers_section,
                    cx,
                )
                .flex_shrink_0(),
            )
            // The middle zone, the flexible one: a title strip (only for an
            // open note or the extension panels; the selection needs none)
            // and (for an open note, or one selected feature when there is
            // room) its header, both pinned, then a lighter surface holding
            // everything else, which scrolls.
            .child(
                div()
                    .id("side-panel-middle")
                    // Collapsed, the zone is just its strip.
                    .when(open_selection, |this| this.flex_1().min_h(px(0.)))
                    .when(!open_selection, |this| this.flex_shrink_0())
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .children(
                        strip_shown.then(|| self.zone_strip(selection_title, open_selection, cx)),
                    )
                    .children(
                        note_status
                            .filter(|_| open_selection)
                            .map(|status| div().flex_shrink_0().child(status)),
                    )
                    .children(pinned_header.filter(|_| open_selection).map(|header| {
                        div()
                            .flex_shrink_0()
                            .bg(cx.theme().background)
                            .child(header)
                    }))
                    .when(open_selection, |zone| {
                        zone.child(
                            div()
                                // A note and a selection keep separate scroll
                                // positions.
                                .id(if note_open {
                                    "side-panel-note-scroll"
                                } else {
                                    "side-panel-scroll"
                                })
                                .flex_1()
                                .min_h(px(0.))
                                .overflow_y_scroll()
                                .when(!note_open, |d| {
                                    d.track_scroll(&self.tag_edit.tag_suggest.panel_scroll)
                                })
                                .bg(cx.theme().background)
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_shrink_0()
                                        // Nothing selected: one friendly message instead
                                        // of empty Fields and Tags sections.
                                        .children(scrolled_header)
                                        .children(note_body)
                                        .when(
                                            selected_count == 0 && !note_open && !extensions_shown,
                                            |group| {
                                                group.child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .items_center()
                                                        .gap_1()
                                                        .px_4()
                                                        .py_6()
                                                        .child(
                                                            Label::new(empty_title.clone())
                                                                .text_color(muted),
                                                        )
                                                        .child(
                                                            hint(empty_hint.clone(), cx)
                                                                .text_center(),
                                                        ),
                                                )
                                            },
                                        )
                                        .when(selected_count > 0 && !note_open, |group| {
                                            group
                                                .when(selected_count > 1, |group| {
                                                    group.child(
                                                        div()
                                                            .px_2()
                                                            .py_1()
                                                            .child(selection_section),
                                                    )
                                                })
                                                // On the tilted map, a building's
                                                // part tools (split, add part).
                                                .children(part_tools)
                                                // A road's Lanes come before its
                                                // (long) Fields, so they show.
                                                .children(lanes_section.map(|section| {
                                                    self.collapsible_section(
                                                        tr!("panel.lanes.title"),
                                                        SidePanelSection::Lanes,
                                                        open_lanes,
                                                        section,
                                                        cx,
                                                    )
                                                }))
                                                .when(selected_count == 1, |group| {
                                                    group.child(self.collapsible_section(
                                                        tr!("panel.fields.title"),
                                                        SidePanelSection::Fields,
                                                        open_fields,
                                                        fields_section,
                                                        cx,
                                                    ))
                                                })
                                                .children(junction_section.map(|section| {
                                                    self.collapsible_section(
                                                        tr!("panel.junction.title"),
                                                        SidePanelSection::Junction,
                                                        open_junction,
                                                        section,
                                                        cx,
                                                    )
                                                }))
                                                .child(self.collapsible_section(
                                                    tr!("panel.tags.title"),
                                                    SidePanelSection::Tags,
                                                    open_tags,
                                                    tags_section,
                                                    cx,
                                                ))
                                                .children(members_section.map(
                                                    |(count, section)| {
                                                        self.collapsible_section(
                                                            tr_count!(
                                                                "panel.members.title_count",
                                                                count
                                                            ),
                                                            SidePanelSection::Members,
                                                            open_members,
                                                            section,
                                                            cx,
                                                        )
                                                    },
                                                ))
                                                .children(relations_section.map(|section| {
                                                    self.collapsible_section(
                                                        tr!("panel.relations.title"),
                                                        SidePanelSection::Relations,
                                                        open_relations,
                                                        section,
                                                        cx,
                                                    )
                                                }))
                                        })
                                        .children(extension_panels),
                                ),
                        )
                    }),
            )
            // The to-do list, then Validation (only after a run): both only
            // when shown, directly above History.
            .children(todo_section)
            .children(validation_section)
            // Pinned to the bottom; may shrink to its header in a very short
            // window.
            .child(
                self.collapsible_section_with(
                    tr!("panel.history.title"),
                    SidePanelSection::History,
                    open_history,
                    history_steps,
                    history_section,
                    cx,
                )
                .flex_shrink(1.)
                .min_h(px(32.))
                .overflow_hidden(),
            )
            // Last, so it sits on top of the scrolling content.
            .child(resize_handle)
    }

    /// A thin strip along the panel's left edge that drags its width.
    /// The drag itself is tracked on the window root (see `render`), so
    /// it keeps following the pointer once it leaves this strip.
    fn render_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let handle_hover = cx.theme().border;
        div()
            .id("side-panel-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(px(5.0))
            .cursor_col_resize()
            .hover(move |this| this.bg(handle_hover))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.start_side_panel_resize(ev.position.x.as_f32(), cx);
                    cx.stop_propagation();
                }),
            )
    }

    /// The title and hint shown when nothing is selected. They describe the
    /// current mode: Select's wording is wrong while a drawing mode is active.
    fn selection_empty_text(&self) -> (SharedString, SharedString) {
        if self.mode() == crate::EditMode::Select {
            (
                tr!("panel.selection.nothing"),
                tr!("panel.selection.nothing_hint"),
            )
        } else {
            let steps = crate::status_bar::mode_hint(
                self.mode(),
                self.mode_progress(),
                false,
                self.building_reference().is_some(),
            );
            (
                tr!("panel.selection.mode_title", mode = self.mode().name()),
                format!("{steps}\n{}", tr!("panel.selection.mode_exit")).into(),
            )
        }
    }

    /// The relations the single selected feature belongs to, one entry per
    /// membership. Empty unless exactly one feature is selected and a
    /// relation has it as a member.
    pub(crate) fn selected_memberships(&self) -> Vec<Membership> {
        use osm_gpui::osm::MemberType;
        use osm_gpui::selection::FeatureKind;

        let [feature] = self.selected.as_slice() else {
            return Vec::new();
        };
        let Some(editable) = self
            .layer_manager
            .find_layer(feature.layer_id)
            .and_then(|layer| layer.as_editable())
        else {
            return Vec::new();
        };
        let (member_type, relation_ids) = match feature.kind {
            FeatureKind::Node => (
                MemberType::Node,
                editable.relations_containing_node(osm_gpui::ids::NodeId(feature.id)),
            ),
            FeatureKind::Way => (
                MemberType::Way,
                editable.relations_containing_way(osm_gpui::ids::WayId(feature.id)),
            ),
            // The Relations section lists what the selected node or way
            // belongs to; a relation's own contents are in its Members section.
            FeatureKind::Relation => return Vec::new(),
        };
        let mut memberships = Vec::new();
        for relation_id in relation_ids {
            let Some(relation) = editable.relation(relation_id) else {
                continue;
            };
            let name = osm_gpui::relations::display_name(&relation);
            for (index, member) in relation.members.iter().enumerate() {
                if member.member_type == member_type && member.reference == feature.id {
                    memberships.push(Membership {
                        relation_id,
                        name: name.clone(),
                        role: member.role.clone(),
                        index,
                    });
                }
            }
        }
        memberships
    }

    /// How many members the Members list renders before "Show all": a route
    /// can have hundreds, and every row is several elements.
    const MEMBERS_INITIAL_ROWS: usize = 100;

    /// The Members accordion section for a single selected relation, with
    /// its member count (for the title): the ordered member list, each with
    /// a name that selects it, an editable role, and move/remove buttons.
    /// `None` unless exactly one relation is selected.
    fn render_members_section(
        &self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<(usize, gpui::AnyElement)> {
        use gpui_component::Disableable as _;
        use osm_gpui::selection::FeatureKind;

        let [feature] = self.selected.as_slice() else {
            return None;
        };
        if feature.kind != FeatureKind::Relation {
            return None;
        }
        let layer_id = feature.layer_id;
        let editable = self.layer_manager.find_layer(layer_id)?.as_editable()?;
        let relation = editable.relation(osm_gpui::ids::RelationId(feature.id))?;
        let total = relation.members.len();
        // How members get in: from the feature's side, not from here.
        // Body size, like the rows it sits under.
        fn add_hint(cx: &gpui::App) -> gpui::Div {
            hint(tr!("panel.members.add_hint"), cx)
                .pt(px(EDITOR_GAP))
                .text_size(body_text_size())
        }
        if total == 0 {
            return Some((
                0,
                div()
                    .flex()
                    .flex_col()
                    .child(empty_state(tr!("panel.members.empty"), cx))
                    .child(add_hint(cx))
                    .into_any_element(),
            ));
        }
        let shown = if self.tag_edit.members_show_all {
            total
        } else {
            total.min(Self::MEMBERS_INITIAL_ROWS)
        };

        let sort_relation_id = relation.id;
        let has_missing = self.missing_member_count(layer_id, relation.id) > 0;
        let sort_row = div().flex().flex_row().child(flush_left(
            Button::new("members-sort")
                .label(tr!("panel.members.sort"))
                .tooltip(tr!("panel.members.sort_hint"))
                .ghost()
                .small()
                .disabled(total < 2)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sort_relation_members(layer_id, sort_relation_id);
                    cx.notify();
                })),
        ));

        let rows = relation
            .members
            .iter()
            .enumerate()
            .take(shown)
            .map(|(i, member)| {
                self.render_member_row(
                    i,
                    member,
                    MemberRowContext {
                        layer_id,
                        relation_id: relation.id,
                        editable,
                        total,
                        has_missing,
                    },
                    window,
                    cx,
                )
            });

        let mut column = div().flex().flex_col().gap(px(EDITOR_GAP)).child(sort_row);
        column = column.child(
            div()
                .id("members-list")
                .flex()
                .flex_col()
                .max_h(px(360.))
                .overflow_y_scroll()
                .children(rows),
        );
        if shown < total {
            column = column.child(
                div().flex().flex_row().child(flush_left(
                    Button::new("members-show-all")
                        .label(tr!("panel.members.show_all", count = total))
                        .ghost()
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.tag_edit.members_show_all = true;
                            cx.notify();
                        })),
                )),
            );
        }
        column = column.child(add_hint(cx));
        Some((total, column.into_any_element()))
    }

    /// One row of the Members list: type letter, a name that selects the
    /// member, move/remove buttons, and the editable role underneath.
    fn render_member_row(
        &self,
        i: usize,
        member: &osm_gpui::osm::OsmMember,
        ctx: MemberRowContext<'_>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use crate::MemberRef;
        use gpui_component::Disableable as _;
        use osm_gpui::osm::MemberType;
        use osm_gpui::selection::{FeatureKind, FeatureRef};

        let MemberRowContext {
            layer_id,
            relation_id: sort_relation_id,
            editable,
            total,
            has_missing,
        } = ctx;
        let muted = cx.theme().muted_foreground;
        let member_ref = MemberRef {
            layer_id,
            relation_id: sort_relation_id,
            index: i,
        };
        let (kind, loaded) = match member.member_type {
            MemberType::Node => (
                FeatureKind::Node,
                editable
                    .node_lat_lon(osm_gpui::ids::NodeId(member.reference))
                    .is_some(),
            ),
            MemberType::Way => (
                FeatureKind::Way,
                editable
                    .way_node_ids(osm_gpui::ids::WayId(member.reference))
                    .is_some(),
            ),
            MemberType::Relation => (
                FeatureKind::Relation,
                editable
                    .relation(osm_gpui::ids::RelationId(member.reference))
                    .is_some(),
            ),
        };
        let target = FeatureRef {
            layer_id,
            kind,
            id: member.reference,
        };
        let described = loaded
            .then(|| self.describe_selected_feature(&target))
            .flatten()
            .map(|(name, _)| name);
        // The preset name may be cut short, but the id never is, so
        // rows of one kind stay distinguishable at the narrowest
        // panel width.
        let (title, ident) = osm_gpui::relations::member_label_parts(
            member.member_type,
            member.reference,
            loaded,
            described.as_deref(),
        );
        let label = div()
            .flex()
            .flex_row()
            .min_w(px(0.))
            .overflow_hidden()
            .when_some(title, |this, title| {
                this.child(
                    div()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(title),
                )
                .child(div().flex_shrink_0().whitespace_nowrap().child(" · "))
            })
            .child(div().flex_shrink_0().whitespace_nowrap().child(ident));
        let letter: String = osm_gpui::relations::kind_label(member.member_type)
            .chars()
            .take(1)
            .collect();

        let name = div()
            .id(("member-name", i))
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .child(label);
        let name = if loaded {
            let hover_bg = cx.theme().list_hover;
            name.cursor_pointer()
                .rounded_sm()
                .hover(move |this| this.bg(hover_bg))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                        this.set_selection(vec![target]);
                        cx.notify();
                    }),
                )
        } else {
            name.italic().text_color(muted)
        };

        let button = |id: &'static str, icon: IconName, tip: SharedString| {
            Button::new((id, i))
                .icon(icon)
                .ghost()
                .xsmall()
                .tooltip(tip)
        };
        // Quiet until the row is hovered or one of its buttons has
        // focus (still laid out and clickable, so nothing shifts). This
        // container's handle is not a tab stop; it only lets
        // `contains_focused` see focus inside the row. (gpui's
        // `in_focus` style means the opposite.)
        let group_name = SharedString::from(format!("member-row-{i}"));
        let controls_focus = {
            let mut handles = self.tag_edit.member_controls_focus.borrow_mut();
            while handles.len() <= i {
                handles.push(cx.focus_handle());
            }
            handles[i].clone()
        };
        let focus_in_row = controls_focus.contains_focused(window, cx);
        let controls = div()
            .id(("member-controls", i))
            .track_focus(&controls_focus)
            .flex()
            .flex_row()
            .flex_shrink_0()
            .opacity(if focus_in_row { 1. } else { 0. })
            .group_hover(group_name.clone(), |s| s.opacity(1.))
            .child(
                button("member-up", IconName::ArrowUp, tr!("panel.members.move_up"))
                    .disabled(i == 0)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.move_relation_member(member_ref, -1);
                        cx.notify();
                    })),
            )
            .child(
                button(
                    "member-down",
                    IconName::ArrowDown,
                    tr!("panel.members.move_down"),
                )
                .disabled(i + 1 == total)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.move_relation_member(member_ref, 1);
                    cx.notify();
                })),
            )
            .child(
                button(
                    "member-remove",
                    IconName::Close,
                    tr!("panel.members.remove"),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.remove_relation_member(member_ref);
                    cx.notify();
                })),
            );

        let role = member.role.clone();
        let role_line = match self
            .tag_edit
            .role_edit
            .as_ref()
            .filter(|e| e.member == member_ref)
        {
            Some(edit) => {
                let sizing = if role.is_empty() {
                    tr!("panel.members.role")
                } else {
                    SharedString::from(role.clone())
                };
                self.inline_input_cell(&edit.input, sizing, Self::cancel_role_edit, false, cx)
                    .into_any_element()
            }
            None => {
                let text = if role.is_empty() {
                    div().italic().child(tr!("panel.relations.no_role"))
                } else {
                    div().child(role.clone())
                };
                text.id(("member-role", i))
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .cursor_text()
                    .text_color(muted)
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                            this.tag_edit.pending_role_edit_open = Some((member_ref, role.clone()));
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            }
        };

        div()
            .id(("member-row", i))
            .group(group_name)
            .context_menu(move |menu, _, _| {
                download_missing_menu(menu, layer_id, sort_relation_id, has_missing)
            })
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(PANEL_ROW_HEIGHT))
                    .px_2()
                    .child(
                        div()
                            .w(px(14.))
                            .flex_shrink_0()
                            .text_color(muted)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(letter),
                    )
                    .child(name)
                    .child(controls),
            )
            // The role sits under the name, indented past the
            // type letter, so a narrow panel has room for both.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .h(px(PANEL_ROW_HEIGHT))
                    .pl(px(26.))
                    .pr_2()
                    .child(role_line),
            )
            .into_any_element()
    }

    /// The Relations accordion section: one read-only row per relation the
    /// selected feature is a member of, with its role. `None` (no section at
    /// all) when there is nothing to list.
    fn render_relations_section(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        use gpui_component::Disableable as _;

        let memberships = self.selected_memberships();
        let actions = self.relation_membership_actions();
        if memberships.is_empty() && actions.is_empty() {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        let layer_id = self.selected[0].layer_id;
        // Add to Relation… and New Relation, run exactly as from the Tools
        // menu; greyed out while an upload freezes the layers (a locked
        // layer asks for confirmation when clicked, as any edit does).
        let edits_blocked = osm_gpui::transfer::blocks_edits(self.transfer.as_ref());
        let action_row = (!actions.is_empty()).then(|| {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_x_1()
                .pt(px(EDITOR_GAP))
                .children(actions.into_iter().enumerate().map(|(n, action)| {
                    let id = action.id;
                    let selector = format!("relation-action-{id}");
                    let button = Button::new(SharedString::from(selector.clone()))
                        .debug_selector(move || selector.clone())
                        .icon(IconName::Plus)
                        .label(action.label())
                        .ghost()
                        .small()
                        .disabled(edits_blocked)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_selection_action(id, cx);
                        }));
                    // Only the first button starts a line at the rows' edge.
                    if n == 0 {
                        flush_left(button)
                    } else {
                        button
                    }
                }))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .children(memberships.into_iter().enumerate().map(
                    |(
                        i,
                        Membership {
                            relation_id,
                            name,
                            role,
                            index,
                        },
                    )| {
                        let member_ref = crate::MemberRef {
                            layer_id,
                            relation_id,
                            index,
                        };
                        let role_text = if role.is_empty() {
                            div().italic().child(tr!("panel.relations.no_role"))
                        } else {
                            div().child(role)
                        };
                        let missing = self.missing_member_count(layer_id, relation_id).min(1);
                        // Clicking the row selects the relation.
                        interactive_row(("relation-row", i), false, cx)
                            .gap_2()
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                                    this.select_relation(layer_id, relation_id);
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(name),
                            )
                            .child(role_text.flex_shrink_0().text_color(muted))
                            // Takes this feature out of that relation. (A
                            // Button swallows the mouse-down, so it doesn't
                            // also select the relation.)
                            .child(
                                Button::new(("relation-remove", i))
                                    .icon(IconName::Close)
                                    .ghost()
                                    .xsmall()
                                    .tooltip(tr!("panel.relations.remove"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_relation_member(member_ref);
                                        cx.notify();
                                    })),
                            )
                            .context_menu(move |menu, _, _| {
                                download_missing_menu(menu, layer_id, relation_id, missing > 0)
                            })
                    },
                ))
                .children(action_row)
                .into_any_element(),
        )
    }

    /// The membership actions the Relations section offers for the
    /// selection (Add to Relation… and New Relation, whichever apply), the
    /// way the Tools menu would. Only for a single selected node or way,
    /// the features the section describes.
    pub(crate) fn relation_membership_actions(
        &self,
    ) -> Vec<&'static crate::selection_actions::SelectionAction> {
        use osm_gpui::selection::FeatureKind;

        let [feature] = self.selected.as_slice() else {
            return Vec::new();
        };
        if feature.kind == FeatureKind::Relation {
            return Vec::new();
        }
        let env = crate::selection_actions::ActionEnv {
            selection: &self.selected,
            active_layer: self.active_layer,
            layers: &self.layer_manager,
            clipboards: &self.clipboards,
            todo: &self.todo.list,
        };
        ["add_to_relation", "new_relation"]
            .into_iter()
            .filter_map(crate::selection_actions::find)
            .filter(|action| (action.is_applicable)(&env))
            .collect()
    }

    /// The History accordion section: a passive list of every undoable
    /// action in order. The most recently applied action (the stack's
    /// current position) is highlighted; anything after it is available to
    /// redo but not currently applied, and renders dimmed.
    fn render_history_section(&self, max_height: f32, cx: &mut Context<Self>) -> gpui::AnyElement {
        // Collapsed: the rows are not drawn, so they are not built either.
        if !self.side_panel_open.is_open(SidePanelSection::History) {
            return div().into_any_element();
        }
        if self.undo_stack.actions.is_empty() {
            return empty_state(tr!("panel.history.empty"), cx).into_any_element();
        }

        let cursor = self.undo_stack.cursor;
        div()
            .id("history-list")
            .flex()
            .flex_col()
            // A long history scrolls here rather than pushing everything
            // else off screen.
            .max_h(px(max_height))
            .overflow_y_scroll()
            .children(
                self.undo_stack
                    .actions
                    .iter()
                    .enumerate()
                    .map(|(i, action)| {
                        let is_current = i + 1 == cursor;
                        let is_future = i >= cursor;
                        // Long descriptions wrap onto a second line instead
                        // of running off the panel.
                        let mut row = panel_row(("history-row", i))
                            .h_auto()
                            .min_h(px(PANEL_ROW_HEIGHT))
                            .py_0p5()
                            .child(div().flex_1().min_w(px(0.)).child(action.description()));
                        if is_current {
                            row = row.bg(cx.theme().list_active);
                        } else if is_future {
                            row = row.text_color(cx.theme().muted_foreground).italic();
                        }
                        row
                    }),
            )
            .into_any_element()
    }

    /// The collapsible title strip of the selection zone: the same tinted
    /// full-width bar (chevron + title) as the Layers and History headers.
    fn zone_strip(
        &self,
        title: impl Into<SharedString>,
        open: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let section = SidePanelSection::Selection;
        section_header(("section-header", section as usize), title, open, true, cx)
            .flex_shrink_0()
            .on_click(cx.listener(move |this, _ev, _window, cx| {
                this.side_panel_open.toggle(section);
                cx.notify();
            }))
    }

    /// A single collapsible section: a clickable header (chevron + title) that
    /// toggles `section` in `side_panel_open`, with its content rendered below
    /// when open. Sizes to content so sections stack instead of splitting the
    /// height.
    fn collapsible_section(
        &self,
        title: impl Into<gpui::SharedString>,
        section: SidePanelSection,
        open: bool,
        content: gpui::AnyElement,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.collapsible_section_with(title, section, open, None, content, cx)
    }

    /// `collapsible_section` with `trailing` (if any) in the header after the
    /// title; it should take the rest of the header's width (`flex_1`).
    pub(crate) fn collapsible_section_with(
        &self,
        title: impl Into<gpui::SharedString>,
        section: SidePanelSection,
        open: bool,
        trailing: Option<gpui::AnyElement>,
        content: gpui::AnyElement,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        // Zone headers are full-width tinted strips (see `zone_strip`);
        // sections inside the selection zone get a plain header and hairline.
        let document_level = section.is_document_level();
        let header = section_header(
            ("section-header", section as usize),
            title,
            open,
            document_level,
            cx,
        )
        .children(trailing)
        .on_click(cx.listener(move |this, _ev, _window, cx| {
            this.side_panel_open.toggle(section);
            cx.notify();
        }));

        let border = cx.theme().border;
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            // Selection-level sections are divided by a hairline.
            .when(!document_level, |this| {
                this.border_t_1().border_color(border)
            })
            .child(header)
            .when(open, |this| {
                // The zones' rows carry their own inset; the selection
                // sections share one (12px) so Fields, Tags, Relations and
                // Members line up.
                this.child(
                    div()
                        // Validation may shrink in a short window: its body
                        // gives up height too, and its list scrolls.
                        .when(
                            matches!(
                                section,
                                SidePanelSection::Validation | SidePanelSection::Todo
                            ),
                            |this| this.flex().flex_col().flex_shrink(1.).min_h(px(0.)),
                        )
                        // Layers and Validation rows carry their own px_2, so
                        // their highlight and group bands can run the full
                        // width of the panel.
                        .when(
                            document_level
                                && !matches!(
                                    section,
                                    SidePanelSection::Layers | SidePanelSection::Validation
                                ),
                            |this| this.px_2(),
                        )
                        // The junction diagram runs edge to edge; its text
                        // rows carry the usual inset themselves.
                        .when(
                            !document_level
                                && !matches!(
                                    section,
                                    SidePanelSection::Junction | SidePanelSection::Lanes
                                ),
                            |this| this.px_3(),
                        )
                        .pt_0p5()
                        .pb_2()
                        .child(content),
                )
            })
    }

    /// Resolve the friendly `(name, icon_svg_path)` for a selected feature,
    /// or `None` if it can't be found (e.g. deleted since selection).
    /// `icon_svg_path` is `None` when the preset has no vendored icon.
    pub(crate) fn describe_selected_feature(
        &self,
        feat: &osm_gpui::selection::FeatureRef,
    ) -> Option<(String, Option<SharedString>)> {
        let layer = self.layer_manager.find_layer(feat.layer_id)?;
        let editable = layer.as_editable()?;
        let tags = editable.feature_tags(feat)?;
        let geometry = editable.feature_geometry(feat, osm_gpui::presets::area_keys())?;
        let (name, icon_name) =
            osm_gpui::catalogue::Catalogue::bundled().describe(&tags, geometry, feat.kind);
        let icon_path = osm_gpui::presets::icon_path_or_fallback(icon_name.as_deref(), geometry);
        Some((name, icon_path))
    }

    /// The anchor of the panel when exactly one feature is selected: its
    /// preset icon and name in large type, with its kind and id as secondary
    /// text. An empty element otherwise.
    fn render_selection_header(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        use osm_gpui::selection::FeatureKind;

        let [feat] = self.selected.as_slice() else {
            return div().into_any_element();
        };
        let kind_label = match feat.kind {
            FeatureKind::Node => tr!("panel.selection.node"),
            FeatureKind::Way => tr!("panel.selection.way"),
            FeatureKind::Relation => tr!("panel.selection.relation"),
        };
        let described = self.describe_selected_feature(feat);
        // The feature's own name (if it has one) leads; the preset name moves
        // down beside the kind and id.
        let own_name = self
            .layer_manager
            .find_layer(feat.layer_id)
            .and_then(|layer| layer.as_editable())
            .and_then(|editable| editable.feature_tags(feat))
            .and_then(|tags| {
                tags.get("name")
                    .filter(|v| !v.trim().is_empty())
                    .map(str::to_string)
            });
        let plain = tr!("panel.selection.row", kind = kind_label, id = feat.id);
        let (title, detail, icon_path) = match (described, own_name) {
            (Some((preset, path)), Some(name)) => (
                name,
                tr!(
                    "panel.selection.row_named",
                    name = preset,
                    kind = kind_label,
                    id = feat.id
                ),
                path,
            ),
            (Some((preset, path)), None) => (preset, plain, path),
            (None, Some(name)) => (name, plain, None),
            (None, None) => (plain.to_string(), SharedString::default(), None),
        };
        let muted = cx.theme().muted_foreground;
        let body = osm_gpui::ui::style::current_text_scale().body;
        // Who last edited it, once its server history has been fetched (the
        // download itself does not keep that).
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let last_edit = self.last_edit_for(feat).map(|edit| {
            osm_gpui::ui::object_history_view::last_edit_line(&edit, &self.web_base(), now, cx)
        });
        // Object History is in Edit > Show Object History and the feature's
        // context menu; the header only offers changing the feature type.
        // The whole icon-and-name row is that control (a pencil button alone
        // was easy to miss), marked as a chooser by up/down chevrons.
        let change_type = header_change_type_control(
            self.selected.len(),
            osm_gpui::transfer::blocks_edits(self.transfer.as_ref()),
        );
        let enabled = change_type == Some(true);
        let hover_bg = cx.theme().list_hover;
        let tooltip_text = tr!("panel.fields.change_type");

        let preset_row = div()
            .id("selection-header-preset")
            .debug_selector(|| "selection-header-preset".into())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            // The last-edit line follows right below: no gap to it.
            .when(last_edit.is_some(), |row| row.pb_0())
            .rounded_md()
            // The icon slot is always reserved (empty when even the geometry
            // fallback is missing) so the title never shifts between features.
            .child(
                div()
                    .size(px(24.0))
                    .flex_shrink_0()
                    .children(icon_path.map(|path| {
                        osm_gpui::presets::icon_element(
                            path,
                            24.0,
                            cx.theme().foreground,
                            cx.theme().is_dark(),
                        )
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(body + px(3.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(hint(detail, cx)),
            )
            .when_some(change_type, |row, enabled| {
                row.child(
                    Icon::new(IconName::ChevronsUpDown)
                        .small()
                        .flex_shrink_0()
                        .text_color(muted)
                        .when(!enabled, |icon| icon.opacity(0.5)),
                )
            })
            .when(enabled, |row| {
                row.cursor_pointer()
                    .hover(move |this| this.bg(hover_bg))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tooltip_text.clone())
                            // The binding lives in the map viewer's key
                            // context; naming it finds the shortcut whatever
                            // has focus.
                            .action(
                                &crate::ChangeFeatureType,
                                Some(crate::MAP_VIEWER_KEY_CONTEXT),
                            )
                            .build(window, cx)
                    })
                    .on_click(cx.listener(|_this, _, window, cx| {
                        window.dispatch_action(Box::new(crate::ChangeFeatureType), cx);
                    }))
            });

        div()
            .flex()
            .flex_col()
            .px_1()
            .py_1()
            .child(preset_row)
            // The last-edit line holds links of its own, so it sits below the
            // clickable row, lined up with the title (row padding, icon, gap).
            .children(last_edit.map(|line| div().pl(px(40.0)).pr_2().pb_1().child(line)))
            .into_any_element()
    }

    /// The Selection accordion section for a multi-selection: a scrollable
    /// list of the selected features (max ~10 rows visible, then scrolls).
    /// Clicking a row narrows the selection to just that feature.
    fn render_selection_section(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        use gpui_component::Disableable as _;
        use osm_gpui::selection::FeatureKind;

        if self.selected.is_empty() {
            return div().into_any_element();
        }

        let visible_rows = self.selected.len().min(Self::SELECTION_MAX_VISIBLE_ROWS);
        let list_height = px(visible_rows as f32 * PANEL_ROW_HEIGHT);
        let hidden = self.selected.len().saturating_sub(Self::SELECTION_LIST_CAP);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let last_edit_summary = osm_gpui::ui::object_history_view::last_edit_summary;

        // A single feature's header changes its type; this does it for
        // several at once.
        let change_type = (self.selected.len() > 1).then(|| {
            div().px_2().pb_1().child(
                Button::new("selection-change-type")
                    .debug_selector(|| "selection-change-type".into())
                    .outline()
                    .xsmall()
                    .w_full()
                    .label(tr!("panel.fields.change_type"))
                    .disabled(osm_gpui::transfer::blocks_edits(self.transfer.as_ref()))
                    .on_click(cx.listener(|_this, _, window, cx| {
                        window.dispatch_action(Box::new(crate::ChangeFeatureType), cx);
                    })),
            )
        });

        let list = div()
            .id("selection-list")
            .flex()
            .flex_col()
            .h(list_height)
            .overflow_y_scroll()
            .when(hidden > 0, |list| {
                list.child(
                    div()
                        .px_2()
                        .h(px(PANEL_ROW_HEIGHT))
                        .flex_shrink_0()
                        .text_color(cx.theme().muted_foreground)
                        .child(tr_count!(
                            "panel.selection.more",
                            hidden,
                            shown = Self::SELECTION_LIST_CAP
                        )),
                )
            })
            .children(
                self.selected
                    .iter()
                    .take(Self::SELECTION_LIST_CAP)
                    .enumerate()
                    .map(|(i, feat)| {
                        let kind_label = match feat.kind {
                            FeatureKind::Node => tr!("panel.selection.node"),
                            FeatureKind::Way => tr!("panel.selection.way"),
                            FeatureKind::Relation => tr!("panel.selection.relation"),
                        };
                        let row_feat = *feat;
                        let described = self.describe_selected_feature(feat);
                        // Same rule as the single-selection header: the
                        // feature's name (then ref, then preset) leads, with
                        // "<preset> · <kind> <id>" as muted detail.
                        let own_name = self
                            .layer_manager
                            .find_layer(feat.layer_id)
                            .and_then(|layer| layer.as_editable())
                            .and_then(|editable| editable.feature_tags(feat))
                            .and_then(|tags| {
                                ["name", "ref"].iter().find_map(|key| {
                                    tags.get(key)
                                        .filter(|v| !v.trim().is_empty())
                                        .map(str::to_string)
                                })
                            });
                        let plain = tr!("panel.selection.row", kind = kind_label, id = feat.id);
                        let (row_title, row_detail, icon_path) = match (described, own_name) {
                            (Some((preset, path)), Some(name)) => (
                                name,
                                tr!(
                                    "panel.selection.row_named",
                                    name = preset,
                                    kind = kind_label,
                                    id = feat.id
                                ),
                                path,
                            ),
                            (Some((preset, path)), None) => (preset, plain, path),
                            (None, Some(name)) => (name, plain, None),
                            (None, None) => (plain.to_string(), SharedString::default(), None),
                        };

                        let mut row = interactive_row(("selection-row", i), false, cx)
                            .text_color(cx.theme().foreground);

                        // Reserve the icon slot even without an icon so the row
                        // text lines up across rows.
                        row = row.child(div().size(px(14.0)).flex_shrink_0().children(
                            icon_path.map(|path| {
                                osm_gpui::presets::icon_element(
                                    path,
                                    14.0,
                                    cx.theme().foreground,
                                    cx.theme().is_dark(),
                                )
                            }),
                        ));

                        let muted = cx.theme().muted_foreground;
                        let last_edit = self
                            .last_edit_for(feat)
                            .map(|edit| last_edit_summary(&edit, now));
                        // (a row is one line: user and age, cut to fit)
                        row.child(
                            div()
                                .flex_shrink_0()
                                .max_w_2_3()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(row_title),
                        )
                        .when(!row_detail.is_empty(), |row| {
                            row.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(muted)
                                    .child(row_detail),
                            )
                        })
                        .children(last_edit.map(|summary| {
                            div()
                                .flex_shrink_0()
                                .max_w(px(190.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(muted)
                                .child(summary)
                        }))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                                this.selected = vec![row_feat];
                                this.fields_panel.fields_text_inputs.clear();
                                this.fields_panel.fields_text_subscribed.clear();
                                this.fields_panel.fields_open_combo = None;
                                this.fields_panel.fields_promoted_more_fields.clear();
                                cx.notify();
                            }),
                        )
                    }),
            );

        div()
            .flex()
            .flex_col()
            .children(change_type)
            .child(list)
            .into_any_element()
    }

    /// The Layers accordion section: one row per layer, with an eye toggle
    /// and, for OSM layers, click-to-activate on the rest of the row. The
    /// active layer (the one edits go into) carries the "editing" badge. A
    /// context menu adds reordering and delete.
    ///
    /// Both click targets are plain `on_mouse_down` listeners rather than
    /// `Button`/`Checkbox::on_click`: `.context_menu(...)` adds a hitbox layer
    /// through which gpui's down/up click detection proved fragile (first
    /// click ignored, menu dismissing itself on mouse move).
    fn render_layers_section(
        &self,
        layer_info: &[LayerRowInfo],
        max_height: f32,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let total = layer_info.len();
        if total == 0 {
            return empty_state(tr!("panel.layers.empty"), cx).into_any_element();
        }

        div()
            .id("layers-list")
            .flex()
            .flex_col()
            .gap_1()
            // Many layers scroll here rather than crowding out the selection.
            .max_h(px(max_height))
            .overflow_y_scroll()
            .children(
                layer_info
                    .iter()
                    .map(|row| {
                        let layer_row = self.render_layer_row(row, total, window, cx);
                        // An OSM layer's Map Features open right under its row.
                        let (layer_id, is_osm) = (row.1, row.5);
                        if is_osm && self.layer_filters_open.contains(&layer_id) {
                            div()
                                .flex()
                                .flex_col()
                                .flex_shrink_0()
                                .child(layer_row)
                                .child(self.render_feature_filters_section(layer_id, cx))
                                .into_any_element()
                        } else {
                            layer_row
                        }
                    })
                    .collect::<Vec<_>>(),
            )
            .into_any_element()
    }

    /// One row of the Layers list: visibility eye, name, badges, and the
    /// actions menu (also on right-click).
    fn render_layer_row(
        &self,
        (index, layer_id, name, is_visible, is_unsaved, is_osm, imagery_offset): &LayerRowInfo,
        total: usize,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let index = *index;
        let layer_id = *layer_id;
        let is_imagery = imagery_offset.is_some();
        // Imagery drawn shifted says so, so nobody traces
        // on moved imagery without knowing.
        let shifted = imagery_offset.filter(|o| !o.is_zero());
        let is_osm = *is_osm;
        let is_active = self.active_layer == Some(layer_id);
        let is_visible = *is_visible;

        let eye = div()
            .id(("layer-eye", index))
            .flex_shrink_0()
            .cursor_pointer()
            .child(
                Icon::new(if is_visible {
                    IconName::Eye
                } else {
                    IconName::EyeOff
                })
                .small()
                .text_color(if is_visible { foreground } else { muted }),
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                    this.toggle_layer_visibility(layer_id);
                    // Don't also activate the layer.
                    cx.stop_propagation();
                    cx.notify();
                }),
            );

        let name_label = div()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(if is_visible { foreground } else { muted })
            .when(is_active, |this| {
                this.font_weight(gpui::FontWeight::SEMIBOLD)
            })
            .child(name.clone());

        // The dot after the name marks changes that File > Save would write.
        let unsaved_dot = (*is_unsaved).then(|| {
            div()
                .id(("layer-unsaved", index))
                .flex_shrink_0()
                .text_color(if is_visible { foreground } else { muted })
                .child("\u{2022}")
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new(tr!("panel.layers.unsaved_tip"))
                        .build(window, cx)
                })
        });

        // Only OSM layers can be activated, so only
        // their rows look and act clickable.
        let row = if is_osm {
            interactive_row(("layer-row", index), is_active, cx).on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                    this.set_active_layer(layer_id);
                    cx.notify();
                }),
            )
        } else {
            panel_row(("layer-row", index))
        };

        // GPX / GeoJSON layers carry their format as a tag.
        let format_tag = self
            .layer_manager
            .layers()
            .get(index)
            .and_then(|l| l.as_reference())
            .map(|l| l.format().tag());
        let is_photo = self
            .layer_manager
            .layers()
            .get(index)
            .is_some_and(|l| l.kind() == osm_gpui::layers::LayerKind::ImageOverlay);
        let trace_style = self
            .layer_manager
            .layers()
            .get(index)
            .and_then(|l| crate::gps_traces_ui::trace_style_of(l.as_ref()));

        let protection = self
            .layer_manager
            .layers()
            .get(index)
            .and_then(|l| l.as_osm())
            .map(|o| o.protection().clone())
            .filter(|p| p.is_any());
        let protected = protection.is_some();
        let protection_badge = protection
            .as_ref()
            .and_then(crate::layer_protection_ui::badge_text);

        // By kind, not `extent()`: that walks the layer's data, every frame.
        let zoomable = self.layer_manager.layers().get(index).is_some_and(|l| {
            use osm_gpui::layers::LayerKind;
            matches!(
                l.kind(),
                LayerKind::Osm
                    | LayerKind::Notes
                    | LayerKind::Reference
                    | LayerKind::VectorTile
                    | LayerKind::ImageOverlay
            )
        });

        // One menu for both right-click and the "⋯" button.
        let menu_builder = std::rc::Rc::new(
            move |menu: gpui_component::menu::PopupMenu,
                  window: &mut gpui::Window,
                  cx: &mut Context<gpui_component::menu::PopupMenu>| {
                layer_row_menu(
                    menu,
                    window,
                    cx,
                    LayerMenuInfo {
                        index,
                        total,
                        is_osm,
                        is_active,
                        is_visible,
                        is_imagery,
                        is_photo,
                        protected,
                        shifted: shifted.is_some(),
                        trace_style,
                        zoomable,
                    },
                )
            },
        );
        let button_menu = menu_builder.clone();

        // Quiet until the row is hovered or the button has
        // focus (still laid out, so nothing shifts).
        let group_name = SharedString::from(format!("layer-row-{index}"));
        let more_focus = {
            let mut handles = self.tag_edit.layer_row_more_focus.borrow_mut();
            while handles.len() <= index {
                handles.push(cx.focus_handle());
            }
            handles[index].clone()
        };
        let more_focused = more_focus.contains_focused(window, cx);
        let more = div()
            .id(("layer-more-wrap", index))
            .track_focus(&more_focus)
            .flex_shrink_0()
            .opacity(if more_focused { 1. } else { 0. })
            .group_hover(group_name.clone(), |s| s.opacity(1.))
            // Don't also activate the layer.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new(("layer-more", index))
                    .icon(IconName::Ellipsis)
                    .ghost()
                    .xsmall()
                    .tooltip(tr!("panel.layers.more_actions"))
                    .dropdown_menu(move |menu, window, cx| button_menu(menu, window, cx)),
            );

        // An OSM layer's Map Features (its feature filters) fold out under
        // its row; collapsed, the toggle says what is hidden.
        let filters_open = is_osm && self.layer_filters_open.contains(&layer_id);
        let filters_toggle = is_osm.then(|| {
            let note = (!filters_open)
                .then(|| self.feature_filters_summary(layer_id))
                .flatten();
            div()
                .id(("layer-filters", index))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .cursor_pointer()
                .children(note.map(|text| {
                    div()
                        .max_w(px(120.))
                        .truncate()
                        .text_size(muted_text_size())
                        .text_color(cx.theme().warning)
                        .child(text)
                }))
                .child(
                    Icon::new(if filters_open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .xsmall()
                    .text_color(muted),
                )
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new(tr!("panel.features.title"))
                        .build(window, cx)
                })
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                        if !this.layer_filters_open.remove(&layer_id) {
                            this.layer_filters_open.insert(layer_id);
                        }
                        // Don't also activate the layer.
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
        });

        // Full-width rows: square corners, like the zone strips.
        row.rounded_none()
            .group(group_name)
            .gap_2()
            .child(eye)
            .child(name_label)
            .children(unsaved_dot)
            .children(protection_badge.map(|text| {
                div()
                    .id(("layer-protection-tag", index))
                    .flex_shrink_0()
                    .px_1()
                    .rounded_sm()
                    .text_size(muted_text_size())
                    .bg(cx.theme().warning.opacity(0.35))
                    .text_color(cx.theme().foreground)
                    .child(text)
            }))
            .children(format_tag.map(|tag| {
                div()
                    .id(("layer-format-tag", index))
                    .flex_shrink_0()
                    .px_1()
                    .rounded_sm()
                    .text_size(muted_text_size())
                    .bg(cx.theme().muted)
                    .text_color(muted)
                    .child(tag)
            }))
            .children(shifted.map(|offset| {
                div()
                    .id(("layer-offset-tag", index))
                    .flex_shrink_0()
                    .px_1()
                    .rounded_sm()
                    .text_size(muted_text_size())
                    .bg(cx.theme().warning.opacity(0.35))
                    .text_color(cx.theme().foreground)
                    .child(tr!(
                        "panel.layers.offset_tag",
                        east = osm_gpui::imagery_offset::format_metres(offset.east_m),
                        north = osm_gpui::imagery_offset::format_metres(offset.north_m)
                    ))
            }))
            .when(is_active, |this| {
                this.child(
                    hint(tr!("panel.layers.editing"), cx)
                        .id(("layer-editing", index))
                        .flex_shrink_0()
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new(tr!("panel.layers.editing_tip"))
                                .build(window, cx)
                        }),
                )
            })
            .children(filters_toggle)
            .child(more)
            .context_menu(move |menu, window, cx| menu_builder(menu, window, cx))
            .into_any_element()
    }

    /// One cell of the Tags table while it is being edited in place.
    ///
    /// So the cell doesn't change size when editing starts, `sizing_text` (the
    /// pre-edit text, or a placeholder for a new row) is laid out invisibly and
    /// the borderless input is overlaid on that box, shifted left by its
    /// built-in padding. A shadow ring (no layout space) marks it as editing.
    ///
    /// Escape abandons the edit; Enter and blur commit via `InputEvent`s (see
    /// `MapViewer::on_tag_input_event`).
    ///
    /// `target` says which input this is, for the autocomplete list that
    /// drops down from it (see `tag_suggest_ui`).
    fn tag_input_cell(
        &self,
        input: &gpui::Entity<gpui_component::input::InputState>,
        sizing_text: impl Into<SharedString>,
        target: osm_gpui::ui::tag_edit::TagEditField,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use gpui_component::input::{IndentInline, OutdentInline};

        // A single-line input lets Tab / Shift-Tab propagate; without these
        // handlers they would walk the panel's tab order (landing on the
        // row's delete button) instead of moving between key and value.
        let cell = self
            .inline_input_cell(input, sizing_text, Self::cancel_tag_inline_edit, true, cx)
            .on_action(cx.listener(move |this, _: &IndentInline, window, cx| {
                this.tag_input_tab(target, true, window, cx);
            }))
            .on_action(cx.listener(move |this, _: &OutdentInline, window, cx| {
                this.tag_input_tab(target, false, window, cx);
            }));
        self.with_tag_suggest(cell, target, cx)
    }

    /// `tag_input_cell` for any inline edit: `cancel` is what Escape does.
    fn inline_input_cell(
        &self,
        input: &gpui::Entity<gpui_component::input::InputState>,
        sizing_text: impl Into<SharedString>,
        cancel: fn(&mut Self, &mut gpui::Window, &mut Context<Self>),
        boxed: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use gpui_component::Size;

        // Inside an `editor_box` the input fills the box, up to its border.
        let box_inner = px(crate::fields_section::FIELD_CONTROL_HEIGHT - 2.0);

        // `Size::Size(s)` renders input text at `s * 0.875`; pick `s` so the
        // text matches the body size. The padding is the editor's own inset,
        // so the text does not move when a cell becomes an input.
        let body = osm_gpui::ui::style::current_text_scale().body;
        let input_padding = px(crate::fields_section::EDITOR_GAP);
        let ring = gpui::BoxShadow {
            color: cx.theme().ring,
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.5),
            // Inset, so the table cell's clipping can't cut the ring off.
            inset: true,
        };

        div()
            .relative()
            .flex_1()
            .min_w(px(0.))
            .when(boxed, |this| {
                this.h(box_inner).flex().flex_row().items_center()
            })
            .on_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        cancel(this, window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(div().invisible().child(sizing_text.into()))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(-input_padding)
                    .right(if boxed { -input_padding } else { px(0.) })
                    .rounded_sm()
                    .bg(cx.theme().background)
                    .shadow(vec![ring])
                    .child(
                        Input::new(input)
                            .with_size(Size::Size(body / 0.875))
                            .appearance(false)
                            .h_full()
                            .px(input_padding),
                    ),
            )
    }

    /// The Tags accordion section: tags aggregated across every selected
    /// feature. A key shows its value only if every selected feature has
    /// that exact same value (a feature missing the key counts as its own
    /// distinct state); otherwise it shows "<N values>".
    ///
    /// Tags are edited in place: clicking a key or a value turns that cell
    /// into a text input (Enter or clicking away commits, Escape abandons),
    /// the trailing "x" removes the tag immediately, and "Add tag" appends
    /// a row with empty key and value inputs.
    fn render_tags_section(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        use osm_gpui::ui::tag_edit::TagEditField;

        if self.selected.is_empty() {
            // Not shown at all when nothing is selected.
            return div().into_any_element();
        }

        if self.selected.len() > Self::TAGS_AGGREGATE_LIMIT {
            return div()
                .px_2()
                .py_1()
                .text_color(cx.theme().muted_foreground)
                .child(tr_count!(
                    "panel.tags.too_many",
                    self.selected.len(),
                    limit = Self::TAGS_AGGREGATE_LIMIT
                ))
                .into_any_element();
        }

        let per_feature: Vec<Tags> = self
            .selected
            .iter()
            .filter_map(|sel| {
                self.layer_manager
                    .find_layer(sel.layer_id)
                    .and_then(|layer| layer.as_editable())
                    .and_then(|editable| editable.feature_tags(sel))
            })
            .collect();

        let aggregated = osm_gpui::selection::aggregate_tags(&per_feature);
        let selection = self.selected.clone();

        // The row (by key) and cell being edited in place, if any; the add
        // row is handled separately below.
        let editing = self
            .tag_edit
            .tag_inline_edit
            .as_ref()
            .filter(|edit| !edit.ctx.is_add);
        let adding = self
            .tag_edit
            .tag_inline_edit
            .as_ref()
            .filter(|edit| edit.ctx.is_add);

        // The same grid as the Fields section: rows one control tall, the
        // key in the label column, one spacing unit everywhere.
        use crate::fields_section::{editor_box, EDITOR_GAP, FIELD_LABEL_SHARE};
        let gap = px(EDITOR_GAP);
        let tooltip_of = |text: &str| {
            let full = SharedString::from(text.to_string());
            move |window: &mut gpui::Window, cx: &mut gpui::App| {
                gpui_component::tooltip::Tooltip::new(full.clone()).build(window, cx)
            }
        };

        let mut list = div().flex().flex_col().gap(gap);

        if aggregated.is_empty() && adding.is_none() {
            list = list.child(empty_state(tr!("panel.tags.empty"), cx));
        } else {
            let mut rows = div().flex().flex_col().gap(gap);

            for (k, v) in aggregated.into_iter() {
                // `None` when the selection disagrees on the value.
                let single_value = match &v {
                    osm_gpui::selection::TagValue::Single(s) => Some(s.clone()),
                    osm_gpui::selection::TagValue::Multiple { .. } => None,
                };
                // Hover text for a mixed row: the distinct values present.
                let mut value_tooltip = None;
                let value_text = match v {
                    osm_gpui::selection::TagValue::Single(s) => s,
                    ref multiple @ osm_gpui::selection::TagValue::Multiple {
                        ref values,
                        missing,
                        total,
                    } => {
                        value_tooltip = Some(values.join(", "));
                        if values.len() == 1 && missing > 0 {
                            // One shared value, but not every feature has it.
                            tr_count!(
                                "panel.tags.set_on_some",
                                total,
                                set = total - missing,
                                total = total
                            )
                            .to_string()
                        } else {
                            tr_count!("panel.tags.multiple_values", multiple.distinct_states())
                                .to_string()
                        }
                    }
                };
                let editing_field = editing
                    .filter(|edit| edit.ctx.original_key == k)
                    .map(|edit| (edit.field, edit));

                // Clicking a cell asks for it to become an input.
                let open_edit = |select: TagEditField| {
                    let features = selection.clone();
                    let original_key = k.clone();
                    let original_value = value_text.clone();
                    move |this: &mut Self,
                          _ev: &MouseDownEvent,
                          _window: &mut gpui::Window,
                          cx: &mut Context<Self>| {
                        this.tag_edit.pending_tag_edit_open = Some(PendingTagEditOpen {
                            features: features.clone(),
                            original_key: original_key.clone(),
                            original_value: original_value.clone(),
                            select,
                            is_add: false,
                        });
                        cx.notify();
                    }
                };

                let key_element = match editing_field {
                    Some((TagEditField::Key, edit)) => self
                        .tag_input_cell(&edit.key, k.clone(), TagEditField::Key, cx)
                        .into_any_element(),
                    _ => div()
                        .id(SharedString::from(format!("tag-key-{k}")))
                        .flex_1()
                        .min_w(px(0.))
                        .cursor_text()
                        // One line: a key too long for its box is cut with an
                        // ellipsis (not wrapped mid-word) and shown whole in
                        // the tooltip.
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .tooltip(tooltip_of(&k))
                        .child(k.clone())
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(open_edit(TagEditField::Key)),
                        )
                        .context_menu({
                            let (k, v) = (k.clone(), single_value.clone());
                            move |menu, _, _| tag_context_menu(menu, &k, v.as_deref(), true)
                        })
                        .into_any_element(),
                };

                let value_cell = match editing_field {
                    Some((TagEditField::Value, edit)) => self
                        .tag_input_cell(&edit.value, value_text.clone(), TagEditField::Value, cx)
                        .into_any_element(),
                    _ => div()
                        .id(SharedString::from(format!("tag-value-{k}")))
                        .flex_1()
                        .min_w(px(0.))
                        .cursor_text()
                        // One line, like the key; the whole value is in the
                        // tooltip and in the input the cell turns into.
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .tooltip(tooltip_of(value_tooltip.as_deref().unwrap_or(&value_text)))
                        .child(value_text.clone())
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(open_edit(TagEditField::Value)),
                        )
                        .context_menu({
                            let (k, v) = (k.clone(), single_value.clone());
                            move |menu, _, _| tag_context_menu(menu, &k, v.as_deref(), false)
                        })
                        .into_any_element(),
                };

                let key_for_delete = k.clone();
                // The remove button sits inside the value's box, at its right
                // edge, so the box runs the full width like a field's
                // control. It makes way for the input while the value is
                // being edited.
                let editing_value = matches!(editing_field, Some((TagEditField::Value, _)));
                let remove = (!editing_value).then(|| {
                    // No danger hover colour: `ButtonVariant::Custom` ignores
                    // its hover background, and a second `.hover(...)` panics
                    // in debug builds because `Button::render` already sets
                    // one.
                    Button::new(SharedString::from(format!("tag-delete-{k}")))
                        .icon(IconName::Close)
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.delete_tag(&key_for_delete, cx);
                        }))
                });
                let row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(gap)
                    .child(
                        // The key's box is tinted, so the two columns read
                        // apart at a glance.
                        editor_box(cx)
                            .w(gpui::relative(FIELD_LABEL_SHARE))
                            .flex_shrink_0()
                            .bg(cx.theme().muted)
                            .child(key_element),
                    )
                    .child(
                        editor_box(cx)
                            .flex_1()
                            .min_w(px(0.))
                            // The button is 20px in a 22px-high interior, so
                            // 1px keeps it the same distance from every edge.
                            .when(!editing_value, |this| this.pr(px(1.)).gap(px(2.)))
                            .child(value_cell)
                            .children(remove),
                    );

                rows = rows.child(row);
            }

            if let Some(edit) = adding {
                // The add row is a real row whose two boxes hold inputs, so
                // it has exactly the size and position the new tag's row
                // will have once committed.
                rows =
                    rows.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(gap)
                            .child(
                                editor_box(cx)
                                    .w(gpui::relative(FIELD_LABEL_SHARE))
                                    .flex_shrink_0()
                                    .bg(cx.theme().muted)
                                    .child(self.tag_input_cell(
                                        &edit.key,
                                        tr!("panel.tags.key_placeholder"),
                                        TagEditField::Key,
                                        cx,
                                    )),
                            )
                            .child(editor_box(cx).flex_1().min_w(px(0.)).child(
                                self.tag_input_cell(
                                    &edit.value,
                                    tr!("panel.tags.value_placeholder"),
                                    TagEditField::Value,
                                    cx,
                                ),
                            )),
                    );
            }

            list = list.child(rows);
        }

        if adding.is_some() {
            return list.into_any_element();
        }

        let add_selection = selection.clone();
        list.child(
            div().flex().flex_row().child(flush_left(
                Button::new("add-tag")
                    .label(tr!("panel.tags.add"))
                    .icon(IconName::Plus)
                    .ghost()
                    .small()
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.tag_edit.pending_tag_edit_open = Some(PendingTagEditOpen {
                            features: add_selection.clone(),
                            original_key: String::new(),
                            original_value: String::new(),
                            select: TagEditField::None,
                            is_add: true,
                        });
                        cx.notify();
                    })),
            )),
        )
        .into_any_element()
    }
}

/// The right-click menu of a relation in the side panel: download the members
/// the loaded data is missing (disabled when there are none).
fn download_missing_menu(
    menu: gpui_component::menu::PopupMenu,
    layer_id: osm_gpui::layers::LayerId,
    relation_id: osm_gpui::ids::RelationId,
    has_missing: bool,
) -> gpui_component::menu::PopupMenu {
    menu.menu_with_disabled(
        tr!("panel.relations.download_missing"),
        Box::new(crate::relation_download::DownloadRelationMembers {
            layer: layer_id.0,
            relation: relation_id.get(),
        }),
        !has_missing,
    )
}

/// The right-click menu of a tag's key or value cell: Find, wiki and taginfo
/// entries. `value` is `None` when the selection has several values for
/// `key`, which leaves only the key entries. The key cell leads with the key
/// entries and the value cell with the tag entries.
fn tag_context_menu(
    menu: gpui_component::menu::PopupMenu,
    key: &str,
    value: Option<&str>,
    from_key: bool,
) -> gpui_component::menu::PopupMenu {
    use osm_gpui::tag_links::{find_query, taginfo_url, wiki_url};

    type Item = (SharedString, Box<dyn gpui::Action>);
    let find = |value| -> Box<dyn gpui::Action> {
        Box::new(FindTagQuery {
            query: find_query(key, value),
        })
    };
    let open = |url: String| -> Box<dyn gpui::Action> { Box::new(OpenTagUrl { url }) };

    let key_items: Vec<Item> = vec![
        (tr!("panel.tags.menu.find_key", key = key), find(None)),
        (
            tr!("panel.tags.menu.wiki_key", key = key),
            open(wiki_url(key, None)),
        ),
        (
            tr!("panel.tags.menu.taginfo_key", key = key),
            open(taginfo_url(key, None)),
        ),
    ];
    let tag_items: Vec<Item> = match value.filter(|v| !v.is_empty()) {
        Some(v) => {
            let tag = format!("{key}={v}");
            vec![
                (tr!("panel.tags.menu.find_tag", tag = tag), find(Some(v))),
                (
                    tr!("panel.tags.menu.wiki_tag", tag = tag),
                    open(wiki_url(key, Some(v))),
                ),
                (
                    tr!("panel.tags.menu.taginfo_tag", tag = tag),
                    open(taginfo_url(key, Some(v))),
                ),
            ]
        }
        None => Vec::new(),
    };
    let (first, second) = if from_key {
        (key_items, tag_items)
    } else {
        (tag_items, key_items)
    };
    let mut menu = menu;
    let separate = !first.is_empty() && !second.is_empty();
    for (label, action) in first {
        menu = menu.menu(label, action);
    }
    if separate {
        menu = menu.separator();
    }
    for (label, action) in second {
        menu = menu.menu(label, action);
    }
    menu
}

#[cfg(test)]
mod header_control_tests {
    use super::header_change_type_control;

    #[test]
    fn change_type_is_offered_for_a_single_selection_only() {
        assert_eq!(header_change_type_control(0, false), None);
        assert_eq!(header_change_type_control(1, false), Some(true));
        assert_eq!(header_change_type_control(2, false), None);
    }

    #[test]
    fn change_type_is_disabled_while_an_upload_runs() {
        assert_eq!(header_change_type_control(1, true), Some(false));
        assert_eq!(header_change_type_control(3, true), None);
    }
}

#[cfg(test)]
mod open_sections_tests {
    use super::{OpenSections, SidePanelSection};

    #[test]
    fn history_validation_junction_and_lanes_start_closed_and_the_rest_open() {
        let open = OpenSections::default();
        for section in [
            SidePanelSection::Layers,
            SidePanelSection::Fields,
            SidePanelSection::Tags,
            SidePanelSection::Relations,
            SidePanelSection::Members,
            SidePanelSection::Todo,
        ] {
            assert!(open.is_open(section), "{section:?} should start open");
        }
        assert!(!open.is_open(SidePanelSection::History));
        assert!(!open.is_open(SidePanelSection::Validation));
        assert!(!open.is_open(SidePanelSection::Junction));
        assert!(!open.is_open(SidePanelSection::Lanes));
    }

    #[test]
    fn set_and_toggle_touch_only_their_section() {
        let mut open = OpenSections::default();
        open.toggle(SidePanelSection::History);
        assert!(open.is_open(SidePanelSection::History));
        assert!(!open.is_open(SidePanelSection::Validation));
        open.set(SidePanelSection::Tags, false);
        assert!(!open.is_open(SidePanelSection::Tags));
        assert!(open.is_open(SidePanelSection::Fields));
        open.toggle(SidePanelSection::Tags);
        assert!(open.is_open(SidePanelSection::Tags));
    }
}

#[cfg(test)]
mod preset_label_tests {
    use osm_gpui::ids::NodeId;
    use osm_gpui::layers::osm_layer::OsmLayer;
    use osm_gpui::layers::LayerManager;
    use osm_gpui::osm::{OsmData, OsmNode};
    use osm_gpui::selection::{FeatureKind, FeatureRef};
    use osm_gpui::tags::Tags;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn manager_with_cafe_node() -> (LayerManager, FeatureRef) {
        let mut manager = LayerManager::new();
        let layer_id = manager.alloc_id();
        let mut tags = Tags::new();
        tags.insert("amenity", "cafe");
        let node = OsmNode {
            id: NodeId(1),
            lat: 40.0,
            lon: -74.0,
            version: 1,
            tags,
        };
        let data = Arc::new(OsmData {
            nodes: HashMap::from([(NodeId(1), node)]),
            ways: HashMap::new(),
            relations: Vec::new(),
            bounds: Vec::new(),
        });
        let layer = OsmLayer::new_with_data(layer_id, "L", data);
        manager.add_layer(Box::new(layer));
        let feature = FeatureRef {
            layer_id,
            kind: FeatureKind::Node,
            id: 1,
        };
        (manager, feature)
    }

    // MapViewer::describe_selected_feature needs a running GPUI app, so test
    // the same lookup path directly.
    #[test]
    fn cafe_node_resolves_to_cafe_label() {
        let (manager, feature) = manager_with_cafe_node();
        let layer = manager.find_layer(feature.layer_id).unwrap();
        let editable = layer.as_editable().unwrap();
        let tags = editable.feature_tags(&feature).unwrap();
        let geometry = editable
            .feature_geometry(&feature, osm_gpui::presets::area_keys())
            .unwrap();
        let (name, _icon) = osm_gpui::catalogue::Catalogue::bundled().describe(
            &tags,
            geometry,
            osm_gpui::selection::FeatureKind::Node,
        );
        assert_eq!(name, "Cafe");
    }
}

/// What `layer_row_menu` needs to know about one Layers row.
#[derive(Clone, Copy)]
struct LayerMenuInfo {
    index: usize,
    total: usize,
    is_osm: bool,
    is_active: bool,
    is_visible: bool,
    is_imagery: bool,
    is_photo: bool,
    protected: bool,
    shifted: bool,
    trace_style: Option<(
        osm_gpui::trace_style::TraceStyle,
        osm_gpui::reference::Format,
    )>,
    /// Whether this kind of layer covers an area Zoom to Layer can show.
    zoomable: bool,
}

/// The actions menu of a Layers row, shared by right-click and the "⋯" button.
fn layer_row_menu(
    menu: gpui_component::menu::PopupMenu,
    window: &mut gpui::Window,
    cx: &mut Context<gpui_component::menu::PopupMenu>,
    info: LayerMenuInfo,
) -> gpui_component::menu::PopupMenu {
    let LayerMenuInfo {
        index,
        total,
        is_osm,
        is_active,
        is_visible,
        is_imagery,
        is_photo,
        protected,
        shifted,
        trace_style,
        zoomable,
    } = info;
    let mut menu = menu;
    if let Some(style) = trace_style {
        menu = crate::gps_traces_ui::trace_style_menu(menu, index, style, window, cx).separator();
    }
    if zoomable {
        menu = menu.menu(
            tr!("panel.layers.zoom_to_layer"),
            Box::new(ZoomToLayer { index }),
        );
    }
    if is_osm && !is_active {
        menu = menu.menu(
            tr!("panel.layers.set_active"),
            Box::new(SetActiveLayer { index }),
        );
    }
    if protected {
        menu = menu.menu(
            tr!("layer_protection.unlock"),
            Box::new(crate::ClearLayerProtection { index }),
        );
    }
    // Up the list is up the stack: drawn
    // higher. The top row has no Move Up,
    // the bottom row no Move Down.
    if index + 1 < total {
        menu = menu.menu(tr!("panel.layers.move_up"), Box::new(MoveLayer::up(index)));
    }
    if index > 0 {
        menu = menu.menu(
            tr!("panel.layers.move_down"),
            Box::new(MoveLayer::down(index)),
        );
    }
    if is_imagery {
        menu = menu.separator().menu(
            tr!("panel.layers.adjust_offset"),
            Box::new(AdjustLayerImageryOffset { index }),
        );
        if shifted {
            menu = menu.menu(
                tr!("panel.layers.reset_offset"),
                Box::new(ResetLayerImageryOffset { index }),
            );
        }
    }
    if is_photo {
        menu = menu.separator().menu(
            tr!("panel.layers.adjust_photo"),
            Box::new(crate::photo_overlay_ui::AdjustLayerPhoto { index }),
        );
    }
    menu.separator()
        .menu(
            if is_visible {
                tr!("panel.layers.hide")
            } else {
                tr!("panel.layers.show")
            },
            Box::new(ToggleLayerVisibilityAction { index }),
        )
        .separator()
        .menu(tr!("panel.layers.delete"), Box::new(DeleteLayer { index }))
}
