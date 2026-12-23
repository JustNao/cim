//! What the windows comparing media share — **Zone statistics**
//! (`region_stats.rs`) and **Line profile** (`app/profile.rs`): the media table
//! (a colour swatch, the name ellipsized to the room the window leaves, four
//! number columns; a row click selects the media) and the themed line plot of
//! values along a position axis. The plot theme itself (background, grid,
//! hover cursor, tooltip) is the histogram's (`hist_lut.rs`).

use super::hist_lut::{fade, paint_series_tip, BG, CURSOR, GRID};
use crate::app::plot_zoom::PlotZoom;
use crate::app::probes::{add_dashed, Dash};
use crate::app::profile::{fmt_tick, nice_ticks};
use crate::app::*;
use crate::histo::{self, fmt_value};

const COL_SWATCH: f32 = 22.0;
const COL_GAP: f32 = 6.0;
const ROW_PAD: f32 = 6.0;
const ROW_H: f32 = 22.0;
const HEAD_H: f32 = 16.0;
/// Space between rows.
const ROW_GAP: f32 = 2.0;
const ROW_HOVER: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x2e);
const TABLE_TEXT: Color32 = Color32::from_rgb(0xe2, 0xe2, 0xe2);

/// One media's row of a comparison table.
pub(in crate::app) struct MediaRow {
    pub idx: usize,
    pub name: String,
    pub color: Color32,
    /// One per column.
    pub cells: Vec<String>,
    /// Highlighted: the selected media (the Zone statistics reference).
    pub selected: bool,
    /// The swatch is this dash in grey (the lines coloured by probe tell
    /// media apart by dash), not a bar of `color`.
    pub dash: Option<Dash>,
    /// Its lines are hidden from the graph: the row is dimmed.
    pub dimmed: bool,
}

/// A comparison table's columns: the number headers, their widths, and from which one on the numbers are muted (the deltas).
pub(in crate::app) struct MediaColumns {
    pub heads: Vec<String>,
    /// The least each column takes; a wider value widens it.
    pub widths: Vec<f32>,
    pub muted_from: usize,
}

impl MediaColumns {
    /// μ / σ / min / max of a series — the Line profile's and Measure's table.
    pub(in crate::app) fn series_stats() -> Self {
        Self {
            heads: vec![
                t!("zone.mu").into_owned(),
                t!("zone.sigma").into_owned(),
                t!("stats.min").into_owned(),
                t!("stats.max").into_owned(),
            ],
            widths: vec![46.0, 42.0, 46.0, 46.0],
            muted_from: 4,
        }
    }
}

/// The height [`media_table`] takes for `rows` rows.
pub(in crate::app) fn media_table_height(rows: usize) -> f32 {
    HEAD_H + rows as f32 * (ROW_H + ROW_GAP)
}

/// The table, `w` wide: a header (`MEDIA` as a caption, the number headers
/// as they are — an uppercase style would turn μ / σ into Μ / Σ), then one
/// clickable row per media. Names are ellipsized to the width left once the
/// numbers are placed, so widening the window shows more of them. Returns the
/// clicked row's media and the one under the pointer.
pub(in crate::app) fn media_table(
    ui: &mut egui::Ui,
    w: f32,
    cols: &MediaColumns,
    rows: &[MediaRow],
) -> (Option<usize>, Option<usize>) {
    let mut clicked = None;
    let mut hovered = None;
    // Each number column at least as wide as its widest value or header, so a
    // long value (`3299.0571`) pushes the name over instead of writing over
    // its neighbour.
    let text_w = |s: &str, font: FontId| {
        ui.fonts_mut(|f| f.layout_no_wrap(s.to_owned(), font, MUTED).size().x)
    };
    let widths: Vec<f32> = (0..cols.heads.len())
        .map(|k| {
            rows.iter()
                .map(|r| text_w(&r.cells[k], FontId::monospace(12.0)))
                .fold(text_w(&cols.heads[k], FontId::proportional(12.0)), f32::max)
                .max(cols.widths[k])
                .ceil()
        })
        .collect();
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = ROW_GAP;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, HEAD_H - ROW_GAP), Sense::hover());
        let (_, name, nums) = columns(rect, &widths);
        let p = ui.painter();
        p.text(
            Pos2::new(name.left(), rect.bottom()),
            Align2::LEFT_BOTTOM,
            caption(t!("zone.media")).text(),
            FontId::proportional(10.0),
            MUTED,
        );
        for (r, h) in nums.iter().zip(&cols.heads) {
            p.text(
                Pos2::new(r.right(), rect.bottom()),
                Align2::RIGHT_BOTTOM,
                h,
                FontId::proportional(12.0),
                MUTED,
            );
        }
        for row in rows {
            let r = table_row(ui, w, cols, &widths, row);
            if r.clicked() {
                clicked = Some(row.idx);
            }
            if r.hovered() {
                hovered = Some(row.idx);
            }
        }
    });
    (clicked, hovered)
}

/// A row `rect`'s columns: swatch, name (what is left), the numbers.
fn columns(rect: Rect, widths: &[f32]) -> (Rect, Rect, Vec<Rect>) {
    let inner = rect.shrink2(Vec2::new(ROW_PAD, 0.0));
    let mut right = inner.right();
    let mut nums = vec![Rect::NOTHING; widths.len()];
    for k in (0..widths.len()).rev() {
        let left = right - widths[k];
        nums[k] = Rect::from_x_y_ranges(left..=right, inner.y_range());
        right = left - COL_GAP;
    }
    let swatch = Rect::from_x_y_ranges(inner.left()..=inner.left() + COL_SWATCH, inner.y_range());
    let name = Rect::from_x_y_ranges(swatch.right() + COL_GAP..=right, inner.y_range());
    (swatch, name, nums)
}

fn table_row(
    ui: &mut egui::Ui,
    w: f32,
    cols: &MediaColumns,
    widths: &[f32],
    row: &MediaRow,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, ROW_H), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    if row.selected {
        p.rect_filled(rect, 0.0, ROW_SELECTED_FILL);
    } else if resp.hovered() {
        p.rect_filled(rect, 0.0, ROW_HOVER);
    }
    let (swatch, name, nums) = columns(rect, widths);
    let fade = |c: Color32| {
        if row.dimmed {
            c.gamma_multiply(0.35)
        } else {
            c
        }
    };
    match row.dash {
        Some(dash) => add_dashed(
            p,
            vec![swatch.left_center(), swatch.right_center()],
            false,
            Stroke::new(1.5_f32, fade(TABLE_TEXT)),
            dash,
        ),
        None => {
            p.rect_filled(
                Rect::from_center_size(
                    Pos2::new(swatch.left() + 8.0, swatch.center().y),
                    Vec2::new(16.0, 3.0),
                ),
                0.0,
                fade(row.color),
            );
        }
    }
    let text = if row.dimmed { MUTED } else { TABLE_TEXT };
    let mut job = egui::text::LayoutJob::single_section(
        row.name.clone(),
        egui::TextFormat::simple(FontId::proportional(12.0), text),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(name.width().max(8.0));
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let elided = galley.elided;
    p.galley(
        Pos2::new(name.left(), name.center().y - galley.size().y / 2.0),
        galley,
        text,
    );
    // The values can be selected and copied (a drag over them selects
    // rather than clicking the row).
    for (k, (r, text)) in nums.iter().zip(&row.cells).enumerate() {
        let col = if k < cols.muted_from && !row.dimmed {
            TABLE_TEXT
        } else {
            MUTED
        };
        let builder = egui::UiBuilder::new()
            .max_rect(*r)
            .layout(egui::Layout::right_to_left(egui::Align::Center));
        ui.scope_builder(builder, |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .font(FontId::monospace(12.0))
                        .color(col),
                )
                .selectable(true)
                .wrap_mode(egui::TextWrapMode::Extend),
            );
        });
    }
    // A name cut to fit its column shows whole on hover.
    if elided {
        resp.on_hover_text(&row.name)
    } else {
        resp
    }
}

/// The positions' labels under the line plot (the values' column on its left
/// is as wide as its widest label).
const X_LABELS_H: f32 = 16.0;
/// The narrowest part the plot zooms to, in samples.
const MIN_SAMPLES: f64 = 4.0;
/// Headroom above the plot's top value.
const TOP_PAD: f32 = 6.0;
/// The exact extremes' labels, brighter than the ticks'.
const EXTREME: Color32 = Color32::from_rgb(0xd6, 0xd6, 0xd6);

/// How [`draw_line_plot_styled`] draws one line: its dash, the group it
/// belongs to (lines of one group are selected, singled out and faded
/// together — a probe's line in each media) and the name its tooltip gives.
pub(in crate::app) struct LineStyle {
    pub dash: Dash,
    pub group: usize,
    pub label: Option<String>,
}

impl LineStyle {
    /// A solid line, its own group.
    pub fn plain(group: usize) -> Self {
        Self {
            dash: Dash::Solid,
            group,
            label: None,
        }
    }
}

/// A line plot of values along a position axis (`0..=x_max`), in the
/// histogram's theme: one line per `series` entry (`(colour, values)`, evenly
/// spaced, broken at NaN), drawn as `styles` says (index-aligned: dash,
/// group), the y axis spanning every finite value exactly, its ends labelled
/// with the true min / max and nice ticks between. `selected` and `focus` are
/// groups. The hover snaps to a sample, draws the cursor line and, on the line
/// nearest the cursor's height, a dot and a `value · position` tooltip.
/// `zoom` is the part of the axis shown (its gestures are handled here); the
/// y axis then spans the values in view. Returns the hovered position and the
/// line the hover reports.
#[allow(clippy::too_many_arguments)]
pub(in crate::app) fn draw_line_plot_styled(
    ui: &mut egui::Ui,
    size: Vec2,
    series: &[(Color32, &[f32])],
    styles: &[LineStyle],
    selected: Option<usize>,
    focus: Option<usize>,
    x: XAxis,
    zoom: &mut PlotZoom,
) -> (Option<f32>, Option<usize>) {
    let XAxis {
        max: x_max,
        unit,
        marker,
    } = x;
    let x_max = x_max.max(1e-3);
    let n = series.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
    // Samples per unit of the axis.
    let density = (n.max(2) - 1) as f64 / x_max as f64;
    let (outer, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    // The gestures need the plot's rect, whose left edge hangs on the labels of
    // the values in view: they read the one last drawn.
    let rect_id = resp.id.with("plot");
    let drawn = ui.data(|d| d.get_temp::<Rect>(rect_id)).unwrap_or(outer);
    let full = (0.0, x_max as f64);
    let (lo, hi) = zoom.interact(ui, &resp, drawn, full, MIN_SAMPLES / density);
    // The samples in view (one on the edge counts, whatever its rounding).
    let first = (lo * density - 1e-6).ceil().max(0.0) as usize;
    let last = ((hi * density + 1e-6).floor() as usize).min(n.saturating_sub(1));
    let in_view = |v: &[f32]| first.min(v.len())..(last + 1).min(v.len());
    let (mut ymin, mut ymax) = (f32::INFINITY, f32::NEG_INFINITY);
    for v in series.iter().flat_map(|(_, v)| v[in_view(v)].iter()) {
        if v.is_finite() {
            ymin = ymin.min(*v);
            ymax = ymax.max(*v);
        }
    }
    let has_data = ymin <= ymax;
    if ymax <= ymin {
        // No data (the ±∞ seeds survive; never NaN), or a flat line: a unit
        // span from it.
        let c = if has_data { ymin } else { 0.0 };
        (ymin, ymax) = (c, c + 1.0);
    }
    let font = FontId::monospace(10.0);
    let yt = nice_ticks(ymin as f64, ymax as f64, 5);
    let extremes = [
        (t!("stats.min"), ymin, false),
        (t!("stats.max"), ymax, true),
    ]
    .map(|(tag, v, top)| (format!("{tag} {}", fmt_extreme(v)), top));

    // The values' column: as wide as its widest label, so none is cut.
    let label_w =
        |s: &str| ui.fonts_mut(|f| f.layout_no_wrap(s.to_owned(), font.clone(), MUTED).size().x);
    let mut y_labels_w = yt
        .values
        .iter()
        .map(|&v| label_w(&fmt_tick(v, yt.step)))
        .fold(0.0, f32::max);
    if has_data {
        for (s, _) in &extremes {
            y_labels_w = y_labels_w.max(label_w(s));
        }
    }
    let plot = Rect::from_min_max(
        outer.min + Vec2::new(y_labels_w + 10.0, TOP_PAD),
        outer.max - Vec2::new(0.0, X_LABELS_H),
    );
    if !plot.is_positive() {
        return (None, None);
    }
    ui.data_mut(|d| d.insert_temp(rect_id, plot));
    let painter = ui.painter_at(outer);
    painter.rect_filled(plot, 0.0, BG);
    let sx = |x: f32| plot.left() + ((x as f64 - lo) / (hi - lo)) as f32 * plot.width();
    let shown = lo as f32..=hi as f32;
    let sy = |y: f32| plot.bottom() - (y - ymin) / (ymax - ymin) * plot.height();
    let grid = Stroke::new(1.0_f32, GRID);

    // Values: nice ticks between the exact ends, which carry min / max.
    for v in yt.values.iter().map(|&v| v as f32) {
        let y = sy(v);
        if !(plot.top() + 10.0..=plot.bottom() - 10.0).contains(&y) {
            continue;
        }
        painter.hline(plot.x_range(), y, grid);
        painter.text(
            Pos2::new(plot.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            fmt_tick(v as f64, yt.step),
            font.clone(),
            MUTED,
        );
    }
    if has_data {
        for (text, top) in extremes {
            let y = if top { plot.top() } else { plot.bottom() };
            painter.hline(plot.x_range(), y, grid);
            painter.text(
                Pos2::new(plot.left() - 6.0, y),
                Align2::RIGHT_CENTER,
                text,
                font.clone(),
                EXTREME,
            );
        }
    }
    // Positions along the axis (frames count from 0, like the frame bar), and
    // only on whole frames.
    let xt = nice_ticks(lo, hi, 6);
    for label in xt.values.iter().map(|&v| v as f32) {
        let v = label;
        if !shown.contains(&v) || (unit == XUnit::Frame && label.fract() != 0.0) {
            continue;
        }
        let x = sx(v);
        painter.vline(x, plot.y_range(), grid);
        // The ends' labels hang inside the plot, so neither is cut off.
        let align = if x < plot.left() + 12.0 {
            Align2::LEFT_TOP
        } else if x > plot.right() - 12.0 {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        painter.text(
            Pos2::new(x, plot.bottom() + 3.0),
            align,
            fmt_tick(label as f64, xt.step),
            font.clone(),
            MUTED,
        );
    }
    // Where the timeline stands, under the lines.
    if let Some(m) = marker.filter(|m| shown.contains(m)) {
        painter.vline(sx(m), plot.y_range(), Stroke::new(1.0_f32, MARKER));
    }

    let x_of = |k: usize, n: usize| sx(k as f32 / (n - 1).max(1) as f32 * x_max);

    // The hover first: the sample under the cursor and the line it reports.
    let hovering = resp
        .hover_pos()
        .filter(|p| plot.contains(*p) && !zoom.selecting());
    let x_under = |pos: Pos2| lo + ((pos.x - plot.left()) / plot.width()) as f64 * (hi - lo);
    let hover = hovering.map(|pos| {
        if n < 2 {
            return (pos, None);
        }
        // Never the one past the edge of a zoomed plot.
        let k = ((x_under(pos) * density).round() as usize)
            .max(first)
            .min(last);
        let ys: Vec<Option<f32>> = series
            .iter()
            .map(|(_, v)| v.get(k).filter(|v| v.is_finite()).map(|&v| sy(v)))
            .collect();
        (pos, Some((k, histo::closest_series(&ys, pos.y))))
    });
    let lines = painter.with_clip_rect(plot.expand(1.0));
    for s in group_order(styles, selected, focus) {
        let (col, vals) = series[s];
        let mut run: Vec<Pos2> = Vec::new();
        let group = styles[s].group;
        let col = fade(col, group, focus);
        // A labelled line (a probe's) is thickened while singled out.
        let width = if focus == Some(group) && styles[s].label.is_some() {
            2.2
        } else {
            1.4
        };
        let stroke = Stroke::new(width, col);
        // One sample more on each side, for the line to reach the edges.
        let (a, b) = (first.saturating_sub(1), last + 2);
        if (b - a) as f32 > plot.width() * 1.5 {
            // More samples than pixels: a min / max bar per pixel column (each
            // reaching the sample before it, so a steep line has no gaps), one
            // mesh — not a polyline through every sample, which a long
            // timeline made tens of thousands of points a paint.
            let color = col;
            let mut mesh = egui::Mesh::default();
            let mut bar: Option<(i64, f32, f32)> = None;
            let mut prev: Option<f32> = None;
            let flush = |bar: Option<(i64, f32, f32)>, mesh: &mut egui::Mesh| {
                if let Some((c, mn, mx)) = bar {
                    let x = plot.left() + c as f32;
                    let r = Rect::from_min_max(
                        Pos2::new(x, sy(mx) - 0.7),
                        Pos2::new(x + 1.0, sy(mn) + 0.7),
                    );
                    mesh.add_colored_rect(r, color);
                }
            };
            for (k, &v) in vals.iter().enumerate().take(b).skip(a) {
                if !v.is_finite() {
                    flush(bar.take(), &mut mesh);
                    prev = None;
                    continue;
                }
                let c = (x_of(k, vals.len()) - plot.left()).floor() as i64;
                bar = match bar {
                    Some((bc, mn, mx)) if bc == c => Some((c, mn.min(v), mx.max(v))),
                    other => {
                        flush(other, &mut mesh);
                        let p = prev.unwrap_or(v);
                        Some((c, v.min(p), v.max(p)))
                    }
                };
                prev = Some(v);
            }
            flush(bar, &mut mesh);
            lines.add(mesh);
            continue;
        }
        for (k, &v) in vals.iter().enumerate().take(b).skip(a) {
            if v.is_finite() {
                run.push(Pos2::new(x_of(k, vals.len()), sy(v)));
            } else if !run.is_empty() {
                add_dashed(
                    &lines,
                    std::mem::take(&mut run),
                    false,
                    stroke,
                    styles[s].dash,
                );
            }
        }
        if run.len() >= 2 {
            add_dashed(&lines, run, false, stroke, styles[s].dash);
        }
    }
    zoom.paint_band(ui, plot, (lo, hi));

    let Some((pos, h)) = hover else {
        return (None, None);
    };
    let Some((k, s)) = h else {
        return (Some(x_under(pos) as f32), None);
    };
    let xv = k as f32 / (n - 1) as f32 * x_max;
    let x = sx(xv);
    painter.vline(x, plot.y_range(), Stroke::new(1.0_f32, CURSOR));
    if let Some(s) = s {
        let (col, vals) = series[s];
        let v = vals[k];
        let dot = Pos2::new(x, sy(v));
        painter.circle(dot, 3.5, col, Stroke::new(1.5_f32, BG));
        let value = fmt_value(v, v.fract() == 0.0);
        let value = match &styles[s].label {
            Some(l) => format!("{l} \u{b7} {value}"),
            None => value,
        };
        let text = match unit {
            XUnit::Px => t!(
                "profile.tip",
                value = value,
                pos = fmt_tick(xv as f64, xt.step / 10.0)
            ),
            XUnit::Frame => t!(
                "measure.tip",
                value = value,
                frame = crate::app::util::frame_label(xv.round().max(0.0) as usize)
            ),
            XUnit::Named(name) => t!(
                "measure.curve_tip",
                value = value,
                pos = fmt_tick(xv as f64, xt.step / 10.0),
                unit = name
            ),
        };
        paint_series_tip(ui, plot, dot, col, text.into_owned());
    }
    (Some(xv), s)
}

/// The order the lines are painted in, last on top: the others, then the
/// `selected` group's, then the `focus` group's.
pub(super) fn group_order(
    styles: &[LineStyle],
    selected: Option<usize>,
    focus: Option<usize>,
) -> Vec<usize> {
    let rank = |g: usize| {
        if Some(g) == focus {
            2
        } else if Some(g) == selected {
            1
        } else {
            0
        }
    };
    let mut order: Vec<usize> = (0..styles.len()).collect();
    order.sort_by_key(|&s| rank(styles[s].group));
    order
}

/// The line plot's x axis: it spans `0..=max`, the samples spread evenly over it.
pub(in crate::app) struct XAxis<'a> {
    pub max: f32,
    pub unit: XUnit<'a>,
    /// A position to mark with a vertical line (the shown frame).
    pub marker: Option<f32>,
}

/// What the x axis counts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum XUnit<'a> {
    /// Pixels along a line, from 0.
    Px,
    /// Timeline frames, labelled from 0 like the frame bar (`util::frame_label`).
    Frame,
    /// A plugin's own, by name.
    Named(&'a str),
}

/// The shown-frame marker on a temporal plot.
const MARKER: Color32 = crate::app::PLAYHEAD_COL;

/// The line plot's exact min / max: at most two decimals, trailing zeros
/// dropped, whole numbers grouped like the other values (`12 345`, `0.5`).
fn fmt_extreme(v: f32) -> String {
    let r = (v as f64 * 100.0).round() / 100.0;
    if r.fract() == 0.0 {
        return fmt_value(r as f32, true);
    }
    let s = format!("{r:.2}");
    s.trim_end_matches('0').to_owned()
}

#[cfg(test)]
mod tests {
    use super::{fmt_extreme, group_order, LineStyle};

    /// The selected probe's lines are painted over the others, the singled
    /// out one's over everything.
    #[test]
    fn lines_paint_selected_then_focused_last() {
        let styles: Vec<LineStyle> = [0, 1, 2, 1].into_iter().map(LineStyle::plain).collect();
        assert_eq!(group_order(&styles, None, None), vec![0, 1, 2, 3]);
        assert_eq!(group_order(&styles, Some(1), None), vec![0, 2, 1, 3]);
        assert_eq!(group_order(&styles, Some(0), Some(1)), vec![2, 0, 1, 3]);
        assert_eq!(group_order(&styles, Some(5), None), vec![0, 1, 2, 3]);
    }

    #[test]
    fn extremes_keep_two_decimals_at_most() {
        assert_eq!(fmt_extreme(12345.0), "12 345");
        assert_eq!(fmt_extreme(0.5), "0.5");
        assert_eq!(fmt_extreme(7.12345), "7.12");
        assert_eq!(fmt_extreme(-0.004), "0");
        assert_eq!(fmt_extreme(1.999), "2");
    }
}
