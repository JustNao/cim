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
//! all on one frame axis with one playhead, reordered by dragging a lane by
//! its left margin (⠿). A button on the divider folds the column list away. **Follow** keeps the view on the
//! current frame: the table scrolls to it, and a zoomed graph stays centred on
//! it (the whole-sequence graph needs nothing — the playhead is always in it).

use super::plot_zoom::{clamp_to, paint_band, MIN_SELECT_PX};
use super::profile::{fmt_tick, nice_ticks};
use super::*;
use crate::dai::{ColType, Dai};
use std::sync::Arc;

/// The narrowest x span the graph zooms to, in frames.
const MIN_SPAN: f64 = 4.0;

/// The DAI window's state.
#[derive(Default)]
pub(super) struct DaiPanel {
    pub show: bool,
    /// Its OS window (`native_window`), where real windows exist.
    window: native_window::NativeWindow,
    /// Drawing in that window: its move button sits in the panel's first row,
    /// as an OS title bar can't hold it.
    native: bool,
    /// The rotation-column picker beside **with DAI**, while open: for which
    /// pane, and its search field.
    rot_pick: Option<(u64, String)>,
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
    /// Lanes whose y axis the wheel zoomed (over its labels), by column name,
    /// with the value range shown; the others fit what is in view.
    y_zoom: Vec<(String, (f64, f64))>,
    /// Each graphed column as numbers per frame (NaN where it has none), keyed
    /// by what it was built from — one is rebuilt only when its key changes.
    series: Vec<(SeriesKey, Series)>,
    /// Scroll the table to this row on its next draw.
    scroll_to: Option<usize>,
    /// The column list folded away by the divider's button: the graph or
    /// table takes the whole window.
    list_hidden: bool,
    /// The lane whose grip is being dragged to reorder the graph.
    lane_drag: Option<LaneDrag>,
    /// Until this time (`InputState::time`) the lanes glide into place: the
    /// moment after a drop. Otherwise they snap, so a resize never lags.
    lane_settle: f64,
}

/// A lane held by its grip.
#[derive(Clone, Copy)]
struct LaneDrag {
    /// Its slot when the drag began.
    from: usize,
    /// The pointer's height below the lane's top, kept while it moves.
    grab: f32,
}

/// The shortest a graph lane gets; more lanes than fit scroll.
const LANE_MIN_H: f32 = 70.0;
/// The gap between two lanes.
const LANE_GAP: f32 = 2.0;
/// Under the last lane, the frame axis labels.
const AXIS_H: f32 = 18.0;
/// Above a lane's data, the strip its name and readout sit in.
const LANE_HEAD: f32 = 16.0;
/// The divider between the column list and the view: its width, and the
/// height of the fold button at its middle.
const DIVIDER_W: f32 = 12.0;
const DIVIDER_BUTTON_H: f32 = 40.0;
/// The graph's line, every lane alike: the lanes are told apart by place and
/// name, and the media palette stays meaning "this pane".
const LINE: Color32 = Color32::from_rgb(90, 160, 240);
const PLAYHEAD: Color32 = PLAYHEAD_COL;

/// One graphed column: a number per frame (NaN where it has none) and, for a
/// text column, the categories those numbers index.
struct Series {
    values: Vec<f64>,
    /// `Some` for a text column: its categories in axis order (see
    /// [`categories`]), `values` holding each frame's index into them. Empty
    /// when it has more than [`MAX_CATEGORIES`], which aren't graphed.
    cats: Option<Vec<String>>,
}

/// The most distinct values a text column may hold to be graphed as
/// categories; past it the lane says it is in the table only.
const MAX_CATEGORIES: usize = 40;

/// Values that mean "nothing" in a categorical column — compared without
/// surrounding quotes and case — which sit at the bottom of its axis, under
/// the rest in alphabetical order.
const NULL_CATEGORIES: [&str; 6] = ["NONE", "0", "FAUX", "FALSE", "AUCUNE", "NON"];

/// Whether `s` is one of [`NULL_CATEGORIES`], quoted (`'NONE'`) or not.
fn is_null_category(s: &str) -> bool {
    let t = s.trim();
    let t = ['\'', '"']
        .iter()
        .find_map(|&q| t.strip_prefix(q).and_then(|t| t.strip_suffix(q)))
        .unwrap_or(t);
    NULL_CATEGORIES.iter().any(|n| t.eq_ignore_ascii_case(n))
}

/// A text column's categories in axis order: the distinct values sorted
/// alphabetically (case aside), the "nothing" ones ([`is_null_category`])
/// first, at 0.
fn categories<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut cats: Vec<String> = values
        .map(str::to_owned)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    cats.sort_by_key(|c| (!is_null_category(c), c.to_lowercase(), c.clone()));
    cats
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SeriesKey {
    pane: u64,
    dai: u64, // `Dai::uid`: a reload, or more of a lookup read, brings a new one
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
        // No taller than the screen leaves room for.
        let pos = window_pos(ctx, 900.0);
        let size = Vec2::new(900.0, (ctx.content_rect().height() * 0.6).min(480.0));
        // An OS window of its own, movable to another monitor, unless it was
        // moved into the view (or no real window exists: the headless runs).
        self.dai_panel.native = !ctx.embed_viewports() && !self.is_docked(PanelKind::Dai);
        if self.dai_panel.native {
            self.dai_panel.show = self.show_native_window(
                ctx,
                |app| &mut app.dai_panel.window,
                "cim dai",
                &title,
                (pos.to_vec2(), size),
                |app, ui| app.draw_dai_body(ui, idx),
            );
            return;
        }
        let mut dock = self.dock(ctx, PanelKind::Dai, title.clone());
        egui::Window::new(title)
            .fade_in(false)
            .fade_out(false)
            .id(egui::Id::unique("dai_panel"))
            .resizable(true)
            // Opened from the top like the other tool windows: centred, it
            // overflowed the bottom.
            .default_pos(pos)
            .default_size(size)
            .show_panel(ctx, &mut open, &mut dock, |ui| self.draw_dai_body(ui, idx));
        self.apply_dock(dock);
        self.dai_panel.show = open;
    }

    /// The window's content, for pane `idx`.
    fn draw_dai_body(&mut self, ui: &mut egui::Ui, idx: Option<usize>) {
        let shown = idx.and_then(|i| Some((i, self.panes[i].dai.clone()?)));
        let Some((i, dai)) = shown else {
            self.dai_note(ui, egui::RichText::new(t!("dai.none")));
            return;
        };
        if self.dai_panel.pane != Some(self.panes[i].id) {
            self.dai_panel.pane = Some(self.panes[i].id);
            self.dai_panel.x_range = None;
            self.dai_panel.y_zoom.clear();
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
    }

    /// `text` where the view would be, with the move button at the right.
    fn dai_note(&mut self, ui: &mut egui::Ui, text: egui::RichText) {
        ui.horizontal(|ui| {
            ui.label(text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.dai_move_button(ui);
            });
        });
    }

    /// The button moving the panel into the view, in its own OS window (the
    /// in-app one has it in its title bar).
    fn dai_move_button(&mut self, ui: &mut egui::Ui) {
        if self.dai_panel.native {
            self.dock_toggle_button(ui, PanelKind::Dai);
        }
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
            self.dai_note(ui, egui::RichText::new(t!("dai.no_column")).weak());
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
            if toggle(ui, &mut self.dai_panel.follow, t!("dai.follow"))
                .on_hover_text(t!("dai.follow_hover"))
                .changed()
            {
                self.dai_panel.followed = None;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.dai_move_button(ui);
                let zoomed = self.dai_panel.x_range.is_some() || !self.dai_panel.y_zoom.is_empty();
                if ui
                    .add_enabled(zoomed, egui::Button::new(t!("dai.reset")))
                    .on_hover_text(t!("dai.reset_hover"))
                    .on_disabled_hover_text(t!("plot.zoom_hint"))
                    .clicked()
                {
                    self.dai_panel.x_range = None;
                    self.dai_panel.y_zoom.clear();
                }
            });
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
                    dai: dai.uid,
                    column: k,
                    span,
                })
                .collect();
            // Keep the series still graphed, build the new ones.
            self.dai_panel.series.retain(|(k, _)| keys.contains(k));
            for key in &keys {
                if self.dai_panel.series.iter().all(|(k, _)| k != key) {
                    let media = &self.panes[i].media;
                    let series = if dai.columns[key.column].ty == ColType::Text {
                        // Each frame's text, its category's index the value.
                        let texts: Vec<Option<String>> = (0..span)
                            .map(|f| {
                                dai.value(media, f, key.column)
                                    .filter(|v| !matches!(v, crate::dai::Value::Empty))
                                    .map(|v| v.display())
                            })
                            .collect();
                        let cats = categories(texts.iter().flatten().map(String::as_str));
                        if cats.len() > MAX_CATEGORIES {
                            Series {
                                values: vec![f64::NAN; span],
                                cats: Some(Vec::new()),
                            }
                        } else {
                            let values = texts
                                .iter()
                                .map(|t| match t {
                                    Some(t) => cats.iter().position(|c| c == t).unwrap() as f64,
                                    None => f64::NAN,
                                })
                                .collect();
                            Series {
                                values,
                                cats: Some(cats),
                            }
                        }
                    } else {
                        let values = (0..span)
                            .map(|f| {
                                dai.value(media, f, key.column)
                                    .and_then(|v| v.as_f64())
                                    .unwrap_or(f64::NAN)
                            })
                            .collect();
                        Series { values, cats: None }
                    };
                    self.dai_panel.series.push((*key, series));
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
        // Slot `s`'s strip: where the `s`-th lane sits at rest.
        let slot_top = |s: usize| rect.top() + s as f32 * (lane_h + LANE_GAP);
        let slot_rect = |s: usize| {
            Rect::from_min_size(
                Pos2::new(rect.left(), slot_top(s)),
                Vec2::new(rect.width(), lane_h),
            )
        };
        let slot_at = |y: f32| {
            (((y - rect.top()) / (lane_h + LANE_GAP)).floor().max(0.0) as usize).min(n - 1)
        };
        let all_y = rect.top()..=slot_rect(n - 1).bottom();
        let full = (-0.5, span as f64 - 0.5);
        let (mut lo, mut hi) = self.dai_panel.x_range.unwrap_or(full);
        let px_per = |lo: f64, hi: f64| (right - left) as f64 / (hi - lo);
        let x_at = |sx: f32, lo: f64, hi: f64| lo + (sx - left) as f64 / px_per(lo, hi);
        // A lane's handle: the whole gutter left of its plot, under its y labels.
        let grip_in = |r: Rect| {
            Rect::from_min_max(
                Pos2::new(rect.left(), r.top()),
                Pos2::new(left - 1.0, r.bottom()),
            )
        };
        let on_grip = |p: Pos2| n > 1 && (0..n).any(|s| grip_in(slot_rect(s)).contains(p));

        // ---- Interaction: wheel zoom, drag pan, right / Shift drag select,
        // a grip drag reorders the lanes ----
        let shift = ui.input(|i| i.modifiers.shift);
        let now = ui.input(|i| i.time);
        let raw_hover = resp.hover_pos();
        let hover = raw_hover.filter(|p| (left..=right).contains(&p.x));
        let wheel = ui.input(|i| {
            let s = raw_scroll(i);
            s.y + s.x
        });
        // The wheel over a lane's y labels zooms that lane's y axis only
        // (below); over the plots and the frame axis, the frames.
        let y_wheel = raw_hover
            .filter(|p| p.x < left && wheel != 0.0 && self.dai_panel.lane_drag.is_none())
            .map(|p| (slot_at(p.y), p.y));
        if let Some(p) = hover {
            let d = wheel;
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
                let from = slot_at(p.y);
                self.dai_panel.lane_drag = Some(LaneDrag {
                    from,
                    grab: p.y - slot_top(from),
                });
            }
        }
        // Where the dragged lane is drawn (under the pointer, kept inside the
        // graph) and the slot it would land in: the one its middle is over.
        let drag = self
            .dai_panel
            .lane_drag
            .filter(|_| resp.dragged() || resp.drag_stopped())
            .and_then(|d| {
                let p = ui.ctx().pointer_latest_pos()?;
                let top = (p.y - d.grab).clamp(slot_top(0), slot_top(n - 1));
                Some((d.from, top, slot_at(top + lane_h / 2.0)))
            });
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
            if self.dai_panel.lane_drag.take().is_some() {
                // The lanes glide from where the drag left them into place.
                self.dai_panel.lane_settle = now + GLIDE as f64;
                if let Some((from, _, to)) = drag.filter(|&(from, _, to)| to != from) {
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
        // During the drag (not the release frame, where it is the drop).
        let dragging = drag.filter(|_| !resp.drag_stopped());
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

        // ---- Where each lane is drawn: its slot at rest; while a lane is
        // dragged, the others in the slots the drop would give them, so the
        // gap left open is where it lands — every move animated, keyed by the
        // column's name so it carries across the reorder ----
        let glide = dragging.is_some() || now < self.dai_panel.lane_settle;
        let tops: Vec<f32> = (0..n)
            .map(|k| {
                let (target, time) = match drag {
                    Some((from, top, _)) if k == from => (top, 0.0),
                    Some((from, _, to)) => (slot_top(preview_slot(k, from, to)), GLIDE),
                    None => (slot_top(k), if glide { GLIDE } else { 0.0 }),
                };
                let id = egui::Id::unique(("dai_lane", names.get(k).copied().unwrap_or("")));
                ui.ctx().animate_value_with_time(id, target, time)
            })
            .collect();
        let lane_rect = |k: usize| {
            Rect::from_min_size(
                Pos2::new(rect.left(), tops[k]),
                Vec2::new(rect.width(), lane_h),
            )
        };
        let plot_in = |r: Rect| {
            Rect::from_min_max(
                Pos2::new(left, r.top() + LANE_HEAD),
                Pos2::new(right, r.bottom() - 4.0),
            )
        };

        // ---- Frames in view, the shared x axis ----
        let first = lo.ceil().max(0.0) as usize;
        let last = (hi.floor().max(0.0) as usize).min(span - 1);

        // ---- Each lane's y range: the one its axis was zoomed to, else a
        // text column's every category, else the values in view ----
        let mut ranges: Vec<(f64, f64)> = (0..n)
            .map(|k| {
                let name = names.get(k).copied().unwrap_or("");
                if let Some((_, r)) = self.dai_panel.y_zoom.iter().find(|(c, _)| c == name) {
                    return *r;
                }
                match self
                    .dai_panel
                    .series
                    .iter()
                    .find(|(s, _)| Some(s) == keys.get(k))
                {
                    Some((_, s)) => match &s.cats {
                        Some(c) => (-0.5, c.len().max(1) as f64 - 0.5),
                        None => y_range(&s.values[first.min(last)..=last]),
                    },
                    None => (0.0, 1.0),
                }
            })
            .collect();
        if let Some((k, y)) = y_wheel {
            let plot = plot_in(slot_rect(k));
            let (a, b) = ranges[k];
            let anchor = a + ((plot.bottom() - y) / plot.height()).clamp(0.0, 1.0) as f64 * (b - a);
            let f = (-wheel as f64 * 0.0025).exp();
            let r = (anchor - (anchor - a) * f, anchor + (b - anchor) * f);
            if r.1 - r.0 > 1e-9 * (1.0 + r.0.abs().max(r.1.abs()))
                && r.0.is_finite()
                && r.1.is_finite()
            {
                ranges[k] = r;
                let name = names[k].to_owned();
                self.dai_panel.y_zoom.retain(|(c, _)| *c != name);
                self.dai_panel.y_zoom.push((name, r));
            }
        }
        let sx = |x: f64| left + ((x - lo) * px_per(lo, hi)) as f32;
        let grid = Color32::from_gray(40);
        let axis = Color32::from_gray(150);
        let font = FontId::proportional(10.0);
        painter.rect_filled(rect, 0.0, Color32::from_gray(27));
        let xticks = nice_ticks(lo.max(0.0), hi, 8);
        let ticks: Vec<(f64, f32)> = xticks
            .values
            .iter()
            .filter(|&&v| v.fract() == 0.0 && v >= lo && v <= hi) // frames are whole
            .map(|&v| (v, sx(v)))
            .collect();
        let xs: Vec<f32> = ticks.iter().map(|&(_, x)| x).collect();
        for &(v, x) in &ticks {
            painter.text(
                Pos2::new(x, *all_y.end() + 3.0),
                Align2::CENTER_TOP,
                fmt_tick(v, xticks.step),
                font.clone(),
                axis,
            );
        }
        // The frame the readouts give: the hovered one, else the playhead's.
        let read_f = match hover.filter(|_| !selecting && dragging.is_none()) {
            Some(p) => (x_at(p.x, lo, hi).round().max(0.0) as usize).min(span - 1),
            None => current.min(span - 1),
        };
        let cur_x = sx(current as f64);
        let playhead_in_view = (left..=right).contains(&cur_x);

        // ---- One lane: background, its own y axis, the series, name and
        // readout, and its stretch of the playhead ----
        let draw_lane = |k: usize, lifted: bool| {
            let lane = lane_rect(k);
            let plot = plot_in(lane);
            painter.rect_filled(lane, 0.0, Color32::from_gray(16));
            // The gutter is the lane's handle: lit under the pointer, with its
            // grip at the left edge.
            if n > 1 {
                let g = grip_in(lane);
                let hot =
                    lifted || (dragging.is_none() && raw_hover.is_some_and(|p| g.contains(p)));
                if hot {
                    painter.rect_filled(g, 0.0, Color32::from_gray(30));
                }
                painter.text(
                    Pos2::new(g.left() + 4.0, g.center().y),
                    Align2::LEFT_CENTER,
                    "⠿",
                    FontId::proportional(12.0),
                    if hot { TEXT_BUTTON_HOVER } else { axis },
                );
            }
            for &x in &xs {
                painter.line_segment(
                    [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
                    (1.0, grid),
                );
            }
            let Some((_, series)) = self.dai_panel.series.iter().find(|(s, _)| *s == keys[k])
            else {
                return;
            };
            let values = &series.values;
            let cats = series.cats.as_deref();
            if cats.is_some_and(<[String]>::is_empty) {
                painter.text(
                    plot.center(),
                    Align2::CENTER_CENTER,
                    t!("dai.too_many_categories", n = MAX_CATEGORIES),
                    font.clone(),
                    axis,
                );
            }
            // A text column's axis holds every category, whatever is in view.
            let (ymin, ymax) = ranges[k];
            let sy = |y: f64| plot.bottom() - ((y - ymin) / (ymax - ymin)) as f32 * plot.height();
            let ticks: Vec<(f64, String)> = match cats {
                Some(c) => {
                    // Every category when they fit, else every `step`-th.
                    let fit = (plot.height() / 12.0).max(1.0) as usize;
                    let step = c.len().div_ceil(fit).max(1);
                    let room = left - rect.left() - 24.0;
                    c.iter()
                        .enumerate()
                        .step_by(step)
                        .map(|(i, name)| (i as f64, elide(&painter, name, &font, room)))
                        .collect()
                }
                None => {
                    let yticks =
                        nice_ticks(ymin, ymax, ((plot.height() / 28.0) as usize).clamp(2, 6));
                    yticks
                        .values
                        .iter()
                        .map(|&v| (v, fmt_tick(v, yticks.step)))
                        .collect()
                }
            };
            for (v, label) in ticks {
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
                    label,
                    font.clone(),
                    axis,
                );
            }
            let lane_painter = painter.with_clip_rect(plot.expand(1.0));
            draw_series(&lane_painter, plot, values, first, last, lo, hi, &sx, &sy);
            if playhead_in_view {
                painter.line_segment(
                    [
                        Pos2::new(cur_x, lane.top()),
                        Pos2::new(cur_x, lane.bottom()),
                    ],
                    (1.5, PLAYHEAD),
                );
            }
            let v = values[read_f];
            if v.is_finite() && hover.is_some() && !selecting && dragging.is_none() {
                painter.circle_filled(Pos2::new(sx(read_f as f64), sy(v)), 3.5, LINE);
            }
            // The head strip: the name at the left, the readout at the right.
            let head_y = lane.top() + LANE_HEAD / 2.0;
            painter.text(
                Pos2::new(plot.left() + 2.0, head_y),
                Align2::LEFT_CENTER,
                names[k],
                FontId::proportional(11.0),
                TEXT_DEFAULT,
            );
            let text = format!(
                "#{read_f}  {}",
                match cats {
                    Some(c) if v.is_finite() => c[v as usize].clone(),
                    _ if v.is_finite() => crate::dai::fmt_float(v),
                    _ => "—".into(),
                }
            );
            painter.text(
                Pos2::new(plot.right(), head_y),
                Align2::RIGHT_CENTER,
                text,
                FontId::monospace(11.0),
                TEXT_DEFAULT,
            );
            if lifted {
                painter.rect_stroke(lane, 0.0, (1.5, ACCENT), egui::StrokeKind::Inside);
            }
        };

        // ---- The lanes, the dragged one last (over the others) with the slot
        // it will take marked under it ----
        let lifted = dragging.map(|(from, ..)| from);
        for k in (0..n).filter(|&k| Some(k) != lifted) {
            draw_lane(k, false);
        }
        if let Some((_, _, to)) = dragging {
            let slot = slot_rect(to).shrink(1.0);
            painter.rect_filled(slot, 0.0, ACCENT.gamma_multiply(0.12));
            painter.rect_stroke(slot, 0.0, (1.0, ACCENT), egui::StrokeKind::Inside);
        }
        if let (Some(a), true) = (self.dai_panel.select_from, selecting) {
            if let Some(b) = pointer_x {
                let (x0, x1) = (sx(a.min(b)), sx(a.max(b)));
                paint_band(&painter, x0.max(left)..=x1.min(right), all_y.clone());
            }
        }
        if let Some(k) = lifted {
            draw_lane(k, true);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if raw_hover.is_some_and(|p| !selecting && on_grip(p)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        } else if hover.is_some() && !selecting {
            let x = sx(read_f as f64);
            painter.line_segment(
                [Pos2::new(x, *all_y.start()), Pos2::new(x, *all_y.end())],
                (1.0, Color32::from_gray(200)),
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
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

impl CimApp {
    /// The numeric DAI columns pane `i`'s camera rotation may be read from.
    pub(super) fn dai_rotation_columns(&self, i: usize) -> Vec<String> {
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
    /// over the numeric columns (`dai::fuzzy_score`, best first) in a list a
    /// few rows tall, the default (`proprietary.yaml`'s) first.
    pub(super) fn draw_rotation_column_button(&mut self, ui: &mut egui::Ui, idx: usize) {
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
            let mut hits: Vec<(i32, usize)> = names
                .iter()
                .enumerate()
                .filter_map(|(k, n)| Some((crate::dai::fuzzy_score(query, n)?, k)))
                .collect();
            hits.sort_by_key(|&(score, k)| (std::cmp::Reverse(score), k));
            hits.into_iter()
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

/// The rotation-column picker's width, and the rows its list shows at once.
const PICK_W: f32 = 220.0;
const PICK_ROWS: f32 = 6.0;

/// `[lo, hi]` kept inside the sequence and at least `MIN_SPAN` wide (or the
/// whole sequence, when that is shorter), shifted rather than squashed at an end.
fn clamp_range(lo: f64, hi: f64, span: usize) -> (f64, f64) {
    clamp_to(lo, hi, (-0.5, span as f64 - 0.5), MIN_SPAN)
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
/// `text` cut to `width` points in `font`, ending in `…` when it was cut.
fn elide(painter: &egui::Painter, text: &str, font: &FontId, width: f32) -> String {
    let w = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    };
    if w(text) <= width {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let s: String = chars.iter().chain(['…'].iter()).collect();
        if w(&s) <= width {
            return s;
        }
    }
    "…".into()
}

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
        let spans = (0..cols).map(|c| {
            let a = x_at(plot.left() + c as f32).ceil().max(first as f64) as usize;
            let b = (x_at(plot.left() + c as f32 + 1.0).ceil() as usize).min(last + 1);
            (a, b)
        });
        // One quad per column, in a single mesh. Not line segments: egui snaps
        // a segment's ends to the pixel grid, which collapsed the one-point
        // segment of a flat column to nothing at a fractional scale (125 %),
        // leaving holes in a horizontal line.
        let mut mesh = egui::Mesh::default();
        for (c, range) in envelope(values, first, spans).into_iter().enumerate() {
            if let Some((mn, mx)) = range {
                let x = plot.left() + c as f32;
                let rect = Rect::from_min_max(
                    Pos2::new(x, sy(mx) - 0.5),
                    Pos2::new(x + 1.0, sy(mn) + 0.5),
                );
                mesh.add_colored_rect(rect, LINE);
            }
        }
        painter.add(mesh);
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

/// The envelope's `(min, max)` per pixel column, each column covering frames
/// `a..b` of `spans`; `None` where a column has no finite value. A column also
/// reaches the frame just before it (from `first` on), when finite: drawn
/// alone, a column's bar and its neighbour's don't touch wherever the line is
/// steeper than a pixel per column, and the line showed gaps there.
fn envelope(
    values: &[f64],
    first: usize,
    spans: impl Iterator<Item = (usize, usize)>,
) -> Vec<Option<(f64, f64)>> {
    spans
        .map(|(a, b)| {
            let (mut mn, mut mx) = (f64::INFINITY, f64::NEG_INFINITY);
            for &v in values.get(a..b).unwrap_or(&[]) {
                if v.is_finite() {
                    mn = mn.min(v);
                    mx = mx.max(v);
                }
            }
            if !mn.is_finite() {
                return None;
            }
            if let Some(&p) = a
                .checked_sub(1)
                .filter(|&p| p >= first)
                .and_then(|p| values.get(p))
            {
                if p.is_finite() {
                    mn = mn.min(p);
                    mx = mx.max(p);
                }
            }
            Some((mn, mx))
        })
        .collect()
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

    /// A steep line drawn as an envelope stays connected: every column's bar
    /// meets the previous one's, and a gap in the data is still a gap.
    #[test]
    fn the_envelope_has_no_holes_on_a_steep_line() {
        let mut values: Vec<f64> = (0..600).map(|f| (f * f) as f64).collect();
        values[300] = f64::NAN;
        values[301] = f64::NAN;
        let spans = (0..400).map(|c| (c * 3 / 2, ((c + 1) * 3 / 2).min(600)));
        let env = envelope(&values, 0, spans.clone());
        for (c, w) in env.windows(2).enumerate() {
            let (Some(p), Some(q)) = (w[0], w[1]) else {
                continue;
            };
            let (a, _) = spans.clone().nth(c + 1).unwrap();
            if values[a - 1].is_finite() {
                assert!(q.0 <= p.1 && p.0 <= q.1, "column {c}: {p:?} {q:?}");
            }
        }
        assert_eq!(env[200], None, "frames 300, 301 are missing");
    }

    /// A flat line is drawn in every pixel column of the plot, as an envelope
    /// (many frames) or a polyline (few), at fractional display scales and plot
    /// offsets — rendered for real, through egui's tessellator.
    #[test]
    fn a_flat_line_has_no_holes_at_any_scale() {
        for ppp in [1.0f32, 1.25, 1.5, 1.75] {
            for left in [50.0f32, 50.3, 50.5] {
                for n in [1000usize, 300] {
                    let holes = flat_line_holes(ppp, left, n);
                    assert!(holes.is_empty(), "ppp {ppp} left {left} n {n}: {holes:?}");
                }
            }
        }
    }

    /// The pixel columns of a rendered flat series with no line in them.
    fn flat_line_holes(ppp: f32, left: f32, n: usize) -> Vec<usize> {
        let ctx = egui::Context::default();
        let values = vec![5.0; n];
        let size = Vec2::new(500.0, 100.0);
        let plot = Rect::from_min_size(Pos2::new(left, 20.0), Vec2::new(401.7, 60.0));
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        };
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(ppp);
        let (lo, hi) = (-0.5, n as f64 - 0.5);
        let mut out = ctx.run_ui(raw, |ui| {
            let px_per = plot.width() as f64 / (hi - lo);
            let sx = |x: f64| plot.left() + ((x - lo) * px_per) as f32;
            let sy = |y: f64| plot.bottom() - (y - 4.5) as f32 * plot.height();
            let painter = ui.painter().with_clip_rect(plot.expand(1.0));
            draw_series(&painter, plot, &values, 0, n - 1, lo, hi, &sx, &sy);
        });
        out.textures_delta.clear();
        let atlas = ctx.fonts(|f| f.image());
        let prims = ctx.tessellate(out.shapes, ppp);
        let (w, h) = ((size.x * ppp) as usize, (size.y * ppp) as usize);
        let px = crate::raster::rasterize(&prims, &atlas, Pos2::ZERO, ppp, [w, h], Color32::BLACK);
        // Between the first and last frames' centres, a column or two in.
        let (x0, x1) = (
            sx_px(plot, lo, hi, 0.0, ppp) + 2,
            sx_px(plot, lo, hi, (n - 1) as f64, ppp) - 2,
        );
        (x0..x1)
            .filter(|&x| (0..h).all(|y| px[(y * w + x) * 3 + 2] < 150))
            .collect()
    }

    fn sx_px(plot: Rect, lo: f64, hi: f64, x: f64, ppp: f32) -> usize {
        ((plot.left() + ((x - lo) * plot.width() as f64 / (hi - lo)) as f32) * ppp) as usize
    }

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
    fn the_drag_preview_is_the_order_the_drop_makes() {
        let names = ["a", "b", "c", "d"];
        for from in 0..4 {
            for to in 0..4 {
                let mut cols: Vec<String> = names.iter().map(|s| s.to_string()).collect();
                move_column(&mut cols, names[from], names[to]);
                for (k, name) in names.iter().enumerate() {
                    assert_eq!(cols[preview_slot(k, from, to)], *name, "{from}->{to}");
                }
            }
        }
    }

    /// A text column's categories: alphabetical, case aside, with the values
    /// meaning "nothing" (quoted or not) first, at 0.
    #[test]
    fn categories_sort_with_the_nothing_ones_first() {
        let cats = categories(["b", "A", "'NONE'", "c", "b", "a"].into_iter());
        assert_eq!(cats, ["'NONE'", "A", "a", "b", "c"]);
        let cats = categories(["OUI", "NON"].into_iter());
        assert_eq!(cats, ["NON", "OUI"]);
        for n in ["'NONE'", "0", "'0'", "Faux", "FALSE", "\"AUCUNE\"", "non"] {
            assert!(is_null_category(n), "{n}");
        }
        for n in ["NONEX", "'NONE", "00", "yes"] {
            assert!(!is_null_category(n), "{n}");
        }
    }

    #[test]
    fn a_lane_range_pads_and_survives_flat_or_empty_series() {
        assert_eq!(y_range(&[f64::NAN]), (0.0, 1.0));
        assert_eq!(y_range(&[2.0, 2.0]), (1.5, 2.5));
        let (lo, hi) = y_range(&[0.0, f64::NAN, 10.0]);
        assert!((lo + 0.5).abs() < 1e-12 && (hi - 10.5).abs() < 1e-12);
    }
}
