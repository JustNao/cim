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
use super::plot_zoom::{Gestures, PlotZoom};
use super::profile::{fmt_tick, nice_ticks};
use super::*;
use crate::dai::categories;
use crate::dai::{ColType, Dai};
use std::sync::Arc;

mod columns;
mod filter_ui;
mod graph;
mod table;
use columns::*;
use filter_ui::*;
use graph::*;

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
    pick: Option<((u64, &'static str), String)>,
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
    /// The graph's visible frame range, and a range selection being dragged
    /// (right-drag, or Shift + drag): the comparison plots' own gestures.
    zoom: PlotZoom,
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

/// The tint over the frames that pass the filter, in the graph and the table.
fn pass_tint() -> Color32 {
    PASS_TINT
}

/// One graphed column: a number per frame (NaN where it has none) and, for a
/// text column, the categories those numbers index.
struct Series {
    values: Vec<f64>,
    /// The frames whose value was worked out ([`crate::dai::Dai::filled`]);
    /// empty when the DAI has none.
    filled: Vec<bool>,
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
            filled: Vec::new(),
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
            s.mark_filled(dai, media, column, span);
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

    /// Read which of the frames up to `span` were worked out.
    fn mark_filled(
        &mut self,
        dai: &crate::dai::Dai,
        media: &media::Media,
        column: usize,
        span: usize,
    ) {
        if dai.any_filled() {
            self.filled.truncate(span);
            let new = self.filled.len()..span;
            self.filled
                .extend(new.map(|f| dai.filled(media, f, column)));
        }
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
            self.filled.truncate(span);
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
        self.mark_filled(dai, media, column, span);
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
        // Moved with Ctrl: it may dock on a side of the view.
        if let Some((at, down, ctrl, size)) = self.dai_panel.window.moved.take() {
            self.own_side_drag(PanelKind::Dai, at, down, ctrl, size);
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
            self.dai_panel.zoom = PlotZoom::default();
            self.dai_panel.y_zoom.clear();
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
            self.draw_dai_time(&mut ui, i, &dai);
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
}

/// `[lo, hi]` kept inside the sequence and at least `MIN_SPAN` wide (or the
/// whole sequence, when that is shorter), shifted rather than squashed at an end.
/// The graph's frame axis over `span` frames: each frame's half-step on
/// either side.
fn frames_axis(span: usize) -> (f64, f64) {
    (-0.5, span as f64 - 0.5)
}

#[cfg(test)]
fn clamp_range(lo: f64, hi: f64, span: usize) -> (f64, f64) {
    super::plot_zoom::clamp_to(lo, hi, frames_axis(span), MIN_SPAN)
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
                &[],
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

    #[test]
    fn a_lane_range_pads_and_survives_flat_or_empty_series() {
        assert_eq!(y_range(&[f64::NAN]), (0.0, 1.0));
        assert_eq!(y_range(&[2.0, 2.0]), (1.5, 2.5));
        let (lo, hi) = y_range(&[0.0, f64::NAN, 10.0]);
        assert!((lo + 0.5).abs() < 1e-12 && (hi - 10.5).abs() < 1e-12);
    }
}
