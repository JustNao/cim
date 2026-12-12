//! The **DAI** window: every column of the focused media's DAI
//! ([`crate::dai`]), searchable by fuzzy name, and the selected column over the
//! sequence — as a zoomable graph or a table — where clicking a frame index
//! jumps the timeline there.
//!
//! It tracks `current` like the Transformations panel. The columns are kept by
//! **name**, so switching to another media with the same DAI layout keeps the
//! same columns on screen, which is the usual way to compare two acquisitions.
//! A click **previews** a column: it takes the one preview lane (or table
//! column), replaced by the next click, so columns can be flipped through
//! quickly. Ctrl + click, a double-click or the row's pin **pins** it: pinned
//! columns stay whatever is clicked, the preview after them. The table shows
//! them side by side, the graph stacks a lane per numeric column — each on its own y range,
//! all on one frame axis with one playhead, reordered by dragging a lane by
//! its left margin (⠿). A button on the divider folds the column list away, and
//! one on the other side unfolds the **filter** ([`super::dai_filter`]): a
//! condition per selected column, the frames passing them all being tinted in
//! the view and the only ones played. **Follow** keeps the view on the
//! current frame: the table scrolls to it, and a zoomed graph stays centred on
//! it (the whole-sequence graph needs nothing — the playhead is always in it).

use super::dai_filter::{number, Cond, Kind, Mode, Pass};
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
    /// The rotation-column picker beside **with DAI**, while open: for which
    /// pane, and its search field.
    rot_pick: Option<(u64, String)>,
    /// The column-name search field.
    query: String,
    /// The pinned columns, by name (see the module docs), in the order they
    /// were pinned (or the lanes were dragged into): the table's columns and
    /// the graph's lanes, top to bottom. The filter's conditions are theirs.
    pub columns: Vec<String>,
    /// The column a plain click shows after the pinned ones, replaced by the
    /// next click; never one of `columns`.
    pub preview: Option<String>,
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
    /// The column list's ranking (`fuzzy_score`, best first) for a query over
    /// a `Dai::uid`: scored once per query, not every paint.
    hits: Option<(HitsKey, Vec<(i32, usize)>)>,
    /// Scroll the table to this row on its next draw.
    scroll_to: Option<usize>,
    /// The column list folded away by the divider's button: the graph or
    /// table takes the whole window.
    list_hidden: bool,
    /// The filter's side unfolded (by the other divider's button).
    pub filter_open: bool,
    /// The filter's limits as last drawn over the graph, to grab them by.
    limits: Vec<LimitLine>,
    /// The limit being dragged: its column, and whether it is the upper one.
    limit_drag: Option<(String, bool)>,
    /// The lane whose grip is being dragged to reorder the graph.
    lane_drag: Option<LaneDrag>,
    /// Until this time (`InputState::time`) the lanes glide into place: the
    /// moment after a drop. Otherwise they snap, so a resize never lags.
    lane_settle: f64,
}

impl DaiPanel {
    /// A plain click on a column: preview it (on a pinned one, the preview
    /// goes: it is already shown).
    fn show(&mut self, name: &str) {
        self.preview = (!self.columns.iter().any(|c| c == name)).then(|| name.to_owned());
    }

    /// Pin `name` after the others; a previewed one stays where it is shown.
    fn pin(&mut self, name: &str) {
        if !self.columns.iter().any(|c| c == name) {
            self.columns.push(name.to_owned());
        }
        if self.preview.as_deref() == Some(name) {
            self.preview = None;
        }
    }

    fn unpin(&mut self, name: &str) {
        self.columns.retain(|c| c != name);
    }

    fn toggle_pin(&mut self, name: &str) {
        if self.columns.iter().any(|c| c == name) {
            self.unpin(name);
        } else {
            self.pin(name);
        }
    }

    /// A click on a column's row: Ctrl pins or unpins, else it previews.
    fn click(&mut self, name: &str, ctrl: bool) {
        if ctrl {
            self.toggle_pin(name);
        } else {
            self.show(name);
        }
    }

    /// The lane `from` dropped on lane `to` of `names` (the pinned columns,
    /// then the preview): pinned ones reorder, and the preview dropped among
    /// them is pinned there.
    fn drop_lane(&mut self, names: &[&str], from: usize, to: usize) {
        let (a, b) = (names[from], names[to]);
        if self.preview.as_deref() == Some(a) {
            let at = self.columns.iter().position(|c| c == b);
            self.preview = None;
            self.columns
                .insert(at.unwrap_or(self.columns.len()), a.to_owned());
        } else if self.preview.as_deref() == Some(b) {
            // Onto the preview's slot, the last: after every pinned one.
            self.unpin(a);
            self.columns.push(a.to_owned());
        } else {
            move_column(&mut self.columns, a, b);
        }
    }
}

/// A lane held by its grip.
#[derive(Clone, Copy)]
struct LaneDrag {
    /// Its slot when the drag began.
    from: usize,
    /// The pointer's height below the lane's top, kept while it moves.
    grab: f32,
}

/// A filter limit drawn across its column's lane.
struct LimitLine {
    /// The lane, and its column.
    lane: usize,
    column: String,
    /// The upper limit (`Cond::hi`) rather than the lower.
    upper: bool,
    y: f32,
    label: String,
}

/// How far from a limit's line the pointer still grabs it.
const LIMIT_GRAB: f32 = 6.0;

/// The shortest a graph lane gets; more lanes than fit scroll.
const LANE_MIN_H: f32 = 70.0;
/// The gap between two lanes.
const LANE_GAP: f32 = 2.0;
/// Under the last lane, the frame axis labels.
const AXIS_H: f32 = 18.0;
/// Above a lane's data, the strip its name and readout sit in.
const LANE_HEAD: f32 = 16.0;
/// The column list's and the filter's width, and the least the view keeps
/// between them.
const SIDE_W: f32 = 240.0;
const VIEW_MIN_W: f32 = 160.0;
/// Seconds a side takes to fold or unfold.
const FOLD_SECS: f32 = 0.18;
/// The divider between a side and the view: its width, and the height of the
/// fold button at its middle.
const DIVIDER_W: f32 = 12.0;
const DIVIDER_BUTTON_H: f32 = 40.0;
/// The graph's line, every lane alike: the lanes are told apart by place and
/// name, and the media palette stays meaning "this pane".
const LINE: Color32 = Color32::from_rgb(90, 160, 240);
const PLAYHEAD: Color32 = PLAYHEAD_COL;
/// The line over the frames the filter keeps out.
const LINE_OUT: Color32 = Color32::from_gray(106);

/// The tint over the frames that pass the filter, in the graph and the table:
/// green, so it never reads as the blue band of a zoom being selected
/// (`plot_zoom`).
fn pass_tint() -> Color32 {
    Color32::from_rgba_unmultiplied(110, 200, 140, 36)
}

/// One graphed column: a number per frame (NaN where it has none) and, for a
/// text column, the categories those numbers index.
struct Series {
    values: Vec<f64>,
    /// Whole numbers only.
    int: bool,
    /// `Some` for a text column: its categories in axis order (see
    /// [`categories`]), `values` holding each frame's index into them. Empty
    /// when it has more than [`MAX_CATEGORIES`], which aren't graphed.
    cats: Option<Vec<String>>,
    /// The last y range fitted over frames `(first, last)` — the values there
    /// never change (a series only grows), so it holds until the view moves.
    range: std::cell::Cell<Option<(FrameSpan, (f64, f64))>>,
    /// The envelopes last drawn ([`draw_series`]), by what they were drawn
    /// over: a still view repaints without rescanning its frames.
    env: EnvCache,
}

/// The column list's query and the `Dai::uid` it ranked.
type HitsKey = (String, u64);

/// Frames `first..=last`.
type FrameSpan = (usize, usize);

/// A few of a series' envelopes, by `[from, to, lo, hi, plot left, plot
/// width]` (floats as bits), most recent last.
type EnvCache = std::cell::RefCell<Vec<([u64; 6], Vec<Option<(f64, f64)>>)>>;

/// How many envelopes a series keeps: a filtered lane draws one per run.
const ENV_CACHED: usize = 16;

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
pub(super) fn categories<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut cats: Vec<String> = values
        .map(str::to_owned)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    cats.sort_by_key(|c| (!is_null_category(c), c.to_lowercase(), c.clone()));
    cats
}

/// A graphed series' identity. Not its span: a sequence still being
/// discovered grows it every update, and its series is **extended** with the
/// new frames ([`Series::extend`]) rather than rebuilt over all of them.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SeriesKey {
    pane: u64,
    dai: u64, // `Dai::uid`: a reload, or more of a lookup read, brings a new one
    column: usize,
}

impl Series {
    /// The series of `column` over frames `0..span`.
    fn build(dai: &crate::dai::Dai, media: &media::Media, column: usize, span: usize) -> Self {
        let text = dai.columns[column].ty == ColType::Text;
        let mut s = Series {
            values: Vec::new(),
            int: dai.columns[column].ty == ColType::Int,
            cats: text.then(Vec::new),
            range: Default::default(),
            env: Default::default(),
        };
        if text {
            let texts = Self::texts(dai, media, column, 0..span);
            let cats = categories(texts.iter().flatten().map(String::as_str));
            if cats.len() > MAX_CATEGORIES {
                s.values = vec![f64::NAN; span];
            } else {
                s.values = Self::indices(&texts, &cats).expect("every text is a category");
                s.cats = Some(cats);
            }
        } else {
            s.extend(dai, media, column, span);
        }
        s
    }

    /// Each frame's text in `frames`, `None` where it has none.
    fn texts(
        dai: &crate::dai::Dai,
        media: &media::Media,
        column: usize,
        frames: std::ops::Range<usize>,
    ) -> Vec<Option<String>> {
        frames
            .map(|f| {
                dai.value(media, f, column)
                    .filter(|v| !matches!(v, crate::dai::Value::Empty))
                    .map(|v| v.display())
            })
            .collect()
    }

    /// Each text's index in `cats`; `None` when one isn't among them.
    fn indices(texts: &[Option<String>], cats: &[String]) -> Option<Vec<f64>> {
        let at: HashMap<&str, usize> = cats
            .iter()
            .enumerate()
            .map(|(k, c)| (c.as_str(), k))
            .collect();
        texts
            .iter()
            .map(|t| match t {
                Some(t) => at.get(t.as_str()).map(|&k| k as f64),
                None => Some(f64::NAN),
            })
            .collect()
    }

    /// Grow the series to `span` frames, reading only the new ones. False
    /// when it can't be extended — a text column meeting a category it hasn't
    /// got, which moves the others on the axis — and must be built afresh.
    fn extend(
        &mut self,
        dai: &crate::dai::Dai,
        media: &media::Media,
        column: usize,
        span: usize,
    ) -> bool {
        let from = self.values.len();
        if span <= from {
            self.values.truncate(span);
            return true;
        }
        match &self.cats {
            None => self.values.extend((from..span).map(|f| {
                dai.value(media, f, column)
                    .and_then(|v| v.as_f64())
                    .unwrap_or(f64::NAN)
            })),
            // Past MAX_CATEGORIES: never graphed, and more texts won't change that.
            Some(cats) if cats.is_empty() => self.values.resize(span, f64::NAN),
            Some(cats) => {
                let texts = Self::texts(dai, media, column, from..span);
                match Self::indices(&texts, cats) {
                    Some(v) => self.values.extend(v),
                    None => return false,
                }
            }
        }
        true
    }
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
            None => t!("rail.dai").into_owned(),
        };
        // Opened from the top like the other tool windows (centred, it
        // overflowed the bottom), no taller than the screen leaves room for.
        let pos = window_pos(ctx, 900.0);
        let size = Vec2::new(900.0, (ctx.content_rect().height() * 0.6).min(480.0));
        let mut dock = self.dock(ctx, PanelKind::Dai, title.clone());
        let window = egui::Window::new(title.clone())
            .fade_in(false)
            .fade_out(false)
            .id(egui::Id::unique("dai_panel"))
            .resizable(true);
        if ctx.embed_viewports() || self.is_docked(PanelKind::Dai) {
            window.default_pos(pos).default_size(size).show_panel(
                ctx,
                &mut open,
                &mut dock,
                |ui| self.draw_dai_body(ui, idx),
            );
        } else {
            // In an OS window of its own, movable to another monitor (none in
            // the headless runs).
            let mut window = Some(window);
            open = self.show_native_window(
                ctx,
                |app| &mut app.dai_panel.window,
                "cim dai",
                &title,
                (pos.to_vec2(), size),
                |app, ctx, open| {
                    let window = native_window::fill_window(ctx, window.take()?);
                    let shown = window.show_panel(ctx, open, &mut dock, |ui| {
                        ui.set_min_size(ui.available_size());
                        app.draw_dai_body(ui, idx)
                    })?;
                    Some(shown.response)
                },
            );
        }
        self.apply_dock(dock);
        // Its own shortcut, pressed in its OS window, closed it meanwhile
        // (`handle_input` runs there): that must stand.
        self.dai_panel.show &= open;
    }

    /// The window's content, for pane `idx`.
    fn draw_dai_body(&mut self, ui: &mut egui::Ui, idx: Option<usize>) {
        let shown = idx.and_then(|i| Some((i, self.panes[i].dai.clone()?)));
        let Some((i, dai)) = shown else {
            ui.label(t!("dai.none"));
            return;
        };
        if self.dai_panel.pane != Some(self.panes[i].id) {
            self.dai_panel.pane = Some(self.panes[i].id);
            self.dai_panel.x_range = None;
            self.dai_panel.y_zoom.clear();
            self.dai_panel.select_from = None;
        }
        // The two sides slide under the window's edges as they fold: each is
        // laid out at its full width, against its divider, and clipped to what
        // it still takes; the view has the rest.
        let gap = ui.spacing().item_spacing.x;
        let width = |side: Side, open: bool| {
            let t = ui.ctx().animate_bool_with_time_and_easing(
                egui::Id::unique(("dai_fold", side)),
                open,
                FOLD_SECS,
                egui::emath::easing::cubic_in_out,
            );
            ((SIDE_W + gap) * t).round()
        };
        let list_w = width(Side::List, !self.dai_panel.list_hidden);
        let filter_w = width(Side::Filter, self.dai_panel.filter_open);
        let taken = list_w + filter_w + 2.0 * (DIVIDER_W + gap);
        let avail = ui.available_size();
        let size = Vec2::new(avail.x.max(taken + VIEW_MIN_W), avail.y);
        let (full, _) = ui.allocate_exact_size(size, Sense::hover());
        let column = |left: f32, right: f32| Rect::from_x_y_ranges(left..=right, full.y_range());
        let child = |ui: &mut egui::Ui, id: &str, rect: Rect, clip: Rect| {
            let mut c = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(id)
                    .max_rect(rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            c.shrink_clip_rect(clip);
            c
        };
        if list_w > 0.0 {
            let right = full.left() + list_w - gap;
            let rect = column(right - SIDE_W, right);
            let mut ui = child(ui, "dai_list", rect, column(full.left(), right));
            self.draw_dai_columns(&mut ui, &dai);
        }
        let left = full.left() + list_w;
        let rect = column(left, left + DIVIDER_W);
        if divider(ui, rect, Side::List, self.dai_panel.list_hidden) {
            self.dai_panel.list_hidden = !self.dai_panel.list_hidden;
        }
        let right = full.right() - filter_w;
        let rect = column(right - DIVIDER_W, right);
        if divider(ui, rect, Side::Filter, !self.dai_panel.filter_open) {
            self.dai_panel.filter_open = !self.dai_panel.filter_open;
        }
        if filter_w > 0.0 {
            let left = right + gap;
            let rect = column(left, left + SIDE_W);
            let mut ui = child(ui, "dai_filter", rect, column(left, full.right()));
            self.draw_dai_filter(&mut ui, i);
        }
        let view = column(left + DIVIDER_W + gap, right - DIVIDER_W - gap);
        let mut ui = child(ui, "dai_view", view, view);
        self.draw_dai_column(&mut ui, i, &dai);
    }

    /// The filter: how many frames pass, and a condition per selected column.
    fn draw_dai_filter(&mut self, ui: &mut egui::Ui, i: usize) {
        let pane = self.panes[i].id;
        ui.horizontal(|ui| {
            ui.strong(t!("dai.filter"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let any = !self.dai_filter.conds.is_empty();
                if ui
                    .add_enabled(any, egui::Button::new(t!("dai.filter_clear")))
                    .on_hover_text(t!("dai.filter_clear_hover"))
                    .clicked()
                {
                    self.dai_filter.conds.clear();
                    ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                }
            });
        });
        match self.dai_filter.pass(pane) {
            None => ui.weak(t!("dai.filter_all")),
            Some((p, _)) if p.frames.is_empty() => {
                ui.colored_label(NONE_PASS, t!("dai.filter_none"))
            }
            Some((p, total)) => ui.weak(t!(
                "dai.filter_count",
                n = p.frames.len(),
                total = total,
                runs = p.runs.len()
            )),
        };
        egui::ScrollArea::vertical()
            .id_salt("dai_filter")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for name in self.dai_panel.columns.clone() {
                    // Unknown until the worker has read the column.
                    let Some(info) = self.dai_filter.column(pane, &name).cloned() else {
                        continue;
                    };
                    let before = self.dai_filter.conds.get(&name).cloned();
                    let before = before.unwrap_or_default();
                    let mut cond = before.clone();
                    ui.push_id(&name, |ui| draw_cond(ui, &name, &info, &mut cond));
                    if cond != before {
                        if cond == Cond::default() {
                            self.dai_filter.conds.remove(&name);
                        } else {
                            self.dai_filter.conds.insert(name, cond);
                        }
                        self.dai_filter.off = false;
                        ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                    }
                }
                // The preview has no condition: it would vanish on the next
                // click. Pinning it gives it one.
                if let Some(name) = self.dai_panel.preview.clone() {
                    ui.horizontal(|ui| {
                        ui.add_enabled(false, egui::Label::new(&name));
                        if ui
                            .button(t!("dai.pin_to_filter"))
                            .on_hover_text(t!("dai.pin_to_filter_hover"))
                            .clicked()
                        {
                            self.dai_panel.pin(&name);
                        }
                    });
                }
                if self.dai_filter.active(pane) > 1 {
                    ui.separator();
                    ui.weak(t!("dai.filter_every"));
                }
            });
    }

    /// The **Filter** toggle and how many frames pass, in the frame bar and
    /// over the DAI view: on while the filter applies. Without a condition
    /// yet, it unfolds the filter to set one. `pane` = whose conditions;
    /// `count` = with how many pass.
    pub(super) fn filter_toggle(&mut self, ui: &mut egui::Ui, pane: u64, count: bool) {
        let pass = self
            .dai_filter
            .pass(pane)
            .map(|(p, total)| (p.frames.len(), total));
        let on = pass.is_some() && !self.dai_filter.off;
        if ui
            .add(Toggle::new(on, t!("dai.filter")))
            .on_hover_text(t!("dai.filter_hover"))
            .clicked()
        {
            if pass.is_some() {
                self.dai_filter.off = on;
            } else {
                self.dai_panel.filter_open = true;
            }
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
        if let Some((n, total)) = pass.filter(|_| count) {
            let text = format!("{n} / {total}");
            if n == 0 {
                ui.colored_label(NONE_PASS, text)
                    .on_hover_text(t!("dai.filter_none"));
            } else {
                ui.weak(text);
            }
        }
    }

    /// The searchable column list: a click previews a column, Ctrl + click,
    /// a double-click or its pin pins it. In the search field Up / Down move
    /// the preview along the list, Enter previews the best match and
    /// Ctrl + Enter pins it.
    fn draw_dai_columns(&mut self, ui: &mut egui::Ui, dai: &Dai) {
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
                .put(cross, crate::app::canvas::close_button)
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
                let mut hits: Vec<(i32, usize)> = dai
                    .columns
                    .iter()
                    .enumerate()
                    .filter_map(|(k, c)| Some((crate::dai::fuzzy_score(&key.0, &c.name)?, k)))
                    .collect();
                // Best match first; ties keep the file's column order.
                hits.sort_by_key(|&(score, k)| (std::cmp::Reverse(score), k));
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
    fn search_keys(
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
    fn draw_dai_column(&mut self, ui: &mut egui::Ui, i: usize, dai: &Arc<Dai>) {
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

    /// The graph: a lane per column, each on its own y range (its values in
    /// view), all on one frame axis over `x_range` with one playhead. Returns a
    /// clicked frame and a lane dragged by its grip onto another.
    ///
    /// The frames that `pass` the filter are tinted, the line greyed over the
    /// others, and each limit is a dashed line across its column's lane, which
    /// a drag moves.
    ///
    /// The preview's lane is outlined dashed; the pin left of each lane's name
    /// pins or unpins it.
    fn draw_dai_graph(&mut self, ui: &mut egui::Ui, g: Graph) -> GraphOut {
        let Graph {
            names,
            keys,
            preview,
            pass,
            avail,
            span,
            current,
        } = g;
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
        // A lane's pin, at the top left of its gutter (its handle).
        let pin_in = |r: Rect| {
            Rect::from_min_size(
                r.left_top() + Vec2::new(1.0, 1.0),
                Vec2::splat(LANE_HEAD + 2.0),
            )
        };
        let pin_at = |p: Pos2| (0..n).find(|&s| pin_in(slot_rect(s)).contains(p));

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
        // A limit's line is grabbed where it was last drawn, by where the
        // button went down (the drag starts a few pixels on).
        let limit_at = |limits: &[LimitLine], p: Pos2| {
            let off = |l: &LimitLine| (l.y - p.y).abs();
            limits
                .iter()
                .filter(|l| (left..=right).contains(&p.x) && off(l) <= LIMIT_GRAB)
                .min_by(|a, b| off(a).total_cmp(&off(b)))
                .map(|l| (l.column.clone(), l.upper))
        };
        let over_limit = raw_hover.is_some_and(|p| limit_at(&self.dai_panel.limits, p).is_some());
        if resp.drag_started_by(PointerButton::Primary) && !shift {
            let origin = ui.input(|i| i.pointer.press_origin());
            self.dai_panel.limit_drag = origin.and_then(|p| limit_at(&self.dai_panel.limits, p));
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
            && self.dai_panel.limit_drag.is_none()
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
        if let Some(k) = press.filter(|_| resp.clicked()).and_then(pin_at) {
            out.pin = Some(k);
        } else if resp.clicked() && !press.is_some_and(on_grip) {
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
                        None => {
                            let at = (first.min(last), last);
                            match s.range.get().filter(|(k, _)| *k == at) {
                                Some((_, r)) => r,
                                None => {
                                    let r = y_range(&s.values[at.0..=at.1]);
                                    s.range.set(Some((at, r)));
                                    r
                                }
                            }
                        }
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
        // ---- The filter's limits, the one held following the pointer ----
        if resp.drag_stopped() || !resp.dragged() {
            self.dai_panel.limit_drag = None;
        }
        if let (Some((name, upper)), Some(p)) = (self.dai_panel.limit_drag.clone(), press) {
            let lane = names.iter().position(|n| **n == *name);
            if let (Some(k), Some(cond)) = (lane, self.dai_filter.conds.get_mut(&name)) {
                let plot = plot_in(slot_rect(k));
                let (a, b) = ranges[k];
                let t = ((plot.bottom() - p.y) / plot.height()).clamp(0.0, 1.0) as f64;
                let int = (self.dai_panel.series.iter()).any(|(s, v)| *s == keys[k] && v.int);
                let text = limit_text(a + t * (b - a), (b - a) / plot.height() as f64, int);
                *(if upper { &mut cond.hi } else { &mut cond.lo }) = text;
                self.dai_filter.off = false;
                ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
            }
        }
        let mut limits: Vec<LimitLine> = Vec::new();
        for (k, key) in keys.iter().enumerate() {
            let range = (self.dai_filter.column(key.pane, names[k]))
                .is_some_and(|info| info.kind == Kind::Range);
            let cond = self.dai_filter.conds.get(names[k]);
            let Some(cond) = cond.filter(|c| range && c.mode != Mode::Any) else {
                continue;
            };
            let (plot, (a, b)) = (plot_in(slot_rect(k)), ranges[k]);
            for (upper, text) in [(false, &cond.lo), (true, &cond.hi)] {
                let Some(v) = number(text).filter(|v| (a..=b).contains(v)) else {
                    continue;
                };
                let at_most = upper == (cond.mode == Mode::Inside);
                limits.push(LimitLine {
                    lane: k,
                    column: names[k].to_owned(),
                    upper,
                    y: plot.bottom() - ((v - a) / (b - a)) as f32 * plot.height(),
                    label: format!("{} {}", if at_most { "≤" } else { "≥" }, text.trim()),
                });
            }
        }
        let sx = |x: f64| left + ((x - lo) * px_per(lo, hi)) as f32;
        let spans = pass.map(|p| p.spans((lo, hi), sx));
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
            for &(x0, x1, ..) in spans.iter().flatten() {
                painter.rect_filled(
                    Rect::from_x_y_ranges(x0..=x1.min(right), lane.y_range()),
                    0.0,
                    pass_tint(),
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
            let env = Some(&series.env);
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
            let line = |from: usize, to: usize, color: Color32| {
                let (from, to) = (from.max(first), to.min(last));
                if from <= to {
                    draw_series(
                        &lane_painter,
                        plot,
                        values,
                        env,
                        from,
                        to,
                        lo,
                        hi,
                        color,
                        &sx,
                        &sy,
                    );
                }
            };
            match &spans {
                None => line(first, last, LINE),
                Some(spans) => {
                    line(first, last, LINE_OUT);
                    for &(.., a, b) in spans {
                        line(a, b, LINE);
                    }
                }
            }
            for l in limits.iter().filter(|l| l.lane == k) {
                let y = l.y + lane.top() - slot_top(k); // the lane may be gliding
                painter.extend(egui::Shape::dashed_line(
                    &[Pos2::new(left, y), Pos2::new(right, y)],
                    Stroke::new(1.0_f32, TEXT_DEFAULT),
                    4.0,
                    3.0,
                ));
                let text = painter.layout_no_wrap(
                    l.label.clone(),
                    FontId::monospace(11.0),
                    TEXT_BUTTON_HOVER,
                );
                let chip = Align2::RIGHT_CENTER
                    .anchor_size(Pos2::new(right, y), text.size() + Vec2::new(10.0, 2.0));
                painter.rect(
                    chip,
                    0.0,
                    Color32::from_gray(38),
                    Stroke::new(1.0_f32, Color32::from_gray(85)),
                    egui::StrokeKind::Inside,
                );
                painter.galley(chip.min + Vec2::new(5.0, 1.0), text, TEXT_BUTTON_HOVER);
            }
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
            // The pin at the top of the gutter; the head strip: the name at
            // the left, the readout at the right. The preview's lane is
            // outlined dashed.
            let head_y = lane.top() + LANE_HEAD / 2.0;
            let is_preview = preview == Some(k);
            let pin = pin_in(lane);
            let hot = dragging.is_none() && raw_hover.is_some_and(|p| pin.contains(p));
            if hot {
                painter.rect_filled(pin, 0.0, Color32::from_gray(58));
            }
            let ink = match (hot, is_preview) {
                (true, _) => TEXT_BUTTON_HOVER,
                (false, true) => PREVIEW_LINE,
                (false, false) => TEXT_DEFAULT,
            };
            paint_pin(&painter, pin.center(), !is_preview, ink);
            painter.text(
                Pos2::new(plot.left() + 2.0, head_y),
                Align2::LEFT_CENTER,
                names[k],
                FontId::proportional(11.0),
                TEXT_DEFAULT,
            );
            if is_preview {
                dashed_rect(&painter, lane.shrink(0.5), PREVIEW_LINE);
            }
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
        } else if raw_hover.is_some_and(|p| !selecting && pin_at(p).is_some()) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        } else if raw_hover.is_some_and(|p| !selecting && on_grip(p)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        } else if self.dai_panel.limit_drag.is_some()
            || (over_limit && !selecting && !resp.dragged())
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        } else if hover.is_some() && !selecting {
            let x = sx(read_f as f64);
            painter.line_segment(
                [Pos2::new(x, *all_y.start()), Pos2::new(x, *all_y.end())],
                (1.0, Color32::from_gray(200)),
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        self.dai_panel.limits = limits;
        out
    }

    /// The selected columns as a table — `frame | value | value …` —
    /// virtualised (only the visible rows are laid out), with the column names
    /// in a header that stays put while the rows scroll and the current frame
    /// highlighted. Many columns scroll sideways. The rows that `pass` the
    /// filter are tinted, the others dimmed. Each header has its column's
    /// pin; the last is the preview's when `preview`. Returns a clicked frame
    /// and a column whose pin was clicked.
    #[allow(clippy::too_many_arguments)] // what to draw, all from the one caller
    fn draw_dai_table(
        &mut self,
        ui: &mut egui::Ui,
        i: usize,
        dai: &Dai,
        cols: &[usize],
        preview: bool,
        pass: Option<&Pass>,
        span: usize,
        current: usize,
    ) -> (Option<usize>, Option<usize>) {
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
        // A separator and the gaps around it before each column.
        let sep_w = 6.0 + 2.0 * ui.spacing().item_spacing.x;
        let row_w = frame_w + widths.iter().map(|w| w + sep_w).sum::<f32>();
        let (mut jump, mut pin) = (None, None);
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
                    for (n, (&c, &w)) in cols.iter().zip(&widths).enumerate() {
                        let col = &dai.columns[c];
                        let is_preview = preview && n + 1 == cols.len();
                        ui.separator();
                        // The cell: the column's pin, then its name.
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, row_h), Sense::hover());
                        if is_preview {
                            ui.painter().rect_filled(rect, 0.0, ROW_PREVIEW);
                            dashed_rect(ui.painter(), rect.shrink(0.5), PREVIEW_LINE);
                        }
                        let mut cell = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        if pin_button(&mut cell, !is_preview, is_preview)
                            .on_hover_text(if is_preview {
                                t!("dai.pin_hover")
                            } else {
                                t!("dai.unpin_hover")
                            })
                            .clicked()
                        {
                            pin = Some(c);
                        }
                        let mut name = egui::RichText::new(&col.name).strong();
                        if is_preview {
                            name = name.italics();
                        }
                        cell.add(egui::Label::new(name).truncate())
                            .on_hover_text(format!("{} ({})", col.name, type_label(col.ty)));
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
                            let passes = pass.is_none_or(|p| p.contains(f));
                            if pass.is_some() && passes {
                                let row =
                                    Rect::from_min_size(ui.max_rect().min, Vec2::new(row_w, row_h));
                                ui.painter().rect_filled(row, 0.0, pass_tint());
                            }
                            let dim = |t: egui::RichText| if passes { t } else { t.weak() };
                            let label = dim(egui::RichText::new(format!("{f:>7}")).monospace());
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
                                    egui::Label::new(dim(egui::RichText::new(&text).monospace()))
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
        (jump, pin)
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
    /// The pin of this lane clicked: pin or unpin its column.
    pin: Option<usize>,
}

/// What the graph draws.
struct Graph<'a> {
    /// The lanes' columns and series, top to bottom.
    names: &'a [&'a str],
    keys: &'a [SeriesKey],
    /// The previewed column's lane, the last.
    preview: Option<usize>,
    /// The frames passing the filter.
    pass: Option<&'a Pass>,
    /// The height the lanes share, the frames graphed and the playhead's.
    avail: f32,
    span: usize,
    current: usize,
}

/// The note that no frame passes the filter: amber, as the other warnings.
const NONE_PASS: Color32 = Color32::from_rgb(240, 180, 90);

/// A limit's text for the value `v` it was dragged to: as many decimals as the
/// axis tells apart (`step` = one pixel of it), none for a whole-number column.
fn limit_text(v: f64, step: f64, int: bool) -> String {
    let decimals = match int {
        true => 0,
        false => (-step.log10()).ceil().clamp(0.0, 9.0) as usize,
    };
    let s = format!("{v:.decimals$}");
    let s = match s.contains('.') {
        true => s.trim_end_matches('0').trim_end_matches('.'),
        false => &s,
    };
    if s == "-0" { "0" } else { s }.to_owned()
}

/// One column's condition in the filter: its name, what it keeps, and how many
/// frames that is.
fn draw_cond(ui: &mut egui::Ui, name: &str, info: &super::dai_filter::ColInfo, cond: &mut Cond) {
    ui.separator();
    ui.add(egui::Label::new(egui::RichText::new(name).strong()).truncate());
    match info.kind {
        Kind::Range => {
            ui.horizontal(|ui| {
                for (mode, label) in [
                    (Mode::Any, t!("dai.filter_any")),
                    (Mode::Inside, t!("dai.filter_inside")),
                    (Mode::Outside, t!("dai.filter_outside")),
                ] {
                    if ui.selectable_label(cond.mode == mode, label).clicked() {
                        match mode {
                            Mode::Outside if cond.mode != mode => cond.set_outside(),
                            _ => cond.mode = mode,
                        }
                    }
                }
            });
            if cond.mode != Mode::Any {
                let outside = cond.mode == Mode::Outside;
                let field = |ui: &mut egui::Ui, text: &mut String, hint: &str| {
                    ui.add(
                        egui::TextEdit::singleline(text)
                            .font(egui::TextStyle::Monospace)
                            .hint_text(hint)
                            .desired_width(70.0),
                    );
                };
                ui.horizontal(|ui| {
                    ui.label(if outside { "≤" } else { "≥" });
                    field(ui, &mut cond.lo, &t!("dai.filter_min"));
                    if outside {
                        ui.label(t!("dai.filter_or"));
                    } else {
                        ui.label("≤");
                    }
                    field(ui, &mut cond.hi, &t!("dai.filter_max"));
                });
            }
        }
        Kind::Values => {
            // A picked value this media doesn't have stays shown, to unpick it.
            let gone: Vec<(String, usize)> = (cond.values.iter())
                .filter(|v| info.values.iter().all(|(have, _)| have != *v))
                .map(|v| (v.clone(), 0))
                .collect();
            ui.horizontal_wrapped(|ui| {
                for (value, count) in info.values.iter().chain(&gone) {
                    let mut on = cond.values.contains(value);
                    let label = format!("{}  {count}", ellipsize(value, 24));
                    if toggle(ui, &mut on, label)
                        .on_hover_text(t!("dai.filter_value_hover", n = count, value = value))
                        .changed()
                    {
                        if on {
                            cond.values.insert(value.clone());
                        } else {
                            cond.values.remove(value);
                        }
                    }
                }
            });
        }
        Kind::Text => {
            ui.add(
                egui::TextEdit::singleline(&mut cond.text)
                    .hint_text(t!("dai.filter_contains"))
                    .desired_width(f32::INFINITY),
            );
        }
    }
    ui.weak(match (info.kept, info.kind, info.range) {
        (Some(n), ..) => t!("dai.filter_kept", n = n),
        (None, Kind::Range, Some((a, b))) => t!(
            "dai.filter_from_to",
            min = crate::dai::fmt_float(a),
            max = crate::dai::fmt_float(b)
        ),
        _ => t!("dai.filter_any_value"),
    });
}

/// A side of the window that folds away.
#[derive(Clone, Copy, Debug, Hash, PartialEq)]
enum Side {
    /// The column list, at the left.
    List,
    /// The filter, at the right.
    Filter,
}

/// The divider `rect` between `side` and the view, with a button at its middle
/// that folds the side away (`hidden`: brings it back). Returns whether the
/// button was clicked.
fn divider(ui: &mut egui::Ui, rect: Rect, side: Side, hidden: bool) -> bool {
    let painter = ui.painter_at(rect);
    let line = Color32::from_gray(60);
    painter.line_segment([rect.center_top(), rect.center_bottom()], (1.0, line));
    let button = Rect::from_center_size(rect.center(), Vec2::new(DIVIDER_W, DIVIDER_BUTTON_H));
    let resp = ui
        .interact(
            button,
            egui::Id::unique(("dai_fold_button", side)),
            Sense::click(),
        )
        .on_hover_text(match (side, hidden) {
            (Side::List, true) => t!("dai.list_show"),
            (Side::List, false) => t!("dai.list_hide"),
            (Side::Filter, true) => t!("dai.filter_show"),
            (Side::Filter, false) => t!("dai.filter_hide"),
        });
    let (fill, ink) = if resp.hovered() {
        (BUTTON_HOVER_FILL, TEXT_BUTTON_HOVER)
    } else {
        (Color32::from_gray(50), TEXT_BUTTON)
    };
    painter.rect_filled(button, 0.0, fill);
    // A chevron towards where the side goes: the list left to fold and right
    // to unfold, the filter the other way round.
    let c = button.center();
    let d = if hidden == (side == Side::List) {
        2.0
    } else {
        -2.0
    };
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
/// more frames than pixels. A lone frame between lines is a dot.
#[allow(clippy::too_many_arguments)]
fn draw_series(
    painter: &egui::Painter,
    plot: Rect,
    values: &[f64],
    env: Option<&EnvCache>,
    first: usize,
    last: usize,
    lo: f64,
    hi: f64,
    color: Color32,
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
        let key = [
            first as u64,
            last as u64,
            lo.to_bits(),
            hi.to_bits(),
            plot.left().to_bits() as u64,
            plot.width().to_bits() as u64,
        ];
        let cached = env.and_then(|e| {
            let e = e.borrow();
            e.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone())
        });
        let columns = cached.unwrap_or_else(|| {
            let v = envelope(values, first, spans);
            if let Some(e) = env {
                let mut e = e.borrow_mut();
                if e.len() >= ENV_CACHED {
                    e.remove(0);
                }
                e.push((key, v.clone()));
            }
            v
        });
        let mut mesh = egui::Mesh::default();
        for (c, range) in columns.into_iter().enumerate() {
            if let Some((mn, mx)) = range {
                let x = plot.left() + c as f32;
                let rect = Rect::from_min_max(
                    Pos2::new(x, sy(mx) - 0.5),
                    Pos2::new(x + 1.0, sy(mn) + 0.5),
                );
                mesh.add_colored_rect(rect, color);
            }
        }
        painter.add(mesh);
    } else {
        let mut run: Vec<Pos2> = Vec::new();
        let flush = |run: &mut Vec<Pos2>| {
            if run.len() > 1 {
                painter.add(egui::Shape::line(std::mem::take(run), (1.5, color)));
            } else if let Some(p) = run.pop() {
                painter.circle_filled(p, 1.0, color);
            }
        };
        // By the whole view's frames: a part of it is drawn like the rest.
        let dots = ((hi - lo) as f32) < plot.width() / 6.0;
        for (f, &v) in values.iter().enumerate().take(last + 1).skip(first) {
            if v.is_finite() {
                let p = Pos2::new(sx(f as f64), sy(v));
                if dots {
                    painter.circle_filled(p, 2.5, color);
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

/// The previewed column's fill, in the list and the table header.
const ROW_PREVIEW: Color32 = Color32::from_rgb(0x22, 0x2f, 0x42);
/// The previewed column's dashed outline, in the list and around its lane.
const PREVIEW_LINE: Color32 = Color32::from_rgb(0x5a, 0xa0, 0xf0);

/// A column's pin, at the right of its row: solid when `pinned`, outlined
/// otherwise — clear on the previewed row, faint on the others.
fn pin_button(ui: &mut egui::Ui, pinned: bool, preview: bool) -> egui::Response {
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
fn paint_pin(p: &egui::Painter, c: Pos2, solid: bool, ink: Color32) {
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
fn dashed_rect(p: &egui::Painter, r: Rect, color: Color32) {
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

    fn panel(pinned: &[&str], preview: Option<&str>) -> DaiPanel {
        DaiPanel {
            columns: pinned.iter().map(|c| c.to_string()).collect(),
            preview: preview.map(String::from),
            ..Default::default()
        }
    }

    fn state(p: &DaiPanel) -> (Vec<&str>, Option<&str>) {
        let pinned = p.columns.iter().map(String::as_str).collect();
        (pinned, p.preview.as_deref())
    }

    /// A plain click previews, replacing the last preview and never a
    /// pinned column; Ctrl + click pins and unpins, the preview staying.
    /// A series grown frame by frame equals the one built over the whole
    /// span at once; a text column meeting a new category asks to be rebuilt
    /// (it moves the others on the axis).
    #[test]
    fn a_series_extends_as_the_span_grows() {
        let dir = crate::testutil::fixture_dir("dai_series_grow");
        let files = crate::testutil::write_png_run(&dir, 6, 2, 2);
        std::fs::write(
            dir.join("frame.csv"),
            "n;txt\n1;a\n2;b\n3,5;a\n4;b\n;a\n6;c\n",
        )
        .unwrap();
        let media = crate::media::load_sequence(&files, "frame".into()).unwrap();
        let dai = crate::dai::load(&files, true).dai.expect("the csv");
        let col = |name: &str| dai.columns.iter().position(|c| c.name == name).unwrap();
        let (n, txt) = (col("n"), col("txt"));
        let bits = |s: &Series| s.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        let mut s = Series::build(&dai, &media, n, 2);
        for span in 3..=6 {
            assert!(s.extend(&dai, &media, n, span));
        }
        assert_eq!(bits(&s), bits(&Series::build(&dai, &media, n, 6)));

        let mut t = Series::build(&dai, &media, txt, 3);
        assert!(t.extend(&dai, &media, txt, 5), "no new category");
        assert_eq!(bits(&t), bits(&Series::build(&dai, &media, txt, 5)));
        assert!(!t.extend(&dai, &media, txt, 6), "'c' is new");
    }

    #[test]
    fn a_click_previews_and_ctrl_click_pins() {
        let mut p = panel(&[], None);
        p.click("a", false);
        p.click("b", false);
        assert_eq!(
            state(&p),
            (vec![], Some("b")),
            "nothing pinned: today's view"
        );
        p.click("c", true);
        assert_eq!(state(&p), (vec!["c"], Some("b")));
        p.click("d", false);
        assert_eq!(
            state(&p),
            (vec!["c"], Some("d")),
            "the pin survives the click"
        );
        p.click("c", false);
        assert_eq!(
            state(&p),
            (vec!["c"], None),
            "a pinned column is not previewed"
        );
        p.click("d", false);
        p.pin("d");
        assert_eq!(
            state(&p),
            (vec!["c", "d"], None),
            "pinning the preview takes it"
        );
        p.click("c", true);
        assert_eq!(state(&p), (vec!["d"], None));
    }

    /// Lanes reorder among the pinned; the preview dropped among them is
    /// pinned there, and a pinned lane dropped on the preview goes last.
    #[test]
    fn dropping_lanes_reorders_and_pins_the_preview() {
        let mut p = panel(&["a", "b", "c"], Some("x"));
        p.drop_lane(&["a", "b", "c", "x"], 3, 1);
        assert_eq!(state(&p), (vec!["a", "x", "b", "c"], None));
        let mut p = panel(&["a", "b", "c"], Some("x"));
        p.drop_lane(&["a", "b", "c", "x"], 0, 3);
        assert_eq!(state(&p), (vec!["b", "c", "a"], Some("x")));
        p.drop_lane(&["b", "c", "a", "x"], 2, 0);
        assert_eq!(state(&p), (vec!["a", "b", "c"], Some("x")));
    }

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
            draw_series(
                &painter,
                plot,
                &values,
                None,
                0,
                n - 1,
                lo,
                hi,
                LINE,
                &sx,
                &sy,
            );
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
