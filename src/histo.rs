//! The maths behind the Transformations histogram and the LUT editor (§9):
//! the pane's **level histogram** ([`LevelHist`], fine enough to push through
//! a tone curve exactly), the one value↔pixel axis map ([`value_to_x`]), the
//! plot's columns, its statistics, the **8-bit output histogram** a curve
//! produces, and the editor's curve **presets**. Pure — no egui, no app state —
//! so every edge case (empty, constant, NaN, inverted axes) is unit-tested here.

// `!(a > b)` is used on purpose throughout: unlike `a <= b` it is also true
// when either side is NaN, which is exactly the "no usable span / count" case.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use crate::curve::{Curve, LEVEL_MAX, MAX_POINTS};

/// Bins of a float frame's histogram (integer frames get one bin per value).
pub const FLOAT_BINS: usize = 4096;
/// At most this many non-empty bins and the plot draws one bar per value
/// (labels / classes) instead of a filled area.
pub const FEW_VALUES: usize = 16;
/// Gamma of the Gamma preset: `level = 255 · t^(1/γ)`.
pub const GAMMA: f32 = 2.2;
/// Strength of the Log preset: `level = 255 · ln(1 + k·t) / ln(1 + k)`.
pub const LOG_K: f32 = 100.0;
/// Points a shaped preset is sampled into — short of [`MAX_POINTS`], so a few
/// can still be added by hand.
pub const PRESET_POINTS: usize = MAX_POINTS - 4;

/// A frame's histogram of display **levels** (its samples for a single-channel
/// frame, the Rec. 709 luminance for a colour one), over its finite extent.
///
/// Bin `i` stands for the value [`value(i)`](Self::value) — `min + i·step` — and
/// holds the samples nearest it: for an integer frame `step` is 1, so a bin is
/// exactly one value and the output histogram is exact. NaN and ±∞ are left
/// out entirely (of the bins, the extent and the mean).
#[derive(Clone, Debug, PartialEq)]
pub struct LevelHist {
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub bins: Vec<u64>,
    /// The frame holds integers (u8 / u16), so values print and snap whole.
    pub integer: bool,
    /// Samples counted (the finite ones).
    pub total: u64,
    pub mean: f64,
    /// The sample type's full range top (`255` / `65535`), `None` for floats.
    pub dtype_max: Option<f32>,
}

impl LevelHist {
    /// From per-value counts of an integer frame (`counts[v]` = samples equal
    /// to `v`), trimmed to the values present. `None` when every count is 0.
    pub fn from_integer_counts(counts: &[u64], dtype_max: f32) -> Option<Self> {
        let first = counts.iter().position(|&c| c > 0)?;
        let last = counts.iter().rposition(|&c| c > 0)?;
        let bins = counts[first..=last].to_vec();
        let total: u64 = bins.iter().sum();
        let sum: f64 = bins
            .iter()
            .enumerate()
            .map(|(i, &c)| (first + i) as f64 * c as f64)
            .sum();
        Some(Self {
            min: first as f32,
            max: last as f32,
            step: 1.0,
            bins,
            integer: true,
            total,
            mean: sum / total as f64,
            dtype_max: Some(dtype_max),
        })
    }

    /// The value bin `i` stands for.
    pub fn value(&self, i: usize) -> f32 {
        if i + 1 >= self.bins.len() {
            self.max
        } else {
            self.min + i as f32 * self.step
        }
    }

    /// Bin index of float `v` on an `n`-bin grid over `[min, max]` (nearest).
    pub fn float_bin(v: f32, min: f32, max: f32, n: usize) -> usize {
        if n <= 1 || max <= min {
            return 0;
        }
        let t = ((v - min) / (max - min) * (n - 1) as f32).round();
        (t.max(0.0) as usize).min(n - 1)
    }

    /// The bin grid [`float_bin`](Self::float_bin) bins into.
    pub fn float_step(min: f32, max: f32, n: usize) -> f32 {
        if n <= 1 || max <= min {
            0.0
        } else {
            (max - min) / (n - 1) as f32
        }
    }

    /// One value only (the "constant image" state): nothing to map.
    pub fn is_constant(&self) -> bool {
        self.max <= self.min
    }

    /// Bins holding at least one sample.
    pub fn distinct(&self) -> usize {
        self.bins.iter().filter(|&&c| c > 0).count()
    }

    /// The bin holding more than half of the samples (a nodata fill, a
    /// saturated sky…), which flattens a linear plot to nothing else.
    pub fn spike(&self) -> Option<usize> {
        if self.distinct() < 2 {
            return None;
        }
        self.bins
            .iter()
            .position(|&c| c.saturating_mul(2) > self.total)
    }

    /// The **peak** (mode): the fullest of 256 equal groups over the extent —
    /// what the eye reads as the peak, not single-value noise — reported as
    /// the fullest bin inside it, so it is a real sample value (a whole number
    /// on an integer frame).
    pub fn peak(&self) -> Option<usize> {
        let n = self.bins.len();
        let groups = n.min(256);
        let group = |g: usize| (g * n / groups)..((g + 1) * n / groups);
        let best = (0..groups).max_by_key(|&g| {
            // Ties go to the first group, as the old mode line did.
            let s: u64 = self.bins[group(g)].iter().sum();
            (s, std::cmp::Reverse(g))
        })?;
        let r = group(best);
        let start = r.start;
        let (i, &c) = self.bins[r]
            .iter()
            .enumerate()
            .max_by_key(|&(i, &c)| (c, std::cmp::Reverse(i)))?;
        (c > 0).then_some(start + i)
    }

    /// Samples at or below `v`, spreading each bin uniformly over its width
    /// (`value ± step/2`) — the cumulative curve behind [`columns`].
    fn mass_below(&self, cum: &[u64], v: f32) -> f64 {
        let n = self.bins.len();
        if self.step <= 0.0 || n == 1 {
            return if v >= self.min {
                self.total as f64
            } else {
                0.0
            };
        }
        let u = ((v - self.min) / self.step + 0.5) as f64;
        if u.is_nan() || u <= 0.0 {
            return 0.0;
        }
        if u >= n as f64 {
            return self.total as f64;
        }
        let i = u.floor() as usize;
        cum[i] as f64 + (u - i as f64) * self.bins[i] as f64
    }
}

/// A histogram's cumulative count, for the LUT editor's % column: the share
/// of samples at or below a value, and back. Each bin's count spreads over its
/// width, as in [`columns`].
pub struct Cdf<'a> {
    h: &'a LevelHist,
    cum: Vec<u64>,
}

impl<'a> Cdf<'a> {
    pub fn new(h: &'a LevelHist) -> Self {
        let mut cum = Vec::with_capacity(h.bins.len() + 1);
        let mut acc = 0u64;
        cum.push(0);
        for &c in &h.bins {
            acc += c;
            cum.push(acc);
        }
        Self { h, cum }
    }

    /// Percent (`0..=100`) of the samples at or below `v`.
    pub fn percent_at(&self, v: f32) -> f64 {
        if self.h.total == 0 {
            return 0.0;
        }
        (self.h.mass_below(&self.cum, v) / self.h.total as f64 * 100.0).clamp(0.0, 100.0)
    }

    /// The value with `pct` percent of the samples at or below it (the inverse
    /// of [`percent_at`](Self::percent_at), by bisection over the extent).
    pub fn value_at(&self, pct: f64) -> f32 {
        let h = self.h;
        let half = h.step * 0.5;
        let (mut a, mut b) = (h.min - half, h.max + half);
        let target = pct.clamp(0.0, 100.0) / 100.0 * h.total as f64;
        for _ in 0..48 {
            let mid = 0.5 * (a + b);
            if h.mass_below(&self.cum, mid) < target {
                a = mid;
            } else {
                b = mid;
            }
        }
        (0.5 * (a + b)).clamp(h.min, h.max)
    }
}

/// A plot's value axis. Everything that maps values to pixels goes through
/// [`value_to_x`] / [`x_to_value`], which never divide by an empty span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis {
    pub min: f32,
    pub max: f32,
}

impl Axis {
    pub fn new(min: f32, max: f32) -> Self {
        Self { min, max }
    }

    /// No usable span: `max <= min`, or either end not finite.
    pub fn is_empty(&self) -> bool {
        !(self.max > self.min) || !(self.max - self.min).is_finite()
    }

    /// Grown to take in `[lo, hi]` (non-finite ends are ignored).
    pub fn including(self, lo: f32, hi: f32) -> Self {
        let mut a = self;
        if lo.is_finite() {
            a.min = a.min.min(lo);
        }
        if hi.is_finite() {
            a.max = a.max.max(hi);
        }
        a
    }

    /// An axis that can be drawn: a degenerate one (a constant image, or a
    /// curve collapsed onto one value) becomes a small span centred on its
    /// value, so its single bar lands in the middle.
    pub fn drawable(self) -> Self {
        if !self.is_empty() {
            return self;
        }
        let c = if self.min.is_finite() { self.min } else { 0.0 };
        let r = (c.abs() * 0.5).max(1.0);
        Self::new(c - r, c + r)
    }
}

/// The x pixel of value `v` on `axis`, drawn over `[left, left + width]`.
/// Returns `left` for an empty axis or a NaN value; never non-finite.
pub fn value_to_x(v: f32, axis: Axis, left: f32, width: f32) -> f32 {
    if axis.is_empty() {
        return left;
    }
    let t = (v - axis.min) / (axis.max - axis.min);
    if t.is_nan() {
        return left;
    }
    left + t.clamp(-1.0, 2.0) * width
}

/// The value at x pixel `x` (the inverse of [`value_to_x`]); `axis.min` for an
/// empty axis or a zero width.
pub fn x_to_value(x: f32, axis: Axis, left: f32, width: f32) -> f32 {
    if axis.is_empty() || !(width > 0.0) {
        return if axis.min.is_finite() { axis.min } else { 0.0 };
    }
    axis.min + (x - left) / width * (axis.max - axis.min)
}

/// The samples falling in each of `n` equal columns across `axis` — the
/// plotted histogram, at the plot's own resolution. Each bin's count spreads
/// over its width, so columns narrower or wider than a bin both come out
/// smooth (no comb from a bin-per-column ratio that isn't whole).
pub fn columns(h: &LevelHist, axis: Axis, n: usize) -> Vec<f64> {
    if n == 0 || axis.is_empty() {
        return vec![0.0; n];
    }
    let mut cum = Vec::with_capacity(h.bins.len() + 1);
    let mut acc = 0u64;
    cum.push(0);
    for &c in &h.bins {
        acc += c;
        cum.push(acc);
    }
    let edge = |c: usize| axis.min + (axis.max - axis.min) * c as f32 / n as f32;
    let mut prev = h.mass_below(&cum, edge(0));
    (0..n)
        .map(|c| {
            let next = h.mass_below(&cum, edge(c + 1));
            let m = (next - prev).max(0.0);
            prev = next;
            m
        })
        .collect()
}

/// A count's height on the plot, `0..=1` against the tallest `peak`:
/// linear, or `ln(1 + count) / ln(1 + peak)` on the log scale.
pub fn height(count: f64, peak: f64, log: bool) -> f32 {
    if !(peak > 0.0) || !(count > 0.0) {
        return 0.0;
    }
    let h = if log {
        count.ln_1p() / peak.ln_1p()
    } else {
        count / peak
    };
    h.clamp(0.0, 1.0) as f32
}

/// The 256-level histogram of the **displayed** result: every bin pushed
/// through `curve` (the very `map_u8` a render tabulates, so on an integer
/// frame it is exact).
pub fn output_histogram(h: &LevelHist, curve: &Curve) -> [u64; 256] {
    let map = curve.map_u8();
    let mut out = [0u64; 256];
    for (i, &c) in h.bins.iter().enumerate() {
        if c > 0 {
            out[map(h.value(i)) as usize] += c;
        }
    }
    out
}

/// The LUT editor's preset curves. All are ordinary piecewise-linear
/// [`Curve`]s: picking one writes a manual curve like any edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Linear,
    Gamma,
    Log,
    Equalize,
    Manual,
}

impl Preset {
    pub const ORDER: [Preset; 5] = [
        Preset::Linear,
        Preset::Gamma,
        Preset::Log,
        Preset::Equalize,
        Preset::Manual,
    ];
}

/// The curve preset `p` gives between black `lo` and white `hi` (`None` for
/// Manual, which is not a shape). Gamma and Log are sampled into
/// [`PRESET_POINTS`] points, denser where they bend; Equalize puts its points at
/// even steps of the histogram's cumulative count inside `[lo, hi]`. An empty
/// window, or Equalize with no samples in it, falls back to Linear.
pub fn preset_curve(p: Preset, lo: f32, hi: f32, hist: Option<&LevelHist>) -> Option<Curve> {
    let integer = hist.is_some_and(|h| h.integer);
    if p == Preset::Manual {
        return None;
    }
    if !(hi > lo) || !lo.is_finite() || !hi.is_finite() || p == Preset::Linear {
        return Some(Curve::linear(lo, hi));
    }
    let n = PRESET_POINTS;
    let shaped = |f: &dyn Fn(f32) -> f32| -> Vec<[f32; 2]> {
        (0..n)
            .map(|i| {
                // Quadratic spacing: both shapes are steepest near black.
                let t = (i as f32 / (n - 1) as f32).powi(2);
                [lo + t * (hi - lo), f(t) * LEVEL_MAX]
            })
            .collect()
    };
    let pts = match p {
        Preset::Gamma => shaped(&|t| t.powf(1.0 / GAMMA)),
        Preset::Log => shaped(&|t| (LOG_K * t).ln_1p() / LOG_K.ln_1p()),
        Preset::Equalize => match hist.and_then(|h| equalize_points(h, lo, hi, n)) {
            Some(p) => p,
            None => return Some(Curve::linear(lo, hi)),
        },
        Preset::Linear | Preset::Manual => unreachable!(),
    };
    Some(tidy(pts, lo, hi, integer))
}

/// Equalize: `n` points at even quantiles of the samples inside `[lo, hi]`,
/// each at the level of its quantile.
fn equalize_points(h: &LevelHist, lo: f32, hi: f32, n: usize) -> Option<Vec<[f32; 2]>> {
    let mut cum = Vec::with_capacity(h.bins.len() + 1);
    let mut acc = 0u64;
    cum.push(0);
    for &c in &h.bins {
        acc += c;
        cum.push(acc);
    }
    let (m0, m1) = (h.mass_below(&cum, lo), h.mass_below(&cum, hi));
    let mass = m1 - m0;
    if !(mass > 0.0) {
        return None;
    }
    // The inverse of the cumulative curve, by bisection (it is monotonic).
    let inverse = |target: f64| -> f32 {
        let (mut a, mut b) = (lo, hi);
        for _ in 0..48 {
            let mid = 0.5 * (a + b);
            if h.mass_below(&cum, mid) < target {
                a = mid;
            } else {
                b = mid;
            }
        }
        0.5 * (a + b)
    };
    Some(
        (0..n)
            .map(|i| {
                let q = i as f64 / (n - 1) as f64;
                let v = match i {
                    0 => lo,
                    _ if i == n - 1 => hi,
                    _ => inverse(m0 + q * mass),
                };
                [v, q as f32 * LEVEL_MAX]
            })
            .collect(),
    )
}

/// Points into a clean curve: whole values on an integer frame, levels to a
/// tenth, ends at exactly `lo` / `hi`, and one point per value (the first).
fn tidy(pts: Vec<[f32; 2]>, lo: f32, hi: f32, integer: bool) -> Curve {
    let mut out: Vec<[f32; 2]> = Vec::with_capacity(pts.len());
    let last = pts.len() - 1;
    for (i, [v, l]) in pts.into_iter().enumerate() {
        let v = match i {
            0 => lo,
            _ if i == last => hi,
            _ if integer => v.round().clamp(lo, hi),
            _ => v.clamp(lo, hi),
        };
        let l = (l * 10.0).round() / 10.0;
        let len = out.len();
        match out.last_mut() {
            // The end must win its value, so it replaces an interior point
            // rounded onto it.
            Some(p) if p[0] == v && i == last && len > 1 => *p = [v, l],
            Some(p) if p[0] >= v => {}
            _ => out.push([v, l]),
        }
    }
    Curve::from_points(&out)
}

/// Which preset `curve` is: the one that produced it (`last`, when the curve is
/// still exactly that), else Linear for a plain two-point window, else Manual.
pub fn preset_of(curve: &Curve, last: Option<(Preset, Curve)>) -> Preset {
    match last {
        Some((p, c)) if c == *curve => p,
        _ if curve.is_linear() => Preset::Linear,
        _ => Preset::Manual,
    }
}

/// Where `+ Add` puts a point: midway along the widest gap between two
/// neighbours, at the curve's own level there (so the shape doesn't change).
pub fn add_point(curve: &Curve, integer: bool) -> Option<[f32; 2]> {
    let p = curve.points();
    let (i, gap) = p
        .windows(2)
        .enumerate()
        .map(|(i, w)| (i, w[1][0] - w[0][0]))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    if !(gap > 0.0) || (integer && gap < 2.0) {
        return None;
    }
    let mut v = p[i][0] + gap / 2.0;
    if integer {
        v = v.round();
    }
    Some([v, (curve.level(v) * 10.0).round() / 10.0])
}

/// A value for the UI: whole numbers grouped by plain spaces (`12 147`, the
/// default fonts may lack a thin space), floats to 4 significant digits.
pub fn fmt_value(v: f32, integer: bool) -> String {
    if !v.is_finite() {
        return "—".into();
    }
    if integer || (v.fract() == 0.0 && v.abs() < 1e7) {
        return group_digits(v.round() as i64);
    }
    let a = v.abs();
    if a >= 1e5 || a < 1e-3 {
        return format!("{v:.3e}");
    }
    let decimals = (3 - a.log10().floor() as i32).clamp(0, 6) as usize;
    format!("{v:.decimals$}")
}

fn group_digits(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3 + 1);
    if n < 0 {
        out.push('-');
    }
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u8_hist(values: &[u8]) -> LevelHist {
        let mut counts = vec![0u64; 256];
        for &v in values {
            counts[v as usize] += 1;
        }
        LevelHist::from_integer_counts(&counts, 255.0).unwrap()
    }

    #[test]
    fn the_axis_map_never_divides_by_an_empty_span() {
        for axis in [
            Axis::new(5.0, 5.0),
            Axis::new(9.0, 2.0),
            Axis::new(f32::NAN, 3.0),
            Axis::new(0.0, f32::NAN),
            Axis::new(f32::NEG_INFINITY, f32::INFINITY),
        ] {
            assert!(axis.is_empty(), "{axis:?}");
            for v in [0.0, 5.0, f32::NAN, f32::INFINITY, -1e30] {
                let x = value_to_x(v, axis, 10.0, 300.0);
                assert_eq!(x, 10.0, "{axis:?} {v}");
                assert!(x_to_value(x, axis, 10.0, 300.0).is_finite() || axis.min.is_nan());
            }
            let d = axis.drawable();
            assert!(
                !d.is_empty() && d.min.is_finite() && d.max.is_finite(),
                "{d:?}"
            );
            let cols = columns(&u8_hist(&[3, 4]), axis, 8);
            assert_eq!(cols, vec![0.0; 8]);
        }
        // A constant image's axis centres its value.
        let d = Axis::new(7.0, 7.0).drawable();
        assert_eq!(value_to_x(7.0, d, 0.0, 100.0), 50.0);
        // An ordinary axis maps ends to ends, and stays finite far outside.
        let a = Axis::new(100.0, 200.0);
        assert_eq!(value_to_x(150.0, a, 0.0, 100.0), 50.0);
        assert!(value_to_x(f32::INFINITY, a, 0.0, 100.0).is_finite());
        assert_eq!(x_to_value(25.0, a, 0.0, 100.0), 125.0);
    }

    #[test]
    fn columns_keep_every_sample_and_dont_comb() {
        let h = u8_hist(&(0..=255).collect::<Vec<u8>>());
        let a = Axis::new(-0.5, 255.5);
        // 256 values over 300 columns: smooth, no empty column.
        let cols = columns(&h, a, 300);
        assert!((cols.iter().sum::<f64>() - 256.0).abs() < 1e-6);
        assert!(cols.iter().all(|&c| c > 0.5), "{cols:?}");
        // Over fewer columns than values, the same total.
        let cols = columns(&h, a, 37);
        assert!((cols.iter().sum::<f64>() - 256.0).abs() < 1e-6);
    }

    #[test]
    fn stats_of_special_histograms() {
        let h = u8_hist(&[0, 0, 0, 0, 0, 10, 20]);
        assert_eq!(h.spike(), Some(0));
        assert_eq!(h.distinct(), 3);
        assert_eq!(h.peak(), Some(0));
        let c = u8_hist(&[42, 42]);
        assert!(c.is_constant());
        assert_eq!(c.spike(), None);
        assert_eq!((c.min, c.max, c.mean), (42.0, 42.0, 42.0));
        let m = u8_hist(&[10, 20, 20, 30]);
        assert_eq!(m.value(m.peak().unwrap()), 20.0);
        assert_eq!(m.mean, 20.0);
    }

    #[test]
    fn identity_on_u8_reproduces_the_input_histogram() {
        let vals: Vec<u8> = (0..5000u32).map(|i| ((i * 37) % 256) as u8).collect();
        let h = u8_hist(&vals);
        let out = output_histogram(&h, &Curve::linear(0.0, 255.0));
        let mut want = [0u64; 256];
        for &v in &vals {
            want[v as usize] += 1;
        }
        assert_eq!(out, want);
    }

    #[test]
    fn the_end_bins_hold_exactly_the_clipped_samples() {
        let vals: Vec<u8> = (0..=255).collect();
        let h = u8_hist(&vals);
        let (lo, hi) = (10.0, 200.0);
        let out = output_histogram(&h, &Curve::linear(lo, hi));
        let black = vals.iter().filter(|&&v| v as f32 <= lo).count() as u64;
        let white = vals.iter().filter(|&&v| v as f32 >= hi).count() as u64;
        assert_eq!((out[0], out[255]), (black, white));
        assert_eq!(out.iter().sum::<u64>(), 256);
    }

    fn assert_monotonic_pinned(c: &Curve, lo: f32, hi: f32) {
        let p = c.points();
        assert_eq!(p[0], [lo, 0.0]);
        assert_eq!(*p.last().unwrap(), [hi, 255.0]);
        for w in p.windows(2) {
            assert!(w[1][0] >= w[0][0] && w[1][1] >= w[0][1], "{p:?}");
        }
    }

    #[test]
    fn presets_are_monotonic_with_pinned_ends() {
        let vals: Vec<u16> = (0..20000u32)
            .map(|i| (300 + (i * i) % 9000) as u16)
            .collect();
        let mut counts = vec![0u64; 65536];
        for &v in &vals {
            counts[v as usize] += 1;
        }
        let h = LevelHist::from_integer_counts(&counts, 65535.0).unwrap();
        for p in [Preset::Linear, Preset::Gamma, Preset::Log, Preset::Equalize] {
            for (lo, hi) in [(620.0, 9800.0), (300.0, 305.0), (5000.0, 5000.0)] {
                let c = preset_curve(p, lo, hi, Some(&h)).unwrap();
                assert_monotonic_pinned(&c, lo, hi);
                assert_eq!(preset_of(&c, Some((p, c))), p);
            }
        }
        // Gamma brightens: the midpoint lands above the linear 127.5.
        let g = preset_curve(Preset::Gamma, 0.0, 1000.0, Some(&h)).unwrap();
        assert!(g.level(500.0) > 140.0);
        // Equalize with nothing inside the window falls back to Linear.
        let e = preset_curve(Preset::Equalize, 20000.0, 30000.0, Some(&h)).unwrap();
        assert!(e.is_linear());
        assert_eq!(preset_curve(Preset::Manual, 0.0, 1.0, None), None);
        // Float presets keep fractional values.
        let f = preset_curve(Preset::Log, 0.0, 1.0, None).unwrap();
        assert_monotonic_pinned(&f, 0.0, 1.0);
        assert!(f.points()[1][0] > 0.0 && f.points()[1][0] < 0.01);
    }

    #[test]
    fn the_cdf_reads_like_the_clip_percentile() {
        // 1000 values 0..=999, once each.
        let mut counts = vec![0u64; 65536];
        counts[..1000].fill(1);
        let h = LevelHist::from_integer_counts(&counts, 65535.0).unwrap();
        let d = Cdf::new(&h);
        assert!((d.percent_at(99.5) - 10.0).abs() < 1e-9);
        assert_eq!(d.percent_at(-5.0), 0.0);
        assert_eq!(d.percent_at(5000.0), 100.0);
        for p in [0.1, 10.0, 50.0, 99.9] {
            assert!((d.percent_at(d.value_at(p)) - p).abs() < 1e-3, "{p}");
        }
        assert_eq!((d.value_at(0.0), d.value_at(100.0)), (0.0, 999.0));
    }

    #[test]
    fn add_keeps_the_shape() {
        let c = Curve::from_points(&[[0.0, 0.0], [100.0, 200.0], [1000.0, 255.0]]);
        let p = add_point(&c, true).unwrap();
        assert_eq!(p[0], 550.0);
        assert!((p[1] - c.level(550.0)).abs() < 0.06);
        assert_eq!(add_point(&Curve::linear(3.0, 4.0), true), None);
    }

    #[test]
    fn values_print_whole_or_to_four_digits() {
        assert_eq!(fmt_value(12147.0, true), "12 147");
        assert_eq!(fmt_value(1340.9766, true), "1 341");
        assert_eq!(fmt_value(-1234567.0, true), "-1 234 567");
        assert_eq!(fmt_value(471.0, true), "471");
        assert_eq!(fmt_value(0.123456, false), "0.1235");
        assert_eq!(fmt_value(12.34567, false), "12.35");
        assert_eq!(fmt_value(f32::NAN, false), "—");
    }
}
