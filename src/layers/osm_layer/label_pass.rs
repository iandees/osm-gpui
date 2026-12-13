use super::*;
use crate::coordinates::Mercator;

/// Areas smaller than this on screen (width, height in px) cannot hold any
/// label text and are not considered.
pub(super) const MIN_AREA_PX: (f32, f32) = (16.0, 11.0);

/// What a placed [`labels::Item`] stands for: the data turning its placement
/// into a [`labels::PlacedLabel`]. One variant per kind of label placed in
/// the shared grid; the item's `key.0` names the same kind.
pub(super) enum Subject {
    Node {
        /// Index into `derived.node_cache.flat`.
        idx: usize,
        label: Arc<labels::NodeLabel>,
        /// The shaped text, if the label has any.
        line: Option<Arc<ShapedLine>>,
    },
    Area {
        label: Arc<area_labels::AreaLabel>,
        line: Arc<ShapedLine>,
        /// The second line of a wrapped label.
        line2: Option<Arc<ShapedLine>>,
        /// Where the text is centred, Mercator metres.
        mx: f64,
        my: f64,
    },
}

/// A thing to place and what it stands for; `place` sees only `item`, and
/// reports results by its index.
pub(super) struct Candidate {
    pub(super) item: labels::Item,
    pub(super) subject: Subject,
}

impl OsmLayer {
    /// Marker radius a tagged node is drawn with at `zoom` (0 when hidden).
    pub(super) fn label_marker_radius(style: NodeStyle, zoom: f64) -> f32 {
        match node_markers::node_form(style.tagged, false, false, zoom) {
            NodeForm::Hidden => 0.0,
            NodeForm::Simple(edge) => edge / 2.0,
            _ => (style.size + 2.0) / 2.0,
        }
    }

    /// The (cached) label of node `id`, resolved from the stylesheet at
    /// `zoom` on first use.
    pub(super) fn node_label_for(
        &self,
        cache: &mut labels::LabelCache,
        id: NodeId,
        zoom: f64,
    ) -> Option<Arc<labels::NodeLabel>> {
        let labels::LabelCache {
            nodes,
            icons,
            tuning,
            ..
        } = cache;
        let vis = tuning.vis;
        nodes
            .entry((id.get(), zoom.floor() as i32))
            .or_insert_with(|| {
                let tags = &self.store.osm_data.as_ref()?.nodes.get(&id)?.tags;
                let st = self.store.stylesheet.node_text_style(tags, zoom);
                labels::resolve_node_label_with(&st, tags, icons, zoom, vis).map(Arc::new)
            })
            .clone()
    }

    /// Identifies what label placement depends on besides the data: the
    /// stylesheet, the tuning and which features the feature filters hide,
    /// so changing any of them forces a new placement.
    pub(super) fn label_sheet_id(&self, tuning: &labels::LabelTuning) -> usize {
        // Spread the small counter over the word so it can't cancel the
        // tuning stamp out.
        let filters = (self.filter.generation as usize).wrapping_mul(0x9E37_79B9);
        Arc::as_ptr(&self.store.stylesheet) as usize ^ tuning.stamp() ^ filters
    }

    /// Apply a `LabelBench` script spec to this layer's labels (see
    /// `line_labels::parse_bench`); the next frame places again.
    pub fn set_label_bench(&self, spec: &str) -> Result<(), String> {
        self.render
            .label_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tuning
            .set_bench(spec)
    }

    /// The (cached) label text and style of the area `key` (a closed way or
    /// a tagged multipolygon relation) at `zoom`.
    pub(super) fn area_label_for(
        &self,
        cache: &mut labels::LabelCache,
        key: labels::Key,
        zoom: f64,
    ) -> Option<Arc<area_labels::AreaLabel>> {
        cache.areas.label(key, zoom, || {
            let data = self.store.osm_data.as_ref()?;
            if key.0 == labels::KIND_REL {
                let e = self.derived.mp.entries.get(&RelationId(key.1))?;
                if !e.tagged {
                    // Old-style: the outer way carries the tags and its own
                    // label.
                    return None;
                }
                let st = self.store.stylesheet.way_text_style(&e.tags, true, zoom);
                area_labels::resolve_area_label(&st, &e.tags, zoom)
            } else {
                let way = data.ways.get(&WayId(key.1))?;
                if !way.is_closed() {
                    return None;
                }
                let st = self.store.stylesheet.way_text_style(&way.tags, true, zoom);
                area_labels::resolve_area_label(&st, &way.tags, zoom)
            }
        })
    }

    /// The (cached) label geometry of the area `key`: its polygons in
    /// Mercator metres with their poles of inaccessibility. Keyed by a hash
    /// of the vertices, so it is rebuilt exactly when an edit changed them.
    pub(super) fn area_geom_for(
        &self,
        cache: &mut labels::LabelCache,
        key: labels::Key,
    ) -> Option<Arc<area_labels::AreaGeom>> {
        use area_labels::{AreaGeom, Fingerprint};
        let xy = |v: &[(NodeId, f64, f64)]| -> Vec<(f64, f64)> {
            v.iter().map(|&(_, x, y)| (x, y)).collect()
        };
        if key.0 == labels::KIND_REL {
            let e = self.derived.mp.entries.get(&RelationId(key.1))?;
            let mut fp = Fingerprint::default();
            for p in &e.polygons {
                for k in 0..p.ring_count() {
                    fp.ring(p.ring(k).iter().map(|&(_, x, y)| (x, y)));
                }
            }
            cache.areas.geom(key, fp, || {
                AreaGeom::build(
                    e.polygons
                        .iter()
                        .map(|p| (0..p.ring_count()).map(|k| xy(p.ring(k))).collect())
                        .collect(),
                )
            })
        } else {
            let idx = *self.derived.way_id_to_index.get(&WayId(key.1))?;
            let verts = &self.derived.way_vertices[idx];
            if verts.len() < 4 || verts.first()?.0 != verts.last()?.0 {
                return None;
            }
            let mut fp = Fingerprint::default();
            fp.ring(verts.iter().map(|&(_, x, y)| (x, y)));
            cache
                .areas
                .geom(key, fp, || AreaGeom::build(vec![vec![xy(verts)]]))
        }
    }

    /// Locate and shape one area's label for the current view. `None` when
    /// it has no geometry, does not fit, or (unless `forced`) fits nowhere.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn locate_area_label(
        &self,
        cache: &mut labels::LabelCache,
        view: &area_labels::AreaView,
        key: labels::Key,
        label: &Arc<area_labels::AreaLabel>,
        forced: bool,
        budget: &mut usize,
        window: &mut Window,
    ) -> Option<(
        area_labels::Located,
        Arc<ShapedLine>,
        Option<Arc<ShapedLine>>,
    )> {
        let geom = self.area_geom_for(cache, key)?;
        let font_px = label.look.font_px;
        let italic = label.italic;
        let line = cache
            .shapes
            .get_styled(window, &label.text, font_px, italic);
        let size = (f32::from(line.width), f32::from(line.ascent + line.descent));
        // The name on two lines too, if it has a space to split at.
        let halves = area_labels::split_two_lines(&label.text);
        let wrapped = halves.map(|(a, b)| {
            let a = cache.shapes.get_styled(
                window,
                &SharedString::from(a.to_string()),
                font_px,
                italic,
            );
            let b = cache.shapes.get_styled(
                window,
                &SharedString::from(b.to_string()),
                font_px,
                italic,
            );
            labels::text_size(&a, Some(&b))
        });
        let scales = area_labels::font_scales(font_px);
        let at = area_labels::locate_wrapped(&geom, view, size, wrapped, &scales, forced, budget)?;
        let px_size = font_px * at.scale;
        if let (2, Some((a, b))) = (at.lines, halves) {
            let a = cache.shapes.get_styled(
                window,
                &SharedString::from(a.to_string()),
                px_size,
                italic,
            );
            let b = cache.shapes.get_styled(
                window,
                &SharedString::from(b.to_string()),
                px_size,
                italic,
            );
            return Some((at, a, Some(b)));
        }
        let line = if at.scale == 1.0 {
            line
        } else {
            cache
                .shapes
                .get_styled(window, &label.text, px_size, italic)
        };
        Some((at, line, None))
    }

    /// The named areas in view as placement items (`Anchor::Center`, no
    /// marker). Tiny areas are dropped on their cached bounding box before any
    /// lookup, and only the top `MAX_AREA_CANDIDATES` are located and shaped.
    /// An area whose text repeats a node label inside it (a building and its
    /// POI) is dropped in favour of the point label.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn area_items(
        &self,
        cache: &mut labels::LabelCache,
        viewport: &Viewport,
        cam: labels::CameraSig,
        forced: &HashSet<labels::Key>,
        node_texts: &HashMap<SharedString, Vec<(f64, f64)>>,
        window: &mut Window,
    ) -> Vec<Candidate> {
        if !cache.tuning.vis.area_labels {
            return Vec::new();
        }
        let zoom = cam.zoom;
        let (vmin_x, vmax_x, vmin_y, vmax_y) = viewport.mercator_view_bounds();
        let view = area_labels::AreaView::new(vmin_x, vmax_x, vmax_y, cam.w, cam.h);
        let ppm = view.ppm;
        // (key, label, longer side in px)
        let mut found: Vec<(labels::Key, Arc<area_labels::AreaLabel>, f32)> = Vec::new();
        // Tilted, an area is judged at the zoom (and scale) its nearest
        // part on screen is drawn at; flat, at the view's.
        let tilted = viewport.pitch() > 0.0;
        let proj = viewport.projector();
        let near = |b: (f64, f64, f64, f64)| -> f64 {
            if tilted {
                proj.nearest_zoom_offset(b, (vmin_x, vmax_x, vmin_y, vmax_y))
            } else {
                0.0
            }
        };
        let tiny = |w: f64, h: f64, off: f64| {
            let ppm = ppm * off.exp2();
            (w * ppm) < MIN_AREA_PX.0 as f64 || (h * ppm) < MIN_AREA_PX.1 as f64
        };
        let env = AABB::from_corners([vmin_x, vmin_y], [vmax_x, vmax_y]);
        for g in self.derived.way_index.locate_in_envelope_intersecting(env) {
            let id = g.data;
            let key = (labels::KIND_WAY, id.get());
            let Some(&idx) = self.derived.way_id_to_index.get(&id) else {
                continue;
            };
            if self.way_hidden_at(idx) {
                continue;
            }
            let Some(b) = self.derived.way_bboxes[idx] else {
                continue;
            };
            let (bw, bh) = (b.max_x - b.min_x, b.max_y - b.min_y);
            let off = near((b.min_x, b.max_x, b.min_y, b.max_y));
            if tiny(bw, bh, off) && !forced.contains(&key) {
                continue;
            }
            if let Some(l) = self.area_label_for(cache, key, zoom + off) {
                found.push((key, l, ((bw.max(bh)) * ppm) as f32));
            }
        }
        for (&id, e) in &self.derived.mp.entries {
            let key = (labels::KIND_REL, id.get());
            if self.is_relation_hidden(id) {
                continue;
            }
            let b = &e.bbox;
            if b.max_x < vmin_x || b.min_x > vmax_x || b.max_y < vmin_y || b.min_y > vmax_y {
                continue;
            }
            let (bw, bh) = (b.max_x - b.min_x, b.max_y - b.min_y);
            let off = near((b.min_x, b.max_x, b.min_y, b.max_y));
            if tiny(bw, bh, off) && !forced.contains(&key) {
                continue;
            }
            if let Some(l) = self.area_label_for(cache, key, zoom + off) {
                found.push((key, l, ((bw.max(bh)) * ppm) as f32));
            }
        }
        // A member way repeating its relation's name is the same label.
        let rel_text: HashMap<i64, &SharedString> = found
            .iter()
            .filter(|f| f.0 .0 == labels::KIND_REL)
            .map(|f| (f.0 .1, &f.1.text))
            .collect();
        if !rel_text.is_empty() {
            let dup: HashSet<labels::Key> = found
                .iter()
                .filter(|f| f.0 .0 == labels::KIND_WAY)
                .filter(|f| {
                    self.derived
                        .mp
                        .way_to_rels
                        .get(&WayId(f.0 .1))
                        .is_some_and(|rels| {
                            rels.iter()
                                .any(|r| rel_text.get(&r.get()) == Some(&&f.1.text))
                        })
                })
                .map(|f| f.0)
                .collect();
            found.retain(|f| !dup.contains(&f.0));
        }
        let rank = |f: &(labels::Key, Arc<area_labels::AreaLabel>, f32)| {
            f.1.priority
                .with_forced(forced.contains(&f.0))
                .with_size_px(f.2)
        };
        found.sort_by(|a, b| rank(b).cmp(&rank(a)).then(a.0.cmp(&b.0)));
        found.truncate(area_labels::MAX_AREA_CANDIDATES);

        let mut budget = area_labels::CLIP_BUDGET;
        let mut out = Vec::with_capacity(found.len());
        for (key, label, bpx) in found {
            let is_forced = forced.contains(&key);
            let Some((at, line, line2)) =
                self.locate_area_label(cache, &view, key, &label, is_forced, &mut budget, window)
            else {
                continue;
            };
            if !is_forced && Self::names_a_node_inside(node_texts, &label.text, &at, &view) {
                continue;
            }
            let sp = viewport.mercator_to_screen(Mercator::new(at.mx, at.my));
            let (w, h) = labels::text_size(&line, line2.as_deref());
            out.push(Candidate {
                item: labels::Item {
                    key,
                    center: (f32::from(sp.x), f32::from(sp.y)),
                    marker_r: 0.0,
                    icon_r: None,
                    text: Some((w, h, labels::Anchor::Center)),
                    priority: label.priority.with_size_px(bpx).with_forced(is_forced),
                },
                subject: Subject::Area {
                    label,
                    line,
                    line2,
                    mx: at.mx,
                    my: at.my,
                },
            });
        }
        out
    }

    /// Whether a node label with the same `text` sits within 60 px (on each
    /// axis) of the located area label, so the area label would only repeat it.
    pub(super) fn names_a_node_inside(
        node_texts: &HashMap<SharedString, Vec<(f64, f64)>>,
        text: &SharedString,
        at: &area_labels::Located,
        view: &area_labels::AreaView,
    ) -> bool {
        let Some(nodes) = node_texts.get(text) else {
            return false;
        };
        let reach = 60.0 / view.ppm;
        nodes
            .iter()
            .any(|&(x, y)| (x - at.mx).abs() < reach && (y - at.my).abs() < reach)
    }

    /// Place the labels and icons of the nodes in view (the expensive half;
    /// run when the camera settles, not every frame).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_labels(
        &self,
        cache: &mut labels::LabelCache,
        viewport: &Viewport,
        cam: labels::CameraSig,
        selected: &HashSet<i64>,
        forced_areas: &HashSet<labels::Key>,
        space: &mut labels::LabelSpace,
        window: &mut Window,
    ) -> labels::Placement {
        let fs = crate::frame_stats::start();
        let zoom = cam.zoom;
        let (vmin_x, vmax_x, vmin_y, vmax_y) = viewport.mercator_view_bounds();
        // Nodes a little outside the view can still have a label that
        // reaches in.
        let margin = 150.0 / (cam.w as f64 / cam.span_x.max(1e-9));
        let mut cands: Vec<(usize, labels::Item, Arc<labels::NodeLabel>)> = Vec::new();
        let mut fixed: Vec<labels::Rect> = Vec::new();
        // Tilted: each node's own zoom, and none behind a building (as in
        // the node pass).
        let cull = self.ground_cull(viewport);
        for (idx, &(id, mx, my)) in self.derived.node_cache.flat.iter().enumerate() {
            if mx < vmin_x - margin
                || mx > vmax_x + margin
                || my < vmin_y - margin
                || my > vmax_y + margin
                || self.node_hidden_at(idx)
            {
                continue;
            }
            let node_zoom = cull.zoom_at(mx, my);
            let style = self.node_style_at(idx, node_zoom);
            if !style.tagged {
                continue;
            }
            let z = self.marker_height(&cull, id, mx, my);
            let sp = Self::marker_screen(viewport, mx, my, z);
            if !is_point_valid(sp) {
                continue;
            }
            if cull.occluded(mx, my, z) && !selected.contains(&id.get()) {
                continue;
            }
            let c = (f32::from(sp.x), f32::from(sp.y));
            let r = Self::label_marker_radius(style, node_zoom);
            match self.node_label_for(cache, id, node_zoom) {
                Some(l) => {
                    let item = labels::Item {
                        key: (labels::KIND_NODE, id.get()),
                        center: c,
                        marker_r: r,
                        icon_r: l.icon.as_ref().map(|i| i.backing() / 2.0),
                        text: None,
                        priority: l.priority.with_forced(selected.contains(&id.get())),
                    };
                    cands.push((idx, item, l));
                }
                None if r > 0.0 => fixed.push(labels::Rect::around(c.0, c.1, r, r)),
                None => {}
            }
        }
        // Keep the most important candidates; the rest are plain obstacles.
        if cands.len() > labels::MAX_CANDIDATES {
            cands.sort_by(|a, b| b.1.priority.cmp(&a.1.priority).then(a.1.key.cmp(&b.1.key)));
            for (_, it, _) in cands.drain(labels::MAX_CANDIDATES..) {
                if it.marker_r > 0.0 {
                    fixed.push(labels::Rect::around(
                        it.center.0,
                        it.center.1,
                        it.marker_r,
                        it.marker_r,
                    ));
                }
            }
        }
        // Shape (cached) to learn each text's size.
        let mut node_texts: HashMap<SharedString, Vec<(f64, f64)>> = HashMap::new();
        let mut cands: Vec<Candidate> = cands
            .into_iter()
            .map(|(idx, mut item, label)| {
                let line = label.text.as_ref().map(|t| {
                    let line = cache.shapes.get(window, t, label.look.font_px);
                    let w = f32::from(line.width);
                    let h = f32::from(line.ascent + line.descent);
                    item.text = Some((w, h, label.pref));
                    let (_, mx, my) = self.derived.node_cache.flat[idx];
                    node_texts.entry(t.clone()).or_default().push((mx, my));
                    line
                });
                Candidate {
                    item,
                    subject: Subject::Node { idx, label, line },
                }
            })
            .collect();
        // Named areas follow the nodes in the one list placed together.
        cands.extend(self.area_items(cache, viewport, cam, forced_areas, &node_texts, window));
        let items: Vec<labels::Item> = cands.iter().map(|c| c.item.clone()).collect();
        let prev = cache.prev_state();
        // Street names rank against the icons and texts in the same pass.
        let line_cands = self.line_label_candidates(viewport, zoom);
        let (line_slots, _) = self.line_label_slots(viewport, cam, &line_cands, cache);
        let (out, line_ok) = labels::place_with_lines_in(
            &items,
            &line_slots,
            &fixed,
            &prev,
            &labels::Config::for_view(cam.w, cam.h),
            &mut space.grid,
        );
        self.store_line_labels(
            viewport,
            cam,
            &line_cands,
            &line_slots,
            &line_ok,
            std::time::Instant::now(),
        );
        let mut placed = Vec::with_capacity(out.len());
        let mut by_id = HashMap::with_capacity(out.len());
        for p in out {
            let Candidate { item, subject } = &cands[p.item];
            match subject {
                Subject::Area {
                    label,
                    line,
                    line2,
                    mx,
                    my,
                } => {
                    if let Some((_, r)) = p.text {
                        placed.push(labels::PlacedLabel::new_area(
                            item.key.0,
                            item.key.1,
                            *mx,
                            *my,
                            labels::PlacedText::in_rect(line.clone(), &r, item.center, label.look)
                                .with_second(line2.clone()),
                        ));
                    }
                }
                Subject::Node { idx, label, line } => {
                    let (id, mx, my) = self.derived.node_cache.flat[*idx];
                    let icon = if p.icon {
                        label.icon.clone().map(|choice| labels::PlacedIcon {
                            choice,
                            fill: self.node_style_at(*idx, zoom).color,
                        })
                    } else {
                        None
                    };
                    let text = match (p.text, line) {
                        (Some((anchor, r)), Some(line)) => Some((
                            labels::PlacedText::in_rect(line.clone(), &r, item.center, label.look),
                            anchor,
                        )),
                        _ => None,
                    };
                    by_id.insert(id.get(), placed.len());
                    let z = self.marker_height(&cull, id, mx, my);
                    placed
                        .push(labels::PlacedLabel::new(id.get(), mx, my, icon, text).at_height(z));
                }
            }
        }
        let n_text = placed.iter().filter(|l| l.text.is_some()).count();
        crate::frame_stats::lap("labels.place", fs);
        crate::frame_stats::count("labels.candidates", items.len());
        crate::frame_stats::count("labels.placed", placed.len());
        labels::Placement {
            cam,
            revision: self.store.revision,
            sheet: self.label_sheet_id(&cache.tuning),
            labels: placed,
            by_id,
            fade_end: None,
            halo: cache.tuning.halo_for(n_text),
        }
    }

    /// Paint labels and POI icons above everything `render_canvas` and the
    /// highlights drew; `selected` and `hovered` keep their labels even when
    /// collision would drop them. Places when the camera has settled (or the
    /// data changed), otherwise just re-projects the last placement. `space`
    /// is shared by all layers, which call this in z-order: this layer's
    /// labels yield to the ones already in it and then claim their share.
    #[allow(clippy::too_many_arguments)]
    pub fn render_labels(
        &self,
        viewport: &Viewport,
        bounds: Bounds<Pixels>,
        selected: &[FeatureRef],
        hovered: Option<&FeatureRef>,
        vis: labels::LabelVisibility,
        space: &mut labels::LabelSpace,
        window: &mut Window,
        cx: &App,
    ) {
        let zoom = viewport.zoom_level();
        // Tilted, the near ground is drawn at a closer zoom than the centre.
        let nearest_zoom = zoom + viewport.projector().max_scale().log2();
        if self.store.osm_data.is_none() || nearest_zoom < labels::ANY_LABEL_MIN_ZOOM {
            return;
        }
        let (vmin_x, vmax_x, vmin_y, vmax_y) = viewport.mercator_view_bounds();
        if let Some(lb) = &self.derived.layer_bbox {
            if lb.max_x < vmin_x || lb.min_x > vmax_x || lb.max_y < vmin_y || lb.min_y > vmax_y {
                return;
            }
        }
        let fs = crate::frame_stats::start();
        let cam = labels::CameraSig {
            zoom,
            min_x: vmin_x,
            max_y: vmax_y,
            span_x: vmax_x - vmin_x,
            w: f32::from(viewport.transform.screen_size.width),
            h: f32::from(viewport.transform.screen_size.height),
            pitch: viewport.pitch(),
            bearing: viewport.bearing(),
        };
        let mut cache = self
            .render
            .label_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.tuning.vis = vis;
        let sheet = self.label_sheet_id(&cache.tuning);
        cache.validate(self.store.revision, sheet, zoom.floor() as i32);
        let now = std::time::Instant::now();
        let step = cache.step(cam, self.store.revision, sheet, now);
        if step == labels::Step::Recompute {
            let ids: HashSet<i64> = selected
                .iter()
                .chain(hovered)
                .filter(|f| f.layer_id == self.id && f.kind == FeatureKind::Node)
                .map(|f| f.id)
                .collect();
            let forced_areas: HashSet<labels::Key> = selected
                .iter()
                .chain(hovered)
                .filter(|f| f.layer_id == self.id)
                .filter_map(|f| match f.kind {
                    FeatureKind::Way => Some((labels::KIND_WAY, f.id)),
                    FeatureKind::Relation => Some((labels::KIND_REL, f.id)),
                    FeatureKind::Node => None,
                })
                .collect();
            let p = self.place_labels(
                &mut cache,
                viewport,
                cam,
                &ids,
                &forced_areas,
                space,
                window,
            );
            cache.store(p, now);
        } else if step != labels::Step::HideAndWait {
            // The kept placement (points and street names) still occupies
            // its space for the layers above.
            let to_screen = |mx: f64, my: f64| {
                let sp = viewport.mercator_to_screen(Mercator::new(mx, my));
                (f32::from(sp.x), f32::from(sp.y))
            };
            if let Some(p) = &cache.placement {
                space.take(&p.occupied(|mx, my, z| {
                    let sp = Self::marker_screen(viewport, mx, my, z);
                    (f32::from(sp.x), f32::from(sp.y))
                }));
            }
            let lines = self
                .render
                .line_placed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .occupied(to_screen);
            space.take(&lines);
        }
        // Frames are requested only while something is in flight: waiting to
        // settle, or a fade-in running.
        let line_fade_end = self
            .render
            .line_placed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fade_end;
        let fade_end = cache
            .placement
            .as_ref()
            .and_then(|p| p.fade_end)
            .max(line_fade_end);
        if labels::wants_frame(step, fade_end, now) {
            crate::frame_pacing::request_frame(window);
        }
        if step == labels::Step::HideAndWait {
            return;
        }
        // Street names under the point labels and icons they yielded to.
        self.paint_line_labels(
            viewport,
            bounds,
            now,
            cache.tuning.line_knobs().repeat,
            window,
        );
        let ox = bounds.origin.x;
        let oy = bounds.origin.y;
        let (w, h) = (cam.w, cam.h);
        let on_screen = |x: f32, y: f32| x > -300.0 && x < w + 300.0 && y > -100.0 && y < h + 100.0;
        // Taken out of the cache so painting can also borrow it for the
        // forced labels below.
        let Some(placement) = cache.placement.take() else {
            return;
        };
        let halo = placement.halo;
        for l in &placement.labels {
            let drag = if l.kind == labels::KIND_NODE {
                self.drag_preview_offset(NodeId(l.id))
            } else {
                Point::default()
            };
            let sp = Self::marker_screen(viewport, l.mx, l.my, l.z) + drag;
            if !on_screen(f32::from(sp.x), f32::from(sp.y)) {
                continue;
            }
            let at = point(sp.x + ox, sp.y + oy);
            let alpha = labels::fade_alpha(l.born, now);
            if let Some(icon) = &l.icon {
                labels::paint_icon(window, cx, icon, at, alpha);
            }
            if let Some(t) = &l.text {
                labels::paint_text(
                    window,
                    t,
                    point(at.x + px(t.dx), at.y + px(t.dy)),
                    alpha,
                    halo,
                );
            }
        }
        // Selected and hovered nodes keep their label even where the
        // placement dropped it: drawn beside the marker, collision ignored.
        for f in selected.iter().chain(hovered) {
            if f.layer_id != self.id
                || f.kind != FeatureKind::Node
                || placement
                    .by_id
                    .get(&f.id)
                    .is_some_and(|&i| placement.labels[i].text.is_some())
            {
                continue;
            }
            let Some(&idx) = self.derived.node_cache.index_by_id.get(&NodeId(f.id)) else {
                continue;
            };
            let Some(label) = self.node_label_for(&mut cache, NodeId(f.id), zoom) else {
                continue;
            };
            let Some(text) = &label.text else { continue };
            let (_, mx, my) = self.derived.node_cache.flat[idx];
            let sp = viewport.mercator_to_screen(Mercator::new(mx, my))
                + self.drag_preview_offset(NodeId(f.id));
            if !on_screen(f32::from(sp.x), f32::from(sp.y)) {
                continue;
            }
            let line = cache.shapes.get(window, text, label.look.font_px);
            let node_style = self.node_style_at(idx, zoom);
            let reach =
                Self::label_marker_radius(node_style, zoom).max((node_style.size + 2.0) / 2.0);
            let item = forced_item(
                (labels::KIND_NODE, f.id),
                reach,
                labels::text_size(&line, None),
                label.pref,
                label.priority,
            );
            let t = labels::PlacedText::new(line, 0.0, 0.0, label.look);
            paint_forced(window, point(sp.x + ox, sp.y + oy), &item, t);
        }
        // Likewise a selected or hovered area whose label was not placed:
        // shown at its label point, fitted or not, collision ignored.
        let mut forced_area_budget = area_labels::CLIP_BUDGET;
        let view = area_labels::AreaView::new(vmin_x, vmax_x, vmax_y, w, h);
        for f in selected.iter().chain(hovered) {
            let kind = match f.kind {
                FeatureKind::Way => labels::KIND_WAY,
                FeatureKind::Relation => labels::KIND_REL,
                FeatureKind::Node => continue,
            };
            if f.layer_id != self.id
                || !vis.area_labels
                || placement
                    .labels
                    .iter()
                    .any(|l| l.kind == kind && l.id == f.id && l.text.is_some())
            {
                continue;
            }
            let key = (kind, f.id);
            let Some(label) = self.area_label_for(&mut cache, key, zoom) else {
                continue;
            };
            let Some((at, line, line2)) = self.locate_area_label(
                &mut cache,
                &view,
                key,
                &label,
                true,
                &mut forced_area_budget,
                window,
            ) else {
                continue;
            };
            let sp = viewport.mercator_to_screen(Mercator::new(at.mx, at.my));
            if !on_screen(f32::from(sp.x), f32::from(sp.y)) {
                continue;
            }
            let (w, h) = labels::text_size(&line, line2.as_deref());
            let item = forced_item(key, 0.0, (w, h), labels::Anchor::Center, label.priority);
            let t = labels::PlacedText::new(line, 0.0, 0.0, label.look).with_second(line2);
            paint_forced(window, point(sp.x + ox, sp.y + oy), &item, t);
        }
        cache.placement = Some(placement);
        crate::frame_stats::lap("labels.paint", fs);
    }

    /// Ways in view whose MapCSS text style asks for a label along the line
    /// (`text: name; text-position: line`), with the style resolved at
    /// `zoom`. Run when placement is recomputed, not every frame.
    pub(super) fn line_label_candidates(
        &self,
        viewport: &Viewport,
        zoom: f64,
    ) -> Vec<crate::layers::line_labels::Candidate<'_>> {
        use crate::layers::line_labels::{Candidate, LabelStyle};
        let mut cands = Vec::new();
        let Some(data) = self.store.osm_data.as_ref() else {
            return cands;
        };
        let (vmin_x, vmax_x, vmin_y, vmax_y) = viewport.mercator_view_bounds();
        // Flat (or only turned), every way has the view's zoom.
        let tilted = viewport.pitch() > 0.0;
        let proj = viewport.projector();
        for (i, bbox) in self.derived.way_bboxes.iter().enumerate() {
            let Some(b) = bbox else { continue };
            if b.max_x < vmin_x
                || b.min_x > vmax_x
                || b.max_y < vmin_y
                || b.min_y > vmax_y
                || self.way_hidden_at(i)
            {
                continue;
            }
            let way_id = self.derived.way_ids[i];
            let Some(way) = data.ways.get(&way_id) else {
                continue;
            };
            // Tilted, a way gets the zoom its nearest part on screen is
            // drawn at: near streets are named as if zoomed in, far ones as
            // if zoomed out.
            let zoom = if tilted {
                let z = zoom
                    + proj.nearest_zoom_offset(
                        (b.min_x, b.max_x, b.min_y, b.max_y),
                        (vmin_x, vmax_x, vmin_y, vmax_y),
                    );
                if z < crate::layers::line_labels::MIN_ZOOM {
                    continue;
                }
                z
            } else {
                zoom
            };
            let st = self
                .store
                .stylesheet
                .way_text_style(&way.tags, way.is_closed(), zoom);
            if st.position != Some(TextPosition::Line) {
                continue;
            }
            let Some(text) = st
                .text
                .as_deref()
                .and_then(|k| labels::label_text(k, &way.tags))
            else {
                continue;
            };
            // The road's half-width on screen (stroke plus casing), so the
            // text clears it even when the stylesheet's offset is small.
            let ws = &self.render.way_styles[i];
            let casing = if zoom >= CASING_MIN_ZOOM {
                ws.casing_width.max(CASING_WIDTH)
            } else {
                ws.casing_width
            };
            let half_width = ws.width / 2.0 + casing;
            cands.push(Candidate {
                way_id: way_id.get(),
                text,
                verts: &self.derived.way_vertices[i],
                style: LabelStyle::resolve(&st, half_width),
                priority: labels::LabelPriority::of(labels::LabelClass::Street, &way.tags)
                    .with_style(&st),
            });
        }
        cands
    }

    /// Lay out the street-name candidates for the current camera, ready to
    /// be ranked with the point labels in [`labels::place_with_lines`].
    pub(super) fn line_label_slots(
        &self,
        viewport: &Viewport,
        cam: labels::CameraSig,
        cands: &[crate::layers::line_labels::Candidate<'_>],
        cache: &labels::LabelCache,
    ) -> (Vec<crate::layers::line_labels::LineSlot>, usize) {
        let prev: HashSet<(i64, usize)> = self
            .render
            .line_placed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .placed
            .iter()
            .map(|p| (p.way_id, p.slot))
            .collect();
        let to_screen = |mx: f64, my: f64| {
            let sp = viewport.mercator_to_screen(Mercator::new(mx, my));
            (f32::from(sp.x), f32::from(sp.y))
        };
        // The line-label cache only memoises meshes and layouts keyed by what
        // they were built from, so one left behind by a panic is still sound.
        self.render
            .line_labels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .prepare(
                cands,
                cam.zoom,
                &cache.tuning.line_knobs(),
                to_screen,
                &prev,
                line_tilt(viewport).as_ref(),
            )
    }

    /// Keep the street names `place_with_lines` accepted (`ok[i]` for
    /// `slots[i]`) for `paint_line_labels`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn store_line_labels(
        &self,
        viewport: &Viewport,
        cam: labels::CameraSig,
        cands: &[crate::layers::line_labels::Candidate<'_>],
        slots: &[crate::layers::line_labels::LineSlot],
        ok: &[bool],
        now: std::time::Instant,
    ) {
        let to_screen = |mx: f64, my: f64| {
            let sp = viewport.mercator_to_screen(Mercator::new(mx, my));
            (f32::from(sp.x), f32::from(sp.y))
        };
        let tilt = line_tilt(viewport);
        let lc = self
            .render
            .line_labels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (placed, boxes): (Vec<_>, Vec<_>) = slots
            .iter()
            .zip(ok)
            .filter(|(_, &ok)| ok)
            .map(|(s, _)| {
                let p = lc.finish(&cands[s.ci], s, to_screen, tilt.as_ref());
                // Boxes relative to the anchor, to re-project when kept.
                let (ax, ay) = to_screen(p.mx, p.my);
                let offs = s
                    .rects
                    .iter()
                    .map(|r| labels::Rect::new(r.x0 - ax, r.y0 - ay, r.x1 - ax, r.y1 - ay))
                    .collect();
                let anchor = (p.mx, p.my);
                (p, (anchor.0, anchor.1, offs))
            })
            .unzip();
        drop(lc);
        crate::frame_stats::count("linelabels.candidates", cands.len());
        crate::frame_stats::count("linelabels.placed", placed.len());
        self.render
            .line_placed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .store(placed, cam.zoom, now, labels::ZOOM_KEEP, labels::FADE);
        // The boxes are keyed by their own anchor, so `store`'s reordering of
        // `placed` does not matter.
        self.render
            .line_placed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .boxes = boxes;
    }

    /// Paint the placed street-name labels: halos first, then glyph fills.
    /// Per frame this only re-projects each label's reference point and
    /// transforms its cached triangles.
    pub(super) fn paint_line_labels(
        &self,
        viewport: &Viewport,
        bounds: Bounds<Pixels>,
        now: std::time::Instant,
        repeat: u32,
        window: &mut Window,
    ) {
        use crate::layers::line_labels::{emit_frame_with, FrameOut};
        if self.view.drag_preview.is_some() {
            return;
        }
        let fs_phase = crate::frame_stats::start();
        let placed = self
            .render
            .line_placed
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if placed.placed.is_empty() {
            return;
        }
        let mut out = FrameOut::default();
        let origin = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let view = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let proj = viewport.projector();
        emit_frame_with(
            &placed.placed,
            |mx, my| {
                let sp = viewport.mercator_to_screen(Mercator::new(mx, my));
                (f32::from(sp.x), f32::from(sp.y))
            },
            Some(&proj),
            origin,
            view,
            now,
            &mut out,
        );
        drop(placed);
        crate::frame_stats::lap("linelabels.build", fs_phase);
        let fs_phase = crate::frame_stats::start();
        let (nf, nh) = out.vertex_counts();
        crate::frame_stats::count("linelabels.drawn", out.labels);
        crate::frame_stats::count("linelabels.vertices", nf + nh);
        // `repeat` > 1 is a GPU-load multiplier for benchmarking.
        for (verts, color) in out.halo.iter().chain(out.fill.iter()).map(|(c, v)| (v, *c)) {
            if verts.is_empty() {
                continue;
            }
            let st = point(0., 1.);
            let mut path = Path::new(point(px(verts[0].0), px(verts[0].1)));
            let (mut min_x, mut max_x, mut min_y, mut max_y) = (
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
            );
            path.vertices.reserve(verts.len());
            for &(x, y) in verts.iter() {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                path.vertices.push(PathVertex {
                    xy_position: point(px(x), px(y)),
                    st_position: st,
                    content_mask: Default::default(),
                });
            }
            path.bounds = Bounds {
                origin: point(px(min_x), px(min_y)),
                size: size(px(max_x - min_x), px(max_y - min_y)),
            };
            for _ in 1..repeat {
                window.paint_path(path.clone(), rgba(color));
            }
            window.paint_path(path, rgba(color));
        }
        crate::frame_stats::lap("linelabels.paint", fs_phase);
    }

    /// Street-name label triangles for the current view with no point labels
    /// in the way: candidates, placement and emission in one call. For
    /// `examples/perf_bench.rs`, which has no window.
    pub fn line_label_frame(
        &self,
        viewport: &Viewport,
        bounds: Bounds<Pixels>,
    ) -> crate::layers::line_labels::FrameOut {
        use crate::layers::line_labels::FrameOut;
        let mut out = FrameOut::default();
        let zoom = viewport.zoom_level();
        let cands = self.line_label_candidates(viewport, zoom);
        let proj = viewport.projector();
        let origin = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let view = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        self.render
            .line_labels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .frame(
                &cands,
                zoom,
                |mx, my| proj.to_screen(mx, my),
                origin,
                view,
                &mut out,
            );
        out
    }
}

/// The tilted view street names are placed and drawn for, or `None` on the
/// flat (possibly turned) map, where they keep their screen-space layout.
fn line_tilt(viewport: &Viewport) -> Option<crate::layers::line_labels::Tilt> {
    (viewport.pitch() > 0.0).then(|| crate::layers::line_labels::Tilt {
        proj: viewport.projector(),
    })
}

/// The [`labels::Item`] of a selected or hovered feature whose text placement
/// dropped, centred on the origin so its text box is an offset from wherever
/// the feature is drawn (see [`paint_forced`]). `marker_r` is the radius of the
/// marker drawn there.
fn forced_item(
    key: labels::Key,
    marker_r: f32,
    (w, h): (f32, f32),
    anchor: labels::Anchor,
    priority: labels::LabelPriority,
) -> labels::Item {
    labels::Item {
        key,
        center: (0.0, 0.0),
        marker_r,
        icon_r: None,
        text: Some((w, h, anchor)),
        priority: priority.with_forced(true),
    }
}

/// Paint a forced item's text at `at`, collision ignored.
fn paint_forced(
    window: &mut Window,
    at: Point<Pixels>,
    item: &labels::Item,
    mut t: labels::PlacedText,
) {
    let Some((_, r)) = item.forced_text_rect() else {
        return;
    };
    (t.dx, t.dy) = (r.x0, r.y0);
    labels::paint_text(
        window,
        &t,
        point(at.x + px(t.dx), at.y + px(t.dy)),
        1.0,
        labels::HaloMode::Offsets,
    );
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it carries `gpui::test`, which shadows `#[test]`.
    use crate::layers::osm_layer::OsmLayer;
    use crate::layers::LayerId;

    #[test]
    fn a_bench_action_changes_the_placement_key_of_that_layer_only() {
        let a = OsmLayer::new(LayerId(1));
        let b = OsmLayer::new(LayerId(2));
        let key = |l: &OsmLayer| {
            let t = l.render.label_cache.lock().unwrap().tuning;
            l.label_sheet_id(&t)
        };
        let before = key(&a);
        a.set_label_bench("on halo=none").unwrap();
        assert_ne!(key(&a), before);
        assert_eq!(key(&b), before, "the other layer is untouched");
        assert_eq!(
            a.render.label_cache.lock().unwrap().tuning.bench.halo,
            crate::layers::line_labels::MeshHalo::None
        );
        assert_eq!(
            b.render.label_cache.lock().unwrap().tuning.bench,
            crate::layers::line_labels::BenchKnobs::default()
        );
        assert!(a.set_label_bench("halo=wat").is_err());
    }

    /// A panic while the line-label cache was held must not leave every later
    /// frame without street names.
    #[test]
    fn street_names_are_still_placed_after_the_line_label_cache_is_poisoned() {
        use crate::coordinates::LatLon;
        use crate::ids::{NodeId, WayId};
        use crate::osm::{OsmData, OsmNode, OsmWay};
        use crate::tags::Tags;
        use crate::viewport::Viewport;
        use gpui::{point, px, size, Bounds};
        use std::sync::Arc;

        let nodes = (0..=16i64)
            .map(|i| {
                let n = OsmNode {
                    id: NodeId(i + 1),
                    lat: 40.0,
                    lon: -74.002 + i as f64 * 0.00025,
                    tags: Tags::new(),
                    version: 1,
                };
                (n.id, n)
            })
            .collect();
        let mut tags = Tags::new();
        tags.insert("highway", "residential");
        tags.insert("name", "Main Street");
        let way = OsmWay {
            id: WayId(1),
            nodes: (1..=17).map(NodeId).collect(),
            tags,
            version: 1,
        };
        let data = Arc::new(OsmData {
            nodes,
            ways: [(way.id, way)].into_iter().collect(),
            relations: Vec::new(),
            bounds: Vec::new(),
        });
        let layer = OsmLayer::new_with_data(LayerId(1), "streets", data);
        let vp = Viewport::new(LatLon::new(40.0, -74.0), 17.0, size(px(1600.0), px(1000.0)));
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1600.0), px(1000.0)),
        };
        assert!(layer.line_label_frame(&vp, bounds).labels > 0);

        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = layer.render.line_labels.lock().unwrap();
            panic!("poison the line-label cache");
        }));
        assert!(poisoned.is_err());
        assert!(layer.render.line_labels.is_poisoned());
        assert!(layer.line_label_frame(&vp, bounds).labels > 0);
    }
}
