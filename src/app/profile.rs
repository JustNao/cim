//! The **Line profile** tab: samples each media's pixel intensities along the
//! editable amber line (`line_profile`, drawn with shift + right-drag) and plots
//! them — pixel position on the x axis, native intensity on the y axis — on the
//! shared comparison line plot (`canvas::draw_line_plot`), one line per media in
//! its colour, with the comparison table (`canvas::media_table`) underneath.

use super::canvas::{
    draw_line_plot, media_table, media_table_height, media_table_hovered, MediaColumns, MediaRow,
    XAxis, XUnit,
};
use super::*;
use crate::histo::fmt_value;

impl CimApp {
    /// Sample pane `idx`'s current frame intensity at `npts` evenly spaced points
    /// along the image-space line `lp`. Points that fall outside this pane's frame
    /// (pages can differ in size) — or a frame that isn't decoded yet — read as
    /// `NaN`, so the plotted curve simply breaks there.
    fn line_samples(&self, idx: usize, lp: LineProfile, npts: usize) -> Vec<f32> {
        let f = self.frame_disp(idx);
        let Some(frame) = self.panes[idx].media.resident(f) else {
            return vec![f32::NAN; npts];
        };
        let [w, h] = frame.size;
        (0..npts)
            .map(|k| {
                let t = k as f32 / (npts - 1).max(1) as f32;
                let p = lp.a + (lp.b - lp.a) * t;
                let (x, y) = (p.x.floor() as i64, p.y.floor() as i64);
                if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
                    frame.intensity_at(x as usize, y as usize)
                } else {
                    f32::NAN
                }
            })
            .collect()
    }

    /// The **Line profile** window. Appears while a line exists (drawing one with
    /// shift + right-drag opens it on release, clearing it closes it): every
    /// shown media's values along it on one line plot (y spanning
    /// the values, the exact min / max at its ends), and a table of each media's
    /// μ / σ / min / max along the line — the Zone statistics window's theme.
    /// A row click selects the media.
    pub(super) fn draw_profile(&mut self, ctx: &egui::Context) {
        let Some(lp) = self.line_profile else { return };
        // Re-established below only while the pointer is actually over the plot,
        // so a collapsed window / a cursor that left clears the green marker.
        let prev_hover = self.line_hover;
        self.line_hover = None;

        // Sample every shown media along the line (shared x axis = the line's
        // image-space length in pixels). Colour stays keyed on the pane index,
        // so a media keeps its colour whichever others are hidden.
        let length = (lp.b - lp.a).length();
        let npts = (length.round() as usize + 1).clamp(2, 4096);
        let series: Vec<(usize, Vec<f32>)> = self
            .visible_indices()
            .into_iter()
            .map(|i| (i, self.line_samples(i, lp, npts)))
            .collect();
        let table: Vec<MediaRow> = series
            .iter()
            .map(|(i, vals)| {
                let integer = self.panes[*i]
                    .media
                    .resident(self.frame_disp(*i))
                    .is_some_and(|f| !f.is_float());
                MediaRow {
                    idx: *i,
                    name: self.pane_name(*i),
                    color: media_color(*i),
                    cells: line_cells(vals, integer),
                    selected: *i == self.current,
                }
            })
            .collect();
        let cols = MediaColumns {
            heads: [
                t!("zone.mu").into_owned(),
                t!("zone.sigma").into_owned(),
                t!("stats.min").into_owned(),
                t!("stats.max").into_owned(),
            ],
            widths: [46.0, 42.0, 46.0, 46.0],
            muted_from: 4,
        };
        let table_h = media_table_height(table.len());
        let current = self.current;

        // The window's cross (like the Media / Transformations panels') clears
        // the line, which is what closes this window in the first place.
        let mut open = true;
        let mut pick = None;
        let mut clear = false;
        let mut hover = None;
        egui::Window::new(t!("profile.title"))
            .fade_in(false)
            .fade_out(false)
            .id(Id::unique("line_profile"))
            .default_pos(window_pos(ctx, 560.0))
            .scroll(false)
            .resizable(true)
            .default_width(560.0)
            .default_height(380.0 + table_h)
            .min_width(320.0)
            .show_closable(ctx, &mut open, |ui| {
                let w = ui.available_width();
                ui.spacing_mut().item_spacing.y = 10.0;
                // The plot takes the height the table and the button leave.
                let below = table_h + ui.spacing().interact_size.y + 20.0;
                let plot_h = (ui.available_height() - below).max(160.0);
                let refs: Vec<(Color32, &[f32])> = series
                    .iter()
                    .map(|(i, v)| (media_color(*i), v.as_slice()))
                    .collect();
                // The selected media's line draws over the rest.
                let selected = series.iter().position(|(i, _)| *i == current);
                // A hovered table row singles its media's line out.
                let hovered = media_table_hovered(ui);
                let focus = series.iter().position(|(i, _)| Some(*i) == hovered);
                hover = draw_line_plot(
                    ui,
                    Vec2::new(w, plot_h),
                    &refs,
                    selected,
                    focus,
                    XAxis {
                        max: length,
                        unit: XUnit::Px,
                        marker: None,
                    },
                );
                pick = media_table(ui, w, &cols, &table);
                clear = ui.button(t!("profile.clear_line")).clicked();
            });
        self.line_hover = hover;
        if clear || !open {
            self.line_profile = None;
        }
        if let Some(i) = pick {
            self.focus_media(i);
        }
        // The panes draw before this window, so a hover change reaches their green
        // marker only on the next frame: ask for one (only when it actually moved,
        // so a resting cursor doesn't spin the loop).
        if self.line_hover != prev_hover {
            ctx.request_repaint();
        }
    }
}

/// A media's row along the line: μ, σ, min, max of its finite samples
/// (dashes when the line misses its frame).
pub(super) fn line_cells(vals: &[f32], integer: bool) -> [String; 4] {
    let finite: Vec<f64> = vals
        .iter()
        .filter(|v| v.is_finite())
        .map(|&v| v as f64)
        .collect();
    if finite.is_empty() {
        return std::array::from_fn(|_| "—".to_owned());
    }
    let n = finite.len() as f64;
    let mean = finite.iter().sum::<f64>() / n;
    let var = finite.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n;
    let (lo, hi) = finite
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &v| {
            (a.min(v), b.max(v))
        });
    [mean, var.sqrt(), lo, hi].map(|v| fmt_value(v as f32, integer))
}

/// Draw `text` anchored at `pos` over a dark box, so a crosshair readout stays
/// legible on top of the axis tick label it covers.
pub(super) fn label_box(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: String,
    font: FontId,
    color: Color32,
) {
    let galley = painter.layout_no_wrap(text, font, color);
    let rect = align.anchor_size(pos, galley.size());
    painter.rect_filled(rect.expand(2.0), 0.0, Color32::from_black_alpha(220));
    painter.galley(rect.min, galley, color);
}

/// Axis ticks: the values (multiples of `step`) and the step itself, which
/// sets how many decimals a label needs.
pub(super) struct Ticks {
    pub values: Vec<f64>,
    pub step: f64,
}

/// Format `v` to the decimals `step` resolves — a tick's own step, or a finer
/// one (`step / 10`) for a readout that should say a little more than the axis.
/// In `f64` with the decimals derived rather than fixed: epoch-sized DAI values
/// stepping by units, or a range spanning 1e-4, both label distinctly.
pub(super) fn fmt_tick(v: f64, step: f64) -> String {
    let dec = if step.is_finite() && step > 0.0 {
        (-step.log10().floor()).clamp(0.0, 12.0) as usize
    } else {
        2
    };
    let s = format!("{v:.dec$}");
    // `-0`, `-0.00`: a value that rounds to zero has no sign worth showing.
    if s.starts_with('-') && s[1..].chars().all(|c| c == '0' || c == '.') {
        s[1..].to_string()
    } else {
        s
    }
}

/// "Nice" evenly spaced ticks spanning `[min, max]` (roughly `target` of
/// them), at 1/2/5 × 10ⁿ so the labels read cleanly. Values are
/// `start + i·step` rather than accumulated, so they don't drift off the grid.
pub(super) fn nice_ticks(min: f64, max: f64, target: usize) -> Ticks {
    // Both ends are finite by construction (the plot's own axis ranges), so an
    // empty or inverted span is the only degenerate case to guard.
    if max <= min {
        return Ticks {
            values: vec![min],
            step: nice_num(min.abs(), false) / 10.0,
        };
    }
    let range = nice_num(max - min, false);
    let step = nice_num(range / (target.max(2) - 1) as f64, true).max(f64::MIN_POSITIVE);
    let start = (min / step).floor();
    let end = (max / step).ceil();
    // Cap the count so a degenerate step can't loop unboundedly.
    let n = ((end - start) as usize + 1).min(64);
    Ticks {
        values: (0..n).map(|i| (start + i as f64) * step).collect(),
        step,
    }
}

/// Round `x` to a "nice" number: the nearest (or, when `round` is false, the
/// smallest enclosing) 1/2/5/10 × 10ⁿ.
fn nice_num(x: f64, round: bool) -> f64 {
    if x <= 0.0 {
        return 1.0;
    }
    let exp = x.log10().floor();
    let frac = x / 10f64.powf(exp);
    let nice = if round {
        if frac < 1.5 {
            1.0
        } else if frac < 3.0 {
            2.0
        } else if frac < 7.0 {
            5.0
        } else {
            10.0
        }
    } else if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * 10f64.powf(exp)
}

#[cfg(test)]
mod tests {
    use super::{fmt_tick, nice_ticks};

    fn labels(min: f64, max: f64) -> Vec<String> {
        let t = nice_ticks(min, max, 6);
        t.values.iter().map(|&v| fmt_tick(v, t.step)).collect()
    }

    /// Every tick gets a label of its own, whatever the range's magnitude: an
    /// epoch timestamp (which f32 can only step by 128) and a span of 1e-4
    /// (which two fixed decimals print as one repeated number) included.
    #[test]
    fn tick_labels_are_distinct_at_any_scale() {
        for (lo, hi) in [
            (0.0, 1.0),
            (1_700_000_000.0, 1_700_000_050.0),
            (48.856_61, 48.856_69),
            (-0.003, 0.002),
            (0.0, 65535.0),
        ] {
            let l = labels(lo, hi);
            let mut uniq = l.clone();
            uniq.dedup();
            assert_eq!(uniq, l, "{lo}..{hi}");
            assert!(l.len() >= 2, "{lo}..{hi}: {l:?}");
        }
        assert_eq!(labels(0.0, 10.0)[1], "2");
        assert_eq!(fmt_tick(-0.0001, 0.01), "0.00");
    }
}
