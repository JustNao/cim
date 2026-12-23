//! The Media manager: one row per media (visibility, sync, Scale, Control),
//! reordered by dragging the handle (§9).

use super::*;

/// The media rows the list shows before it scrolls, until its height is
/// dragged.
const MANAGER_ROWS: f32 = 10.0;
/// The Media manager window's id.
pub(in crate::app) const MANAGER_WINDOW: &str = "manager_window";
/// The resize strip along the window's bottom edge.
const GRIP_H: f32 = 6.0;

/// Where the list's row metrics are kept from frame to frame: the height
/// above the first media row (titles, the "all" row) and a row's pitch.
fn row_metrics_id() -> Id {
    Id::unique("manager_row_metrics")
}

impl CimApp {
    pub(in crate::app) fn draw_manager(&mut self, ctx: &egui::Context) {
        let mut open = self.show_manager;
        let shared_view = self.shared_view;
        let shown: Vec<usize> = (0..self.panes.len()).map(|i| self.frame_disp(i)).collect();
        let shared_visual = self.shared_visual;
        let shared_rotation = self.shared_rotation;
        let shared_flip = self.shared_flip;

        // Row drag-to-reorder (live, see `util::shift_shapes`): rows collects
        // each media row's top and the shapes it painted, so the rows can be
        // shown where the drop would put them; do_move carries the resolved
        // (from, to) out to be applied after the window closes.
        let mut rows: Vec<Row> = Vec::new();
        let mut rows_bottom = 0.0;
        let mut do_move: Option<(usize, usize)> = None;

        let mut dock = self.dock(ctx, PanelKind::Manager, t!("manager.title"));
        egui::Window::new(t!("manager.title"))
            .id(Id::unique(MANAGER_WINDOW))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, 560.0))
            // Width stays user-resizable; the height follows the list, which
            // asks for `MANAGER_ROWS` rows (or the height dragged on its bottom
            // edge, below) — a window resizable that way would keep whatever
            // height it was left at, and the list could only fit in it.
            .resizable([true, false])
            .default_width(560.0)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                if self.panes.is_empty() {
                    ui.label(t!("manager.empty"));
                    return;
                }

                // `MANAGER_ROWS` rows (by last frame's measures), or the height
                // dragged, capped at ~the screen height; a shorter list takes
                // just its rows. Asked for as the least height it scrolls at:
                // the list then grows the window to it rather than fitting in
                // the height the window had.
                let max_h = ctx.content_rect().height() * 0.85;
                let (lead, pitch) = ctx
                    .data(|d| d.get_temp::<(f32, f32)>(row_metrics_id()))
                    .unwrap_or((52.0, 26.0));
                let list_h = self
                    .manager_list_h
                    .unwrap_or(lead + MANAGER_ROWS * pitch)
                    .clamp(lead + pitch, max_h.max(lead + pitch));
                // A solid (not floating) bar: once the list overflows it takes
                // its own strip instead of covering the rows' close "✖" column.
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                let mut list_top = 0.0;
                let scroll = egui::ScrollArea::vertical()
                    .max_height(list_h)
                    .min_scrolled_height(list_h)
                    .show(ui, |ui| {
                        list_top = ui.cursor().top();
                        egui::Grid::new("media_table")
                            .num_columns(8)
                            .striped(true)
                            .spacing([10.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(t!("manager.col_show"));
                                ui.label("#");
                                ui.label(t!("manager.col_name"));
                                ui.label(t!("manager.col_frames"));
                                ui.label(t!("manager.col_single"));
                                ui.label(t!("manager.col_ab"));
                                ui.label(t!("manager.col_sync"))
                                    .on_hover_text(t!("manager.col_sync_hover"));
                                ui.label("");
                                ui.end_row();

                                // Aggregate row: each toggle here drives the matching
                                // column for every media below it. Single / A / B are
                                // single-target selectors, so they get no aggregate.
                                {
                                    let mut all_vis = self.panes.iter().all(|p| p.visible);
                                    if ui
                                        .checkbox(&mut all_vis, "")
                                        .on_hover_text(t!("manager.show_all_hover"))
                                        .changed()
                                    {
                                        for p in &mut self.panes {
                                            p.visible = all_vis;
                                        }
                                    }
                                    ui.label("");
                                    ui.strong(t!("manager.all"));
                                    ui.label("");
                                    ui.label(""); // Single
                                    ui.label(""); // A / B
                                    ui.horizontal(|ui| {
                                        let mut all_pos = self.panes.iter().all(|p| p.sync_spatial);
                                        if ui
                                            .checkbox(&mut all_pos, t!("manager.sync_pos"))
                                            .changed()
                                        {
                                            for p in &mut self.panes {
                                                if !all_pos && p.sync_spatial {
                                                    p.transform = shared_view;
                                                }
                                                p.sync_spatial = all_pos;
                                            }
                                        }
                                        let mut all_time =
                                            self.panes.iter().all(|p| p.sync_temporal);
                                        if ui
                                            .checkbox(&mut all_time, t!("manager.sync_time"))
                                            .changed()
                                        {
                                            for (p, &shown) in self.panes.iter_mut().zip(&shown) {
                                                if !all_time && p.sync_temporal {
                                                    p.frame = shown;
                                                }
                                                p.sync_temporal = all_time;
                                            }
                                        }
                                        // Visualization sync: share tone / details /
                                        // overlay across all panes.
                                        let mut all_ts = self.panes.iter().all(|p| p.sync_tone);
                                        if ui
                                            .checkbox(&mut all_ts, t!("manager.sync_visu"))
                                            .on_hover_text(t!("manager.sync_visu_all_hover"))
                                            .changed()
                                        {
                                            for p in &mut self.panes {
                                                if p.sync_tone == all_ts {
                                                    continue;
                                                }
                                                if !all_ts {
                                                    p.visual = shared_visual;
                                                }
                                                p.sync_tone = all_ts;
                                                p.overlay_tex = None; // tone re-renders via tone_sig
                                            }
                                        }
                                        // Geometry sync: share rotation across all panes.
                                        let mut all_geom =
                                            self.panes.iter().all(|p| p.sync_geometry);
                                        if ui
                                            .checkbox(&mut all_geom, t!("manager.sync_geom"))
                                            .on_hover_text(t!("manager.sync_geom_all_hover"))
                                            .changed()
                                        {
                                            for p in &mut self.panes {
                                                if p.sync_geometry == all_geom {
                                                    continue;
                                                }
                                                if !all_geom {
                                                    p.rotation = shared_rotation;
                                                    p.flip = shared_flip;
                                                }
                                                p.sync_geometry = all_geom;
                                            }
                                        }
                                        // Scale every media to the Control's size at
                                        // once. The Control never scales, so "all"
                                        // means every other pane; nothing to do with
                                        // a single media.
                                        let control = self.control;
                                        let others = || {
                                            self.panes
                                                .iter()
                                                .enumerate()
                                                .filter(move |&(i, _)| i != control)
                                        };
                                        let any_other = others().next().is_some();
                                        let all_scale = any_other && others().all(|(_, p)| p.scale);
                                        let [w, h] = self.panes[control].media.native_size();
                                        if ui
                                            .add_enabled(
                                                any_other,
                                                Toggle::new(all_scale, t!("manager.scale")),
                                            )
                                            .on_hover_text(t!(
                                                "manager.scale_all_hover",
                                                w = w,
                                                h = h
                                            ))
                                            .clicked()
                                        {
                                            for (i, p) in self.panes.iter_mut().enumerate() {
                                                if i != control {
                                                    p.scale = !all_scale;
                                                }
                                            }
                                        }
                                    });
                                    if ui
                                        .button(t!("manager.reload"))
                                        .on_hover_text(self.hover_for(
                                            Action::ReloadAll,
                                            &t!("manager.reload_all_hover"),
                                        ))
                                        .clicked()
                                    {
                                        self.deferred.push(Deferred::ReloadAll);
                                    }
                                    ui.end_row();
                                }

                                let mut to_remove = None;
                                let mut to_reload = None;
                                for i in 0..self.panes.len() {
                                    let row_top = ui.cursor().top();
                                    let row_start = shapes_mark(ui);
                                    let count = self.panes[i].media.frame_count();
                                    let resident = self.panes[i].media.resident_count();

                                    if ui.checkbox(&mut self.panes[i].visible, "").changed()
                                        && !self.panes[i].visible
                                    {
                                        self.reselect_if_hidden();
                                    }

                                    // The index doubles as a drag handle: grab the
                                    // ⠿ grip to reorder the media list.
                                    let handle = ui
                                        .add(
                                            egui::Label::new(
                                                egui::RichText::new(format!("⠿ {}", i + 1))
                                                    .monospace(),
                                            )
                                            .selectable(false) // drag it, don't select the text
                                            .sense(Sense::drag()),
                                        )
                                        .on_hover_text(t!("manager.drag_hover"));
                                    if handle.hovered() || self.manager_drag == Some(i) {
                                        ctx.set_cursor_icon(egui::CursorIcon::Grab);
                                    }
                                    if handle.drag_started() {
                                        self.manager_drag = Some(i);
                                        self.manager_grab = ctx
                                            .pointer_interact_pos()
                                            .map_or(0.0, |p| p.y - row_top);
                                    }

                                    let name = self.pane_name(i);
                                    ui.add(egui::Label::new(name).selectable(true));

                                    if count > 1 {
                                        ui.monospace(format!("{count}  ({resident}◈)"));
                                    } else {
                                        ui.monospace(t!("manager.still"));
                                    }

                                    if ui
                                        .selectable_label(self.current == i, "▢")
                                        .on_hover_text(self.hover_for(
                                            Action::SelectMedia(i),
                                            &t!("manager.single_hover"),
                                        ))
                                        .clicked()
                                    {
                                        self.focus_media(i);
                                        self.mode = Mode::Single;
                                    }

                                    ui.horizontal(|ui| {
                                        if ui.selectable_label(self.slot_a == i, "A").clicked() {
                                            self.slot_a = i;
                                        }
                                        if ui.selectable_label(self.slot_b == i, "B").clicked() {
                                            self.slot_b = i;
                                        }
                                    });

                                    ui.horizontal(|ui| {
                                        let mut ss = self.panes[i].sync_spatial;
                                        if ui.checkbox(&mut ss, t!("manager.sync_pos")).changed() {
                                            if !ss {
                                                self.panes[i].transform = shared_view;
                                            }
                                            self.panes[i].sync_spatial = ss;
                                        }
                                        let mut st = self.panes[i].sync_temporal;
                                        if ui.checkbox(&mut st, t!("manager.sync_time")).changed() {
                                            if !st {
                                                self.panes[i].frame = shown[i];
                                            }
                                            self.panes[i].sync_temporal = st;
                                        }
                                        // Visualization sync: this pane follows the
                                        // shared tone / details / overlay. Toggling off
                                        // keeps its look.
                                        let mut ts = self.panes[i].sync_tone;
                                        if ui
                                            .checkbox(&mut ts, t!("manager.sync_visu"))
                                            .on_hover_text(t!("manager.sync_visu_hover"))
                                            .changed()
                                        {
                                            self.set_sync_tone(i, ts);
                                        }
                                        // Geometry sync: this pane follows the shared
                                        // rotation. Toggling off keeps its angle.
                                        let mut gs = self.panes[i].sync_geometry;
                                        if ui
                                            .checkbox(&mut gs, t!("manager.sync_geom"))
                                            .on_hover_text(t!("manager.sync_geom_hover"))
                                            .changed()
                                        {
                                            self.set_sync_geometry(i, gs);
                                        }
                                        // Scale: show this media nearest-resampled
                                        // to the Control's size (`sync_scales` applies
                                        // it). Meaningless on the Control itself.
                                        let is_control = self.control == i;
                                        let scale_hover = if is_control {
                                            t!("manager.scale_control_hover")
                                        } else {
                                            let [w, h] =
                                                self.panes[self.control].media.native_size();
                                            t!("manager.scale_hover", w = w, h = h)
                                        };
                                        let scale_on = self.panes[i].scale && !is_control;
                                        if ui
                                            .add_enabled(
                                                !is_control,
                                                Toggle::new(scale_on, t!("manager.scale")),
                                            )
                                            .on_hover_text(scale_hover.clone())
                                            .on_disabled_hover_text(scale_hover)
                                            .clicked()
                                        {
                                            self.panes[i].scale = !self.panes[i].scale;
                                        }
                                        // The Control pane is the shared clip-bounds
                                        // source (any media) and, when it's a sequence,
                                        // also drives the timeline / loop.
                                        if ui
                                            .add(Toggle::new(
                                                self.control == i,
                                                t!("manager.control"),
                                            ))
                                            .on_hover_text(t!("manager.control_hover"))
                                            .clicked()
                                            && self.control != i
                                        {
                                            let old_loop = self.loop_control();
                                            self.control = i;
                                            // A loop sub-range belongs to a specific
                                            // sequence; drop it only if the loop-driving
                                            // sequence actually changed (picking a still
                                            // as Control leaves the loop untouched).
                                            if self.loop_control() != old_loop {
                                                self.playback.loop_range = None;
                                            }
                                        }
                                    });

                                    ui.horizontal(|ui| {
                                        if ui
                                            .button(t!("manager.reload"))
                                            .on_hover_text(t!("manager.reload_hover"))
                                            .clicked()
                                        {
                                            to_reload = Some(i);
                                        }
                                        if ui.button("×").clicked() {
                                            to_remove = Some(i);
                                        }
                                    });
                                    // Marked before `end_row`, which paints the
                                    // *next* row's stripe: the stripes stay put,
                                    // as the slots the rows move between.
                                    rows.push(Row {
                                        id: self.panes[i].id,
                                        top: row_top,
                                        start: row_start,
                                        end: shapes_mark(ui),
                                    });
                                    ui.end_row();
                                }
                                rows_bottom = ui.cursor().top();
                                if let Some(first) = rows.first() {
                                    let n = rows.len() as f32;
                                    let metrics =
                                        (first.top - list_top, (rows_bottom - first.top) / n);
                                    ctx.data_mut(|d| d.insert_temp(row_metrics_id(), metrics));
                                }

                                if let Some(i) = to_remove {
                                    self.deferred.push(Deferred::Remove(i));
                                }
                                if let Some(i) = to_reload {
                                    self.deferred.push(Deferred::Reload(i));
                                }
                            });
                    });

                // The window's bottom edge resizes the list (the window's own
                // edge can't: its height follows the list). A double-click
                // gives the automatic height back.
                let (_, grip) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), GRIP_H),
                    egui::Sense::click_and_drag(),
                );
                if grip.hovered() || grip.dragged() {
                    ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
                }
                if grip.double_clicked() {
                    self.manager_list_h = None;
                } else if grip.dragged() {
                    let shown = scroll.inner_rect.height();
                    let most = scroll.content_size.y.min(max_h).max(lead + pitch);
                    let h = self.manager_list_h.unwrap_or(shown).min(most) + grip.drag_delta().y;
                    self.manager_list_h = Some(h.clamp(lead + pitch, most));
                }

                // Live drag-reorder: while a ⠿ handle is held, the rows are
                // shown as if it were dropped — the others in the slots the drop
                // would give them, the held one under the pointer, over them —
                // and on release the move is recorded, to be applied once the
                // window closes. After it, the rows glide into place.
                let now = ctx.input(|i| i.time);
                let n = rows.len();
                let slot_top = |k: usize| rows[k].top;
                let slot_bottom = |k: usize| rows.get(k + 1).map_or(rows_bottom, |r| r.top);
                let drag = self.manager_drag.filter(|&f| f < n).and_then(|from| {
                    let p = ctx.pointer_latest_pos()?;
                    let h = slot_bottom(from) - slot_top(from);
                    let y = (p.y - self.manager_grab).clamp(slot_top(0), slot_top(n - 1));
                    let mid = y + h / 2.0;
                    let to = (0..n).rev().find(|&k| slot_top(k) <= mid).unwrap_or(0);
                    Some((from, y, to))
                });
                let glide = drag.is_some() || now < self.manager_settle;
                let layer = ui.layer_id();
                let mut lifted = None;
                for (k, row) in rows.iter().enumerate() {
                    let (target, time) = match drag {
                        Some((from, y, _)) if k == from => (y, 0.0),
                        Some((from, _, to)) => (slot_top(preview_slot(k, from, to)), GLIDE),
                        None => (row.top, if glide { GLIDE } else { 0.0 }),
                    };
                    let at = glide_to(
                        ctx,
                        Id::unique(("manager_row", row.id)),
                        Pos2::new(0.0, target),
                        time,
                    );
                    let offset = Vec2::new(0.0, at.y - row.top);
                    if drag.is_some_and(|(from, ..)| from == k) {
                        lifted = Some((row, offset));
                    } else {
                        shift_shapes(ctx, layer, row.start, row.end, offset, false);
                    }
                }
                if let Some((_, _, to)) = drag {
                    // The slot the row lands in, open under it.
                    let slot = Rect::from_x_y_ranges(
                        ui.max_rect().x_range(),
                        slot_top(to)..=slot_bottom(to),
                    );
                    reorder::paint_open_slot(ui.painter(), slot);
                }
                if let Some((row, offset)) = lifted {
                    // The held row, outlined, over everything.
                    let mark = shapes_mark(ui);
                    let band = Rect::from_x_y_ranges(
                        ui.max_rect().x_range(),
                        row.top
                            ..=rows
                                .iter()
                                .find(|r| r.top > row.top)
                                .map_or(rows_bottom, |r| r.top),
                    );
                    ui.painter().rect_filled(band, 0.0, Color32::from_gray(27));
                    let behind = shapes_mark(ui);
                    shift_shapes(ctx, layer, row.start, row.end, offset, true);
                    reorder::paint_held_outline(ui.painter(), band.translate(offset));
                    // The backing plate goes with the row, under it.
                    shift_shapes(ctx, layer, mark, behind, offset, false);
                }
                if self.manager_drag.is_some() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                    if ctx.input(|i| i.pointer.any_released()) {
                        do_move = drag.map(|(from, _, to)| (from, to));
                        self.manager_drag = None;
                        self.manager_settle = now + GLIDE as f64;
                    }
                }
            });
        self.apply_dock(dock);
        self.show_manager = open;

        if let Some((from, to)) = do_move {
            if from != to && from < self.panes.len() && to < self.panes.len() {
                let p = self.panes.remove(from);
                self.panes.insert(to, p);
                remap_move(&mut self.current, from, to);
                if let Some(p) = &mut self.pending_current {
                    remap_move(p, from, to);
                }
                remap_move(&mut self.control, from, to);
                remap_move(&mut self.slot_a, from, to);
                remap_move(&mut self.slot_b, from, to);
            }
        }
    }
}

/// One Media-manager row as laid out: its pane, its top, and the shapes it
/// painted (`util::shapes_mark`), which a drag moves.
struct Row {
    id: u64,
    top: f32,
    start: egui::layers::ShapeIdx,
    end: egui::layers::ShapeIdx,
}
