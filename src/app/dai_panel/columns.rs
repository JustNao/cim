//! The DAI window's column list (search, preview / pin) and the column
//! picker for the camera rotation.

use super::*;

impl CimApp {
    /// The searchable column list: a click previews a column, Ctrl + click,
    /// a double-click or its pin pins it. In the search field Up / Down move
    /// the preview along the list, Enter previews the best match and
    /// Ctrl + Enter pins it.
    pub(super) fn draw_dai_columns(&mut self, ui: &mut egui::Ui, dai: &Dai) {
        // The field, with a cross at its far right, inside it, that clears
        // it (shown while there is something to clear).
        const CROSS: f32 = 20.0;
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.dai_panel.query)
                .hint_text(t!("dai.search_hint"))
                .desired_width(f32::INFINITY)
                .margin(egui::Margin {
                    left: 4,
                    right: CROSS as i8,
                    top: 2,
                    bottom: 2,
                }),
        );
        let field = field.on_hover_text(t!("dai.search_hover"));
        if !self.dai_panel.query.is_empty() {
            let cross = Rect::from_min_max(
                Pos2::new(field.rect.right() - CROSS, field.rect.top()),
                field.rect.right_bottom(),
            );
            if ui
                .put(cross, close_button)
                .on_hover_text(t!("dai.clear_search"))
                .clicked()
            {
                self.dai_panel.query.clear();
                field.request_focus();
            }
        }
        let key = (self.dai_panel.query.clone(), dai.uid);
        let hits = match &self.dai_panel.hits {
            Some((k, hits)) if *k == key => hits.clone(),
            _ => {
                let names = dai.columns.iter().map(|c| c.name.as_str());
                let hits = crate::dai::fuzzy_rank(&key.0, names);
                self.dai_panel.hits = Some((key, hits.clone()));
                hits
            }
        };
        self.search_keys(ui, &field, dai, &hits);
        ui.weak(t!("dai.multi_hint"));
        // The count's hover names the DAI file(s) the columns come from.
        let files: Vec<String> = dai
            .tables
            .iter()
            .filter_map(|t| t.path.file_name()?.to_str().map(String::from))
            .collect();
        ui.weak(t!(
            "dai.columns",
            shown = hits.len(),
            total = dai.columns.len()
        ))
        .on_hover_text(files.join("\n"));
        // Only the rows in view are laid out: a DAI may have thousands of columns.
        let row_h = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt("dai_columns")
            .auto_shrink([false, false])
            .show_rows(ui, row_h, hits.len(), |ui, rows| {
                for &(_, k) in &hits[rows] {
                    let col = &dai.columns[k];
                    let pinned = self.dai_panel.columns.contains(&col.name);
                    let preview = self.dai_panel.preview.as_ref() == Some(&col.name);
                    ui.horizontal(|ui| {
                        // The preview's fill, under its row.
                        let bg = ui.painter().add(egui::Shape::Noop);
                        let mut name = egui::RichText::new(&col.name);
                        if preview {
                            name = name.italics();
                        }
                        let r = ui
                            .scope(|ui| {
                                // The previewed row keeps its own look under the
                                // pointer: no hover fill, frame or brighter text.
                                if preview {
                                    let w = &mut ui.visuals_mut().widgets;
                                    for state in [&mut w.hovered, &mut w.active] {
                                        state.weak_bg_fill = Color32::TRANSPARENT;
                                        state.bg_fill = Color32::TRANSPARENT;
                                        state.bg_stroke = Stroke::NONE;
                                        state.fg_stroke = w.inactive.fg_stroke;
                                    }
                                }
                                ui.selectable_label(pinned, name)
                            })
                            .inner;
                        let mut pin = false;
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            pin = pin_button(ui, pinned, preview)
                                .on_hover_text(if pinned {
                                    t!("dai.unpin_hover")
                                } else {
                                    t!("dai.pin_hover")
                                })
                                .clicked();
                            ui.weak(type_label(col.ty));
                        });
                        if preview {
                            let row = r.rect.with_max_x(ui.max_rect().right());
                            ui.painter()
                                .set(bg, egui::Shape::rect_filled(row, 0.0, ROW_PREVIEW));
                            dashed_rect(ui.painter(), row.shrink(0.5), PREVIEW_LINE);
                        }
                        let ctrl = ui.input(|i| i.modifiers.command);
                        let panel = &mut self.dai_panel;
                        if pin {
                            panel.toggle_pin(&col.name);
                        } else if r.double_clicked() {
                            panel.pin(&col.name);
                        } else if r.clicked() {
                            panel.click(&col.name, ctrl);
                            panel.followed = None; // re-centre on the new table
                        }
                    });
                }
            });
    }

    /// The search field's keys: Up / Down move the preview along the listed
    /// columns (past the pinned ones), Enter previews the best match and
    /// Ctrl + Enter pins it, the field keeping the focus.
    pub(super) fn search_keys(
        &mut self,
        ui: &mut egui::Ui,
        field: &egui::Response,
        dai: &Dai,
        hits: &[(i32, usize)],
    ) {
        let names: Vec<&str> = hits
            .iter()
            .map(|&(_, k)| dai.columns[k].name.as_str())
            .collect();
        if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            if let Some(&best) = names.first() {
                if ui.input(|i| i.modifiers.command) {
                    self.dai_panel.pin(best);
                } else {
                    self.dai_panel.show(best);
                }
                self.dai_panel.followed = None;
            }
            field.request_focus();
            return;
        }
        if !field.has_focus() {
            return;
        }
        let (down, up) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            )
        });
        if down == up {
            return;
        }
        let free: Vec<&str> = names
            .into_iter()
            .filter(|n| !self.dai_panel.columns.iter().any(|c| c == n))
            .collect();
        let at =
            (self.dai_panel.preview.as_deref()).and_then(|p| free.iter().position(|n| *n == p));
        let next = match (at, down) {
            (None, true) => free.first(),
            (None, false) => free.last(),
            (Some(a), true) => free.get(a + 1),
            (Some(a), false) => a.checked_sub(1).and_then(|a| free.get(a)),
        };
        if let Some(n) = next {
            self.dai_panel.show(n);
            self.dai_panel.followed = None;
        }
    }

    /// The selected columns: the view switch and the graph or table.
    pub(super) fn draw_dai_column(&mut self, ui: &mut egui::Ui, i: usize, dai: &Arc<Dai>) {
        // The pinned columns, then the preview.
        let find = |name: &String| dai.columns.iter().position(|c| c.name == *name);
        let mut sel: Vec<usize> = self.dai_panel.columns.iter().filter_map(find).collect();
        let preview = self.dai_panel.preview.as_ref().and_then(find);
        sel.extend(preview);
        let Some(&first) = sel.first() else {
            ui.weak(t!("dai.no_column"));
            return;
        };
        // The graph has a lane per numeric or text (categorical) column, in
        // the selection's order.
        let lanes: Vec<usize> = sel
            .iter()
            .copied()
            .filter(|&k| dai.columns[k].ty.numeric() || dai.columns[k].ty == ColType::Text)
            .collect();
        let span = dai.span(&self.panes[i].media).max(1);
        let numeric = !lanes.is_empty();
        let current = self.frame_disp(i);
        let graph = numeric && !self.dai_panel.table;
        // Beside the filter the view may be narrow: what the filter tells
        // already (the columns, how many frames pass) is left out, and the
        // reset goes to a second row when it still has no room.
        let alone = !self.dai_panel.filter_open;
        ui.horizontal_wrapped(|ui| {
            if alone {
                if sel.len() == 1 {
                    let col = &dai.columns[first];
                    let mut name = egui::RichText::new(&col.name).strong();
                    if preview.is_some() {
                        name = name.italics();
                    }
                    ui.label(name);
                    ui.weak(type_label(col.ty));
                } else {
                    ui.strong(t!("dai.n_columns", n = sel.len()));
                }
                ui.separator();
            }
            let pinned = !self.dai_panel.columns.is_empty();
            if ui
                .add_enabled(pinned, egui::Button::new(t!("dai.unpin_all")))
                .on_hover_text(t!("dai.unpin_all_hover"))
                .clicked()
            {
                self.dai_panel.columns.clear();
            }
            ui.separator();
            ui.add_enabled_ui(numeric, |ui| {
                if ui
                    .selectable_label(graph, t!("dai.graph"))
                    .on_disabled_hover_text(t!("dai.graph_needs_numbers"))
                    .clicked()
                {
                    self.dai_panel.table = false;
                }
            });
            if ui.selectable_label(!graph, t!("dai.table")).clicked() {
                self.dai_panel.table = true;
                self.dai_panel.followed = None;
            }
            ui.separator();
            if toggle(ui, &mut self.dai_panel.follow, t!("dai.follow"))
                .on_hover_text(t!("dai.follow_hover"))
                .changed()
            {
                self.dai_panel.followed = None;
            }
            self.filter_toggle(ui, self.panes[i].id, alone);
            // While a click past the discovered frames is riding there.
            if self.pending_seek.is_some()
                && ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(t!("dai.cancel_seek")).color(Color32::WHITE),
                        )
                        .fill(Color32::from_rgb(200, 40, 40)),
                    )
                    .on_hover_text(t!("dai.cancel_seek_hover"))
                    .clicked()
            {
                self.pending_seek = None;
                ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
            }
            // At the right end.
            let label = t!("dai.reset");
            let text = egui::WidgetText::from(label.as_ref()).into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Button,
            );
            let w = text.size().x + 2.0 * ui.spacing().button_padding.x;
            ui.add_space((ui.available_size_before_wrap().x - w).max(0.0));
            let zoomed = self.dai_panel.x_range.is_some() || !self.dai_panel.y_zoom.is_empty();
            if ui
                .add_enabled(zoomed, egui::Button::new(label))
                .on_hover_text(t!("dai.reset_hover"))
                .on_disabled_hover_text(t!("plot.zoom_hint"))
                .clicked()
            {
                self.dai_panel.x_range = None;
                self.dai_panel.y_zoom.clear();
            }
        });
        if self.dai_panel.follow {
            // A zoomed graph keeps its width and centres on the playhead.
            if let Some((lo, hi)) = self.dai_panel.x_range {
                let (c, half) = (current as f64, (hi - lo) / 2.0);
                self.dai_panel.x_range = Some(clamp_range(c - half, c + half, span));
            }
            if self.dai_panel.followed != Some(current) {
                self.dai_panel.followed = Some(current);
                self.dai_panel.scroll_to = Some(current);
            }
        }
        let pass = self.dai_filter.live(self.panes[i].id);
        if graph {
            let keys: Vec<SeriesKey> = lanes
                .iter()
                .map(|&k| SeriesKey {
                    pane: self.panes[i].id,
                    dai: dai.uid,
                    column: k,
                })
                .collect();
            // Keep the series still graphed (grown to the span), build the new ones.
            self.dai_panel.series.retain(|(k, _)| keys.contains(k));
            let media = &self.panes[i].media;
            for key in &keys {
                match self.dai_panel.series.iter_mut().find(|(k, _)| k == key) {
                    Some((_, s)) => {
                        if !s.extend(dai, media, key.column, span) {
                            *s = Series::build(dai, media, key.column, span);
                        }
                    }
                    None => {
                        let series = Series::build(dai, media, key.column, span);
                        self.dai_panel.series.push((*key, series));
                    }
                }
            }
            if lanes.len() < sel.len() {
                ui.weak(t!("dai.text_in_table"));
            }
            let names: Vec<&str> = lanes
                .iter()
                .map(|&k| dai.columns[k].name.as_str())
                .collect();
            let avail = ui.available_height().max(160.0);
            let out = egui::ScrollArea::vertical()
                .id_salt("dai_lanes")
                // The wheel zooms the graph: only the scrollbar scrolls the lanes.
                .scroll_source(egui::containers::scroll_area::ScrollSource::SCROLL_BAR)
                .auto_shrink([false, false])
                .max_height(avail)
                .show(ui, |ui| {
                    let graph = Graph {
                        names: &names,
                        keys: &keys,
                        preview: preview.and_then(|p| lanes.iter().position(|&k| k == p)),
                        pass: pass.as_deref(),
                        avail,
                        span,
                        current,
                    };
                    self.draw_dai_graph(ui, graph)
                })
                .inner;
            if let Some((from, to)) = out.reorder {
                self.dai_panel.drop_lane(&names, from, to);
            }
            if let Some(k) = out.pin {
                self.dai_panel.toggle_pin(names[k]);
            }
            if let Some(target) = out.jump {
                self.dai_jump(i, target);
            }
        } else {
            let (jump, pin) = self.draw_dai_table(
                ui,
                i,
                dai,
                &sel,
                preview.is_some(),
                pass.as_deref(),
                span,
                current,
            );
            if let Some(c) = pin {
                let name = dai.columns[c].name.clone();
                self.dai_panel.toggle_pin(&name);
            }
            if let Some(target) = jump {
                self.dai_jump(i, target);
            }
        }
    }
}

impl CimApp {
    /// The numeric DAI columns pane `i`'s camera rotation may be read from.
    pub(in crate::app) fn dai_rotation_columns(&self, i: usize) -> Vec<String> {
        self.panes[i].dai.as_ref().map_or_else(Vec::new, |d| {
            d.columns
                .iter()
                .filter(|c| c.ty.numeric())
                .map(|c| c.name.clone())
                .collect()
        })
    }

    /// The button beside **with DAI** naming the column pane `idx`'s rotation
    /// is read from; a click opens a small picker under it — a search field
    /// over the numeric columns (`dai::fuzzy_rank`) in a list a
    /// few rows tall, the default (`proprietary.yaml`'s) first.
    pub(in crate::app) fn draw_rotation_column_button(&mut self, ui: &mut egui::Ui, idx: usize) {
        let id = self.panes[idx].id;
        let default = self.panes[idx]
            .dai
            .as_ref()
            .and_then(|d| d.rotation_name().map(String::from));
        let current = super::dai::dai_column(&self.panes[idx]).map(String::from);
        let label = match (&current, &default) {
            (Some(c), _) => c.clone(),
            (None, Some(d)) => d.clone(),
            (None, None) => t!("transform.dai_column_none").into_owned(),
        };
        let open = self
            .dai_panel
            .rot_pick
            .as_ref()
            .is_some_and(|(p, _)| *p == id);
        let button = ui
            .add(egui::Button::new(ellipsize(&label, 18)).selected(open))
            .on_hover_text(t!("transform.dai_column_hover", column = label));
        if button.clicked() {
            self.dai_panel.rot_pick = (!open).then(|| (id, String::new()));
        }
        if !self
            .dai_panel
            .rot_pick
            .as_ref()
            .is_some_and(|(p, _)| *p == id)
        {
            return;
        }
        // Best match first; ties keep the file's column order.
        let columns = {
            let names = self.dai_rotation_columns(idx);
            let query = self.dai_panel.rot_pick.as_ref().map_or("", |(_, q)| q);
            crate::dai::fuzzy_rank(query, names.iter().map(String::as_str))
                .into_iter()
                .map(|(_, k)| names[k].clone())
                .collect::<Vec<_>>()
        };
        let Some((_, query)) = self.dai_panel.rot_pick.as_mut() else {
            return;
        };
        let mut pick: Option<Option<String>> = None;
        let mut close = false;
        let area = egui::Area::new(egui::Id::unique(("cim_dai_rot_pick", id)))
            .order(egui::Order::Foreground)
            .fixed_pos(button.rect.left_bottom() + Vec2::new(0.0, 2.0))
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(PICK_W);
                    let field = ui.add(
                        egui::TextEdit::singleline(query)
                            .hint_text(t!("dai.search_hint"))
                            .desired_width(PICK_W),
                    );
                    if !field.has_focus() && !field.lost_focus() {
                        field.request_focus();
                    }
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let row_h = ui.spacing().interact_size.y;
                    egui::ScrollArea::vertical()
                        .max_height(row_h * PICK_ROWS)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if query.is_empty() {
                                let text = match &default {
                                    Some(d) => t!("transform.dai_column_default", column = d),
                                    None => t!("transform.dai_column_off"),
                                };
                                if ui.selectable_label(current.is_none(), text).clicked() {
                                    pick = Some(None);
                                }
                            }
                            for name in &columns {
                                let sel = current.as_deref() == Some(name.as_str());
                                if ui.selectable_label(sel, name).clicked() {
                                    pick = Some(Some(name.clone()));
                                }
                            }
                            if columns.is_empty() {
                                ui.weak(t!("transform.dai_column_no_match"));
                            }
                        });
                    if enter && pick.is_none() {
                        // Enter takes the best match.
                        pick = columns.first().map(|c| Some(c.clone()));
                        close = true;
                    }
                });
            });
        // Escape, or a press anywhere else, closes it.
        let outside = ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !area.response.rect.contains(p) && !button.rect.contains(p))
        });
        if outside || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if let Some(c) = pick {
            // The default stays unnamed, so a file whose default column moves
            // keeps following it.
            self.panes[idx].dai_column = c.filter(|c| Some(c) != default.as_ref());
            close = true;
        }
        if close {
            self.dai_panel.rot_pick = None;
        }
    }
}

/// The previewed column's fill, in the list and the table header.
pub(super) const ROW_PREVIEW: Color32 = Color32::from_rgb(0x22, 0x2f, 0x42);

/// The previewed column's dashed outline, in the list and around its lane.
pub(super) const PREVIEW_LINE: Color32 = Color32::from_rgb(0x5a, 0xa0, 0xf0);

/// A column's pin, at the right of its row: solid when `pinned`, outlined
/// otherwise — clear on the previewed row, faint on the others.
pub(super) fn pin_button(ui: &mut egui::Ui, pinned: bool, preview: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
    let ink = if pinned {
        TEXT_BUTTON_ACTIVE
    } else if resp.hovered() {
        TEXT_BUTTON_HOVER
    } else if preview {
        PREVIEW_LINE
    } else {
        Color32::from_gray(100)
    };
    if resp.hovered() && !pinned {
        ui.painter().rect_filled(rect, 0.0, Color32::from_gray(58));
    }
    paint_pin(ui.painter(), rect.center(), pinned, ink);
    resp
}

/// A push pin centred on `c`, 14 px tall: a narrow body over a wide collar
/// (filled when `solid`), then its needle.
pub(super) fn paint_pin(p: &egui::Painter, c: Pos2, solid: bool, ink: Color32) {
    let at = |x: f32, y: f32| c + Vec2::new(x - 8.0, y - 8.0);
    let (body, collar) = (
        // overlapping the collar, so no seam shows between them
        vec![at(6.0, 1.5), at(10.0, 1.5), at(9.9, 6.2), at(6.1, 6.2)],
        vec![
            at(6.6, 5.7),
            at(9.4, 5.7),
            at(12.0, 8.3),
            at(12.0, 9.5),
            at(4.0, 9.5),
            at(4.0, 8.3),
        ],
    );
    if solid {
        p.add(egui::Shape::convex_polygon(body, ink, Stroke::NONE));
        p.add(egui::Shape::convex_polygon(collar, ink, Stroke::NONE));
    }
    let outline = vec![
        at(6.0, 1.5),
        at(10.0, 1.5),
        at(9.4, 5.7),
        at(12.0, 8.3),
        at(12.0, 9.5),
        at(4.0, 9.5),
        at(4.0, 8.3),
        at(6.6, 5.7),
    ];
    p.add(egui::Shape::closed_line(outline, Stroke::new(1.2_f32, ink)));
    p.line_segment([at(8.0, 9.5), at(8.0, 14.5)], (1.2, ink));
}

/// A 1 px dashed outline of `r`.
pub(super) fn dashed_rect(p: &egui::Painter, r: Rect, color: Color32) {
    let pts = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
        r.left_top(),
    ];
    p.extend(egui::Shape::dashed_line(
        &pts,
        Stroke::new(1.0_f32, color),
        4.0,
        3.0,
    ));
}

pub(super) fn type_label(ty: ColType) -> std::borrow::Cow<'static, str> {
    match ty {
        ColType::Int => t!("dai.type_int"),
        ColType::Float => t!("dai.type_float"),
        ColType::Text => t!("dai.type_text"),
        ColType::Empty => t!("dai.type_empty"),
    }
}

/// The rotation-column picker's width, and the rows its list shows at once.
pub(super) const PICK_W: f32 = 220.0;

pub(super) const PICK_ROWS: f32 = 6.0;
