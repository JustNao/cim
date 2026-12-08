//! The **DAI** window: every column of the focused media's DAI
//! ([`crate::dai`]), searchable by fuzzy name, and the selected column over the
//! sequence — as a zoomable graph or a table — where clicking a frame index
//! jumps the timeline there.
//!
//! It tracks `current` like the Transformations panel. The columns are kept by
//! **name**, so switching to another media with the same DAI layout keeps the
//! same columns on screen, which is the usual way to compare two acquisitions.
//! Several columns can be selected (Ctrl + click): the table shows them side by
//! side, the graph stacks a lane per numeric column — each on its own y range,
//! all on one frame axis with one playhead, reordered by dragging a lane's ⠿
//! grip. A button on the divider folds the column list away. **Follow** keeps the view on the
//! current frame: the table scrolls to it, and a zoomed graph stays centred on
//! it (the whole-sequence graph needs nothing — the playhead is always in it).

use super::profile::{fmt_tick, nice_ticks};
use super::*;
use crate::dai::{ColType, Dai};
use std::sync::Arc;

/// Pixels of drag below which a right-drag is a click, not a selection.
const MIN_SELECT_PX: f32 = 4.0;
/// The narrowest x span the graph zooms to, in frames.
const MIN_SPAN: f64 = 4.0;

/// The DAI window's state.
#[derive(Default)]
pub(super) struct DaiPanel {
    pub show: bool,
    /// The column-name search field.
    query: String,
    /// The selected columns, by name (see the module docs), in the order they
    /// were picked (or the lanes were dragged into): the table's columns and
    /// the graph's lanes, top to bottom.
    columns: Vec<String>,
    /// The **Follow** toggle: keep the view on the current frame.
    follow: bool,
    /// The frame the table last scrolled to while following, so it scrolls
    /// only when the frame moves and leaves the scrollbar to the user otherwise.
    followed: Option<usize>,
    /// Table instead of graph.
    table: bool,
    /// The graph's visible frame range; `None` = the whole sequence.
    x_range: Option<(f64, f64)>,
    /// Where a range selection (right-drag, or Shift + drag) started, in frames.
    select_from: Option<f64>,
    /// The pane the range above belongs to; another pane resets it.
    pane: Option<u64>,
    /// Each graphed column as numbers per frame (NaN where it has none), keyed
    /// by what it was built from — one is rebuilt only when its key changes.
    series: Vec<(SeriesKey, Vec<f64>)>,
    /// Scroll the table to this row on its next draw.
    scroll_to: Option<usize>,
    /// The column list folded away by the divider's button: the graph or
    /// table takes the whole window.
    list_hidden: bool,
    /// The lane whose grip is being dragged to reorder the graph.
    lane_drag: Option<usize>,
}

/// The shortest a graph lane gets; more lanes than fit scroll.
const LANE_MIN_H: f32 = 70.0;
/// The gap between two lanes.
const LANE_GAP: f32 = 2.0;
/// Under the last lane, the frame axis labels.
const AXIS_H: f32 = 18.0;
/// Above a lane's data, the strip its name (and grip) and readout sit in.
const LANE_HEAD: f32 = 16.0;
/// The divider between the column list and the view: its width, and the
/// height of the fold button at its middle.
const DIVIDER_W: f32 = 12.0;
const DIVIDER_BUTTON_H: f32 = 40.0;
/// The graph's line, every lane alike: the lanes are told apart by place and
/// name, and the media palette stays meaning "this pane".
const LINE: Color32 = Color32::from_rgb(90, 160, 240);
const PLAYHEAD: Color32 = Color32::from_rgb(240, 180, 60);

#[derive(Clone, Copy, PartialEq, Eq)]
struct SeriesKey {
    pane: u64,
    dai: usize, // the `Arc<Dai>` address: a reload brings a new one
    column: usize,
    span: usize,
}

impl CimApp {
    /// Whether any pane has DAI — what shows the toolbar's **DAI** button.
    pub(super) fn any_dai(&self) -> bool {
        self.panes.iter().any(|p| p.dai.is_some())
    }

    pub(super) fn draw_dai_panel(&mut self, ctx: &egui::Context) {
        let mut open = self.dai_panel.show;
        let idx = (!self.panes.is_empty()).then(|| self.current.min(self.panes.len() - 1));
        let title = match idx {
            Some(i) => t!("dai.title", name = self.pane_name(i)).into_owned(),
            None => t!("toolbar.dai").into_owned(),
        };
        egui::Window::new(title)
            .fade_in(false)
            .fade_out(false)
            .id(egui::Id::unique("dai_panel"))
            .resizable(true)
            // Opened from the top like the other tool windows, and no taller
            // than the screen leaves room for: centred, it overflowed the bottom.
            .default_pos(window_pos(ctx, 900.0))
            .default_size(Vec2::new(
                900.0,
                (ctx.content_rect().height() * 0.6).min(480.0),
            ))
            .show_closable(ctx, &mut open, |ui| {
                let Some(i) = idx else {
                    ui.label(t!("dai.none"));
                    return;
                };
                let Some(dai) = self.panes[i].dai.clone() else {
                    ui.label(t!("dai.none"));
                    return;
                };
                if self.dai_panel.pane != Some(self.panes[i].id) {
                    self.dai_panel.pane = Some(self.panes[i].id);
                    self.dai_panel.x_range = None;
                    self.dai_panel.select_from = None;
                }
                ui.horizontal_top(|ui| {
                    let list_h = ui.available_height();
                    if !self.dai_panel.list_hidden {
                        ui.vertical(|ui| {
                            ui.set_width(240.0);
                            ui.set_min_height(list_h);
                            self.draw_dai_columns(ui, &dai);
                        });
                    }
                    if divider(ui, list_h, self.dai_panel.list_hidden) {
                        self.dai_panel.list_hidden = !self.dai_panel.list_hidden;
                    }
                    ui.vertical(|ui| self.draw_dai_column(ui, i, &dai));
                });
            });
        self.dai_panel.show = open;
    }

    /// The searchable column list.
    fn draw_dai_columns(&mut self, ui: &mut egui::Ui, dai: &Dai) {
        ui.add(
            egui::TextEdit::singleline(&mut self.dai_panel.query)
                .hint_text(t!("dai.search_hint"))
                .desired_width(f32::INFINITY),
        );
        let mut hits: Vec<(i32, usize)> = dai
            .columns
            .iter()
            .enumerate()
            .filter_map(|(k, c)| {
                Some((crate::dai::fuzzy_score(&self.dai_panel.query, &c.name)?, k))
            })
            .collect();
        // Best match first; ties keep the file's column order.
        hits.sort_by_key(|&(score, k)| (std::cmp::Reverse(score), k));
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
        egui::ScrollArea::vertical()
            .id_salt("dai_columns")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (_, k) in hits {
                    let col = &dai.columns[k];
                    let selected = self.dai_panel.columns.contains(&col.name);
                    ui.horizontal(|ui| {
                        let r = ui.selectable_label(selected, &col.name);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.weak(type_label(col.ty));
                        });
                        if r.clicked() {
                            let cols = &mut self.dai_panel.columns;
                            if ui.input(|i| i.modifiers.command) {
                                // Ctrl + click adds or removes a column.
                                match cols.iter().position(|c| *c == col.name) {
                                    Some(at) => {
                                        cols.remove(at);
                                    }
                                    None => cols.push(col.name.clone()),
                                }
                            } else {
                                *cols = vec![col.name.clone()];
                            }
                            self.dai_panel.followed = None; // re-centre on the new table
                        }
                    });
                }
            });
    }

    /// The selected columns: the view switch and the graph or table.
    fn draw_dai_column(&mut self, ui: &mut egui::Ui, i: usize, dai: &Arc<Dai>) {
        let sel: Vec<usize> = self
            .dai_panel
            .columns
            .iter()
            .filter_map(|name| dai.columns.iter().position(|c| c.name == *name))
            .collect();
        let Some(&first) = sel.first() else {
            ui.weak(t!("dai.no_column"));
            return;
        };
        // The graph has a lane per numeric column, in the selection's order.
        let lanes: Vec<usize> = sel
            .iter()
            .copied()
            .filter(|&k| dai.columns[k].ty.numeric())
            .collect();
        let span = dai.span(&self.panes[i].media).max(1);
        let numeric = !lanes.is_empty();
        let current = self.frame_disp(i);
        let graph = numeric && !self.dai_panel.table;
        ui.horizontal(|ui| {
            if sel.len() == 1 {
                let col = &dai.columns[first];
                ui.strong(&col.name);
                ui.weak(type_label(col.ty));
            } else {
                ui.strong(t!("dai.n_columns", n = sel.len()));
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
            if ui
                .add_enabled(
                    self.dai_panel.x_range.is_some(),
                    egui::Button::new(t!("dai.whole")),
                )
                .on_hover_text(t!("dai.whole_hover"))
                .clicked()
            {
                self.dai_panel.x_range = None;
            }
            if ui
                .selectable_label(self.dai_panel.follow, t!("dai.follow"))
                .on_hover_text(t!("dai.follow_hover"))
                .clicked()
            {
                self.dai_panel.follow = !self.dai_panel.follow;
                self.dai_panel.followed = None;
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
        if graph {
            let keys: Vec<SeriesKey> = lanes
                .iter()
                .map(|&k| SeriesKey {
                    pane: self.panes[i].id,
                    dai: Arc::as_ptr(dai) as usize,
                    column: k,
                    span,
                })
                .collect();
            // Keep the series still graphed, build the new ones.
            self.dai_panel.series.retain(|(k, _)| keys.contains(k));
            for key in &keys {
                if self.dai_panel.series.iter().all(|(k, _)| k != key) {
                    let media = &self.panes[i].media;
                    let values = (0..span)
                        .map(|f| {
                            dai.value(media, f, key.column)
                                .and_then(|v| v.as_f64())
                                .unwrap_or(f64::NAN)
                        })
                        .collect();
                    self.dai_panel.series.push((*key, values));
                }
            }
            let hint = if lanes.len() > 1 {
                t!("dai.plot_hint_lanes")
            } else {
                t!("dai.plot_hint")
            };
            ui.weak(hint);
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
                    self.draw_dai_graph(ui, &names, &keys, avail, span, current)
                })
                .inner;
            if let Some((from, to)) = out.reorder {
                move_column(&mut self.dai_panel.columns, names[from], names[to]);
            }
            if let Some(target) = out.jump {
                self.dai_jump(i, target);
            }
        } else if let Some(target) = self.draw_dai_table(ui, i, dai, &sel, span, current) {
            self.dai_jump(i, target);
        }
    }

    /// The graph: a lane per column, each on its own y range (its values in
    /// view), all on one frame axis over `x_range` with one playhead. Returns a
    /// clicked frame and a lane dragged by its grip onto another.
    fn draw_dai_graph(
        &mut self,
        ui: &mut egui::Ui,
        names: &[&str],
        keys: &[SeriesKey],
        avail: f32,
        span: usize,
        current: usize,
    ) -> GraphOut {
        let mut out = GraphOut::default();
        let n = keys.len().max(1);
        let need = n as f32 * LANE_MIN_H + (n - 1) as f32 * LANE_GAP + AXIS_H;
        let size = Vec2::new(ui.available_width(), avail.max(need));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let lane_h = (rect.height() - AXIS_H - (n - 1) as f32 * LANE_GAP) / n as f32;
        let (left, right) = (rect.left() + 70.0, rect.right() - 10.0);
        if right - left < 10.0 || lane_h < 2.0 * LANE_HEAD {
            return out;
        }
        // Lane `k`'s whole strip, and the part its data is drawn in.
        let lane_rect = |k: usize| {
            let top = rect.top() + k as f32 * (lane_h + LANE_GAP);
            Rect::from_min_max(
                Pos2::new(rect.left(), top),
                Pos2::new(rect.right(), top + lane_h),
            )
        };
        let plot_of = |k: usize| {
            let r = lane_rect(k);
            Rect::from_min_max(
                Pos2::new(left, r.top() + LANE_HEAD),
                Pos2::new(right, r.bottom() - 4.0),
            )
        };
        let grip_of = |k: usize| {
            Rect::from_min_size(
                Pos2::new(left, lane_rect(k).top()),
                Vec2::new(14.0, LANE_HEAD),
            )
        };
        let lane_at = |y: f32| {
            (((y - rect.top()) / (lane_h + LANE_GAP)).floor().max(0.0) as usize).min(n - 1)
        };
        let all_y = rect.top()..=lane_rect(n - 1).bottom();
        let full = (-0.5, span as f64 - 0.5);
        let (mut lo, mut hi) = self.dai_panel.x_range.unwrap_or(full);
        let px_per = |lo: f64, hi: f64| (right - left) as f64 / (hi - lo);
        let x_at = |sx: f32, lo: f64, hi: f64| lo + (sx - left) as f64 / px_per(lo, hi);
        let on_grip = |p: Pos2| n > 1 && (0..n).any(|k| grip_of(k).contains(p));

        // ---- Interaction: wheel zoom, drag pan, right / Shift drag select,
        // a grip drag reorders the lanes ----
        let shift = ui.input(|i| i.modifiers.shift);
        let hover = resp.hover_pos().filter(|p| (left..=right).contains(&p.x));
        if let Some(p) = hover {
            let d = ui.input(|i| {
                let s = raw_scroll(i);
                s.y + s.x
            });
            if d != 0.0 {
                // Following, the zoom is about the playhead it stays centred on.
                let anchor = if self.dai_panel.follow {
                    current as f64
                } else {
                    x_at(p.x, lo, hi)
                };
                let f = (-d as f64 * 0.0025).exp();
                let (a, b) =
                    clamp_range(anchor - (anchor - lo) * f, anchor + (hi - anchor) * f, span);
                (lo, hi) = (a, b);
                self.dai_panel.x_range = Some((lo, hi));
            }
        }
        let press = resp.interact_pointer_pos();
        if resp.drag_started_by(PointerButton::Primary) && !shift {
            if let Some(p) = press.filter(|&p| on_grip(p)) {
                self.dai_panel.lane_drag = Some(lane_at(p.y));
            }
        }
        let dragging_lane = self.dai_panel.lane_drag.filter(|_| resp.dragged());
        let selecting = resp.dragged_by(PointerButton::Secondary)
            || (shift && resp.dragged_by(PointerButton::Primary));
        if (resp.drag_started_by(PointerButton::Secondary)
            || (shift && resp.drag_started_by(PointerButton::Primary)))
            && press.is_some()
        {
            let p = press.unwrap_or_default();
            self.dai_panel.select_from = Some(x_at(p.x, lo, hi));
        } else if resp.dragged_by(PointerButton::Primary)
            && self.dai_panel.select_from.is_none()
            && self.dai_panel.lane_drag.is_none()
        {
            let dx = resp.drag_delta().x as f64 / px_per(lo, hi);
            if dx != 0.0 {
                self.dai_panel.follow = false; // panning away from the playhead
                (lo, hi) = clamp_range(lo - dx, hi - dx, span);
                self.dai_panel.x_range = Some((lo, hi));
            }
        }
        let pointer_x = press.map(|p| x_at(p.x, lo, hi));
        if resp.drag_stopped() {
            if let (Some(from), Some(p)) = (self.dai_panel.lane_drag.take(), press) {
                let to = lane_at(p.y);
                if to != from {
                    out.reorder = Some((from, to));
                }
            }
            if let (Some(a), Some(b)) = (self.dai_panel.select_from.take(), pointer_x) {
                if ((b - a) * px_per(lo, hi)).abs() as f32 >= MIN_SELECT_PX {
                    // Following, the selection sets the width; the playhead
                    // stays the centre.
                    let (a, b) = match self.dai_panel.follow {
                        true => {
                            let (c, half) = (current as f64, (a - b).abs() / 2.0);
                            (c - half, c + half)
                        }
                        false => (a.min(b), a.max(b)),
                    };
                    (lo, hi) = clamp_range(a, b, span);
                    self.dai_panel.x_range = Some((lo, hi));
                }
            }
        }
        if !resp.dragged() && !resp.drag_stopped() {
            self.dai_panel.lane_drag = None; // a drag that ended elsewhere
        }
        if self
            .dai_panel
            .x_range
            .is_some_and(|r| r == clamp_range(full.0, full.1, span))
        {
            self.dai_panel.x_range = None; // zoomed all the way out: the default
        }
        if resp.clicked() && !press.is_some_and(on_grip) {
            if let Some(x) = pointer_x {
                out.jump = Some((x.round().max(0.0) as usize).min(span - 1));
            }
        }

        // ---- Frames in view, the shared x axis ----
        let first = lo.ceil().max(0.0) as usize;
        let last = (hi.floor().max(0.0) as usize).min(span - 1);
        let sx = |x: f64| left + ((x - lo) * px_per(lo, hi)) as f32;
        let grid = Color32::from_gray(40);
        let axis = Color32::from_gray(150);
        let font = FontId::proportional(10.0);
        painter.rect_filled(rect, 0.0, Color32::from_gray(27));
        for k in 0..n {
            painter.rect_filled(lane_rect(k), 0.0, Color32::from_gray(16));
        }
        let xticks = nice_ticks(lo.max(0.0), hi, 8);
        for &v in &xticks.values {
            if v.fract() != 0.0 || v < lo || v > hi {
                continue; // frames are whole
            }
            let x = sx(v);
            for k in 0..n {
                let p = plot_of(k);
                painter.line_segment(
                    [Pos2::new(x, p.top()), Pos2::new(x, p.bottom())],
                    (1.0, grid),
                );
            }
            painter.text(
                Pos2::new(x, lane_rect(n - 1).bottom() + 3.0),
                Align2::CENTER_TOP,
                fmt_tick(v, xticks.step),
                font.clone(),
                axis,
            );
        }
        // The frame the readouts give: the hovered one, else the playhead's.
        let read_f = match hover.filter(|_| !selecting && dragging_lane.is_none()) {
            Some(p) => (x_at(p.x, lo, hi).round().max(0.0) as usize).min(span - 1),
            None => current.min(span - 1),
        };

        // ---- Each lane: its own y axis, the series, name and readout ----
        for (k, key) in keys.iter().enumerate() {
            let plot = plot_of(k);
            let Some((_, values)) = self.dai_panel.series.iter().find(|(s, _)| s == key) else {
                continue;
            };
            let (ymin, ymax) = y_range(&values[first.min(last)..=last]);
            let sy = |y: f64| plot.bottom() - ((y - ymin) / (ymax - ymin)) as f32 * plot.height();
            let yticks = nice_ticks(ymin, ymax, ((plot.height() / 28.0) as usize).clamp(2, 6));
            for &v in &yticks.values {
                let y = sy(v);
                if y < plot.top() - 0.5 || y > plot.bottom() + 0.5 {
                    continue;
                }
                painter.line_segment(
                    [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
                    (1.0, grid),
                );
                painter.text(
                    Pos2::new(plot.left() - 4.0, y),
                    Align2::RIGHT_CENTER,
                    fmt_tick(v, yticks.step),
                    font.clone(),
                    axis,
                );
            }
            let lane_painter = painter.with_clip_rect(plot.expand(1.0));
            draw_series(&lane_painter, plot, values, first, last, lo, hi, &sx, &sy);
            let v = values[read_f];
            if v.is_finite() && hover.is_some() && !selecting && dragging_lane.is_none() {
                painter.circle_filled(Pos2::new(sx(read_f as f64), sy(v)), 3.5, LINE);
            }
            // The head strip: grip and name at the left, the readout at the right.
            let head_y = lane_rect(k).top() + LANE_HEAD / 2.0;
            let mut name_x = plot.left() + 2.0;
            if n > 1 {
                let g = grip_of(k);
                let hot = dragging_lane == Some(k) || hover.is_some_and(|p| g.contains(p));
                painter.text(
                    g.left_center() + Vec2::new(2.0, 0.0),
                    Align2::LEFT_CENTER,
                    "⠿",
                    FontId::proportional(12.0),
                    if hot { TEXT_BUTTON_HOVER } else { axis },
                );
                name_x = g.right() + 2.0;
            }
            painter.text(
                Pos2::new(name_x, head_y),
                Align2::LEFT_CENTER,
                names[k],
                FontId::proportional(11.0),
                TEXT_DEFAULT,
            );
            let v = values[read_f];
            let text = format!(
                "#{read_f}  {}",
                if v.is_finite() {
                    crate::dai::fmt_float(v)
                } else {
                    "—".into()
                }
            );
            painter.text(
                Pos2::new(plot.right(), head_y),
                Align2::RIGHT_CENTER,
                text,
                FontId::monospace(11.0),
                TEXT_DEFAULT,
            );
        }

        // ---- Playhead, selection band, hover line, lane drop target ----
        let cur_x = sx(current as f64);
        if (left..=right).contains(&cur_x) {
            painter.line_segment(
                [
                    Pos2::new(cur_x, *all_y.start()),
                    Pos2::new(cur_x, *all_y.end()),
                ],
                (1.5, PLAYHEAD),
            );
        }
        if let (Some(a), true) = (self.dai_panel.select_from, selecting) {
            if let Some(b) = pointer_x {
                let (x0, x1) = (sx(a.min(b)), sx(a.max(b)));
                let band = Rect::from_x_y_ranges(x0.max(left)..=x1.min(right), all_y.clone());
                painter.rect_filled(
                    band,
                    0.0,
                    Color32::from_rgba_unmultiplied(120, 160, 240, 40),
                );
            }
        }
        if let Some(from) = dragging_lane {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(p) = ui.ctx().pointer_latest_pos() {
                let to = lane_at(p.y);
                painter.rect_stroke(
                    lane_rect(to).shrink(1.0),
                    0.0,
                    (1.5, if to == from { axis } else { ACCENT }),
                    egui::StrokeKind::Inside,
                );
            }
        } else if let Some(p) = hover.filter(|_| !selecting) {
            if on_grip(p) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            } else {
                let x = sx(read_f as f64);
                painter.line_segment(
                    [Pos2::new(x, *all_y.start()), Pos2::new(x, *all_y.end())],
                    (1.0, Color32::from_gray(200)),
                );
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
        out
    }

    /// The selected columns as a table — `frame | value | value …` —
    /// virtualised (only the visible rows are laid out), with the column names
    /// in a header that stays put while the rows scroll and the current frame
    /// highlighted. Many columns scroll sideways. Returns a clicked frame.
    fn draw_dai_table(
        &mut self,
        ui: &mut egui::Ui,
        i: usize,
        dai: &Dai,
        cols: &[usize],
        span: usize,
        current: usize,
    ) -> Option<usize> {
        let row_h = ui.text_style_height(&egui::TextStyle::Body).max(18.0);
        let mono = egui::TextStyle::Monospace.resolve(ui.style());
        let frame_w = ui.fonts_mut(|f| {
            f.layout_no_wrap("0000000".into(), mono.clone(), Color32::WHITE)
                .size()
                .x
        }) + 16.0;
        // Each column as wide as its name (within reason); a longer value is
        // truncated, with the whole of it on hover.
        let body = egui::TextStyle::Body.resolve(ui.style());
        let widths: Vec<f32> = cols
            .iter()
            .map(|&c| {
                let name = &dai.columns[c].name;
                let w = ui.fonts_mut(|f| {
                    f.layout_no_wrap(name.clone(), body.clone(), Color32::WHITE)
                        .size()
                        .x
                });
                (w + 16.0).clamp(90.0, 260.0)
            })
            .collect();
        let mut jump = None;
        let mut user_scrolled = false;
        let scroll_to = self.dai_panel.scroll_to.take();
        let media = &self.panes[i].media;
        egui::ScrollArea::horizontal()
            .id_salt("dai_table_h")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [frame_w, row_h],
                        egui::Label::new(egui::RichText::new(t!("dai.frame")).strong()),
                    );
                    for (&c, &w) in cols.iter().zip(&widths) {
                        let col = &dai.columns[c];
                        ui.separator();
                        ui.add_sized(
                            [w, row_h],
                            egui::Label::new(egui::RichText::new(&col.name).strong()).truncate(),
                        )
                        .on_hover_text(format!(
                            "{} ({})",
                            col.name,
                            type_label(col.ty)
                        ));
                    }
                });
                ui.separator();
                let mut area = egui::ScrollArea::vertical()
                    .id_salt("dai_table")
                    .auto_shrink([true, false]);
                if let Some(r) = scroll_to {
                    let step = row_h + ui.spacing().item_spacing.y;
                    let offset = (r as f32 * step - ui.available_height() / 2.0).max(0.0);
                    area = area.vertical_scroll_offset(offset);
                }
                let out = area.show_rows(ui, row_h, span, |ui, rows| {
                    for f in rows {
                        ui.horizontal(|ui| {
                            ui.set_height(row_h);
                            let label = egui::RichText::new(format!("{f:>7}")).monospace();
                            if ui
                                .add_sized(
                                    [frame_w, row_h],
                                    egui::Button::selectable(f == current, label),
                                )
                                .on_hover_text(t!("dai.jump_hover"))
                                .clicked()
                            {
                                jump = Some(f);
                            }
                            for (&c, &w) in cols.iter().zip(&widths) {
                                ui.separator();
                                let text = dai
                                    .value(media, f, c)
                                    .map_or_else(|| "—".into(), |v| v.display());
                                ui.add_sized(
                                    [w, row_h],
                                    egui::Label::new(egui::RichText::new(&text).monospace())
                                        .truncate(),
                                )
                                .on_hover_text(text);
                            }
                        });
                    }
                });
                // The wheel over the rows hands the scrollbar back to the user.
                user_scrolled = ui.rect_contains_pointer(out.inner_rect)
                    && ui.input(|i| raw_scroll(i).y != 0.0);
            });
        if user_scrolled {
            self.dai_panel.follow = false;
        }
        jump
    }

    /// Jump pane `i`'s timeline to `target` from the DAI window. A frame past
    /// what has been discovered is reached by **offsets** — a fast jump when the
    /// layout allows, else riding the frontier with header probes — never by
    /// decoding the frames in between.
    fn dai_jump(&mut self, i: usize, target: usize) {
        let clock = self.clock;
        let p = &mut self.panes[i];
        if target >= p.media.frame_count()
            && !p.media.at_end()
            && media::fast_jump(&mut p.media, target).is_ok()
        {
            p.media.touch(target, clock);
        }
        if i == self.transport() && self.transport_own() {
            self.transport_seek(target);
        } else if !self.panes[i].sync_temporal {
            let len = self.panes[i].media.frame_count().max(1);
            self.panes[i].frame = target.min(len - 1);
        } else {
            self.seek_to(target);
        }
    }
}

/// `[lo, hi]` kept inside the sequence and at least `MIN_SPAN` wide (or the
/// whole sequence, when that is shorter), shifted rather than squashed at an end.
fn clamp_range(lo: f64, hi: f64, span: usize) -> (f64, f64) {
    let (min, max) = (-0.5, span as f64 - 0.5);
    let full = max - min;
    let w = (hi - lo).clamp(MIN_SPAN.min(full), full);
    let mid = (lo + hi) / 2.0;
    let lo = (mid - w / 2.0).clamp(min, max - w);
    (lo, lo + w)
}

/// What a graph draw asks of its caller.
#[derive(Default)]
struct GraphOut {
    /// A frame clicked: jump there.
    jump: Option<usize>,
    /// Lane `.0` dropped on lane `.1`: move its column there.
    reorder: Option<(usize, usize)>,
}

/// The divider between the column list and the view, `h` tall, with a button
/// at its middle that folds the list away (`hidden`: brings it back). Returns
/// whether the button was clicked.
fn divider(ui: &mut egui::Ui, h: f32, hidden: bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(DIVIDER_W, h), Sense::hover());
    let painter = ui.painter_at(rect);
    let line = Color32::from_gray(60);
    painter.line_segment([rect.center_top(), rect.center_bottom()], (1.0, line));
    let button = Rect::from_center_size(rect.center(), Vec2::new(DIVIDER_W, DIVIDER_BUTTON_H));
    let resp = ui
        .interact(button, egui::Id::unique("dai_list_fold"), Sense::click())
        .on_hover_text(if hidden {
            t!("dai.list_show")
        } else {
            t!("dai.list_hide")
        });
    let (fill, ink) = if resp.hovered() {
        (BUTTON_HOVER_FILL, TEXT_BUTTON_HOVER)
    } else {
        (Color32::from_gray(50), TEXT_BUTTON)
    };
    painter.rect_filled(button, 0.0, fill);
    // A chevron towards where the list goes: left to fold, right to unfold.
    let c = button.center();
    let d = if hidden { 2.0 } else { -2.0 };
    painter.add(egui::Shape::line(
        vec![
            Pos2::new(c.x - d, c.y - 4.0),
            Pos2::new(c.x + d, c.y),
            Pos2::new(c.x - d, c.y + 4.0),
        ],
        (1.3, ink),
    ));
    resp.clicked()
}

/// A lane's y range: its finite values padded by 5 %, a flat series opened
/// to ±0.5, and 0..1 when it has none.
fn y_range(values: &[f64]) -> (f64, f64) {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &v in values {
        if v.is_finite() {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    if !lo.is_finite() {
        (0.0, 1.0)
    } else if hi <= lo {
        (lo - 0.5, hi + 0.5)
    } else {
        let pad = (hi - lo) * 0.05;
        (lo - pad, hi + pad)
    }
}

/// One lane's series over frames `first..=last`: a polyline when sparse (with
/// dots when very sparse), a min/max envelope per pixel column when there are
/// more frames than pixels.
#[allow(clippy::too_many_arguments)]
fn draw_series(
    painter: &egui::Painter,
    plot: Rect,
    values: &[f64],
    first: usize,
    last: usize,
    lo: f64,
    hi: f64,
    sx: &dyn Fn(f64) -> f32,
    sy: &dyn Fn(f64) -> f32,
) {
    let x_at = |px: f32| lo + (px - plot.left()) as f64 * (hi - lo) / plot.width() as f64;
    let n = last + 1 - first.min(last + 1);
    if n as f32 > plot.width() * 1.5 {
        let cols = plot.width().floor() as usize;
        for c in 0..cols {
            let a = x_at(plot.left() + c as f32).ceil().max(first as f64) as usize;
            let b = (x_at(plot.left() + c as f32 + 1.0).ceil() as usize).min(last + 1);
            let (mut mn, mut mx) = (f64::INFINITY, f64::NEG_INFINITY);
            for &v in values.get(a..b).unwrap_or(&[]) {
                if v.is_finite() {
                    mn = mn.min(v);
                    mx = mx.max(v);
                }
            }
            if mn.is_finite() {
                let x = plot.left() + c as f32 + 0.5;
                painter.line_segment(
                    [Pos2::new(x, sy(mx) - 0.5), Pos2::new(x, sy(mn) + 0.5)],
                    (1.0, LINE),
                );
            }
        }
    } else {
        let mut run: Vec<Pos2> = Vec::new();
        let flush = |run: &mut Vec<Pos2>| {
            if run.len() > 1 {
                painter.add(egui::Shape::line(std::mem::take(run), (1.5, LINE)));
            } else {
                run.clear();
            }
        };
        let dots = (n as f32) < plot.width() / 6.0;
        for (f, &v) in values.iter().enumerate().take(last + 1).skip(first) {
            if v.is_finite() {
                let p = Pos2::new(sx(f as f64), sy(v));
                if dots {
                    painter.circle_filled(p, 2.5, LINE);
                }
                run.push(p);
            } else {
                flush(&mut run);
            }
        }
        flush(&mut run);
    }
}

/// Move column `from` to where `to` is in the selection: before it when
/// moving up, after it when moving down — the dropped lane takes the place
/// of the one it was dropped on.
fn move_column(cols: &mut Vec<String>, from: &str, to: &str) {
    let (Some(a), Some(b)) = (
        cols.iter().position(|c| c == from),
        cols.iter().position(|c| c == to),
    ) else {
        return;
    };
    let item = cols.remove(a);
    cols.insert(b, item);
}

fn type_label(ty: ColType) -> std::borrow::Cow<'static, str> {
    match ty {
        ColType::Int => t!("dai.type_int"),
        ColType::Float => t!("dai.type_float"),
        ColType::Text => t!("dai.type_text"),
        ColType::Empty => t!("dai.type_empty"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_graph_range_stays_inside_the_sequence() {
        assert_eq!(clamp_range(-50.0, 20.0, 100), (-0.5, 69.5)); // shifted, not squashed
        assert_eq!(clamp_range(90.0, 200.0, 100), (-0.5, 99.5)); // capped at the whole
        assert_eq!(clamp_range(90.0, 110.0, 100), (79.5, 99.5));
        assert_eq!(clamp_range(10.0, 10.5, 100), (8.25, 12.25)); // MIN_SPAN wide
        assert_eq!(clamp_range(-1e9, 1e9, 100), (-0.5, 99.5));
        assert_eq!(clamp_range(0.0, 1.0, 2), (-0.5, 1.5)); // shorter than MIN_SPAN
    }

    #[test]
    fn a_dropped_lane_takes_the_place_of_the_one_it_lands_on() {
        let cols = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut c = cols(&["a", "b", "c", "d"]);
        move_column(&mut c, "a", "c"); // down: after c
        assert_eq!(c, cols(&["b", "c", "a", "d"]));
        move_column(&mut c, "d", "b"); // up: before b
        assert_eq!(c, cols(&["d", "b", "c", "a"]));
        move_column(&mut c, "x", "b"); // gone meanwhile: nothing moves
        assert_eq!(c, cols(&["d", "b", "c", "a"]));
    }

    #[test]
    fn a_lane_range_pads_and_survives_flat_or_empty_series() {
        assert_eq!(y_range(&[f64::NAN]), (0.0, 1.0));
        assert_eq!(y_range(&[2.0, 2.0]), (1.5, 2.5));
        let (lo, hi) = y_range(&[0.0, f64::NAN, 10.0]);
        assert!((lo + 0.5).abs() < 1e-12 && (hi - 10.5).abs() < 1e-12);
    }
}
