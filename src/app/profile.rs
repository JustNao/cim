//! A line's samples: each media's pixel intensities along a line (the
//! editable amber line, `line_profile`, or a kept line probe), which the
//! Probe panel's Frame graph plots (`canvas/probe_graph.rs`) and its Over
//! time graph measures; and the plots' axis ticks.

use super::*;
use crate::histo::fmt_value;

impl CimApp {
    /// Sample pane `idx`'s current frame intensity at `npts` evenly spaced points
    /// along the image-space line `lp` (see [`samples_on`]); a frame that isn't
    /// decoded yet reads as all `NaN`.
    pub(super) fn line_samples(&self, idx: usize, lp: LineProfile, npts: usize) -> Vec<f32> {
        let f = self.frame_disp(idx);
        match self.panes[idx].media.resident(f) {
            Some(frame) => samples_on(&frame, lp, npts),
            None => vec![f32::NAN; npts],
        }
    }
}

/// How many points a line is sampled at: one per pixel of its length.
pub(super) fn line_points(lp: LineProfile) -> usize {
    ((lp.b - lp.a).length().round() as usize + 1).clamp(2, 4096)
}

/// `frame`'s intensity at `npts` evenly spaced points along the image-space
/// line `lp`. Points that fall outside the frame (pages can differ in size)
/// read as `NaN`, so a plotted curve simply breaks there.
pub(super) fn samples_on(
    frame: &crate::media::FrameData,
    lp: LineProfile,
    npts: usize,
) -> Vec<f32> {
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
