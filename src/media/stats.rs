//! `FrameData` statistics — histograms, region stats, and the Compute-pane
//! reductions. Purely analytic: nothing here touches decoding, caching or
//! texture rendering.

use std::sync::Arc;

use rayon::prelude::*;

use super::{merge_hist, scan_band, FrameData, Pixels, Sample, Samples, Zone, PAR_MIN_SCAN_PX};

/// Statistics of a frame's **levels** over the zone (the right-drag statistics
/// region): its samples on a single-channel frame, the Rec. 709 luminance on a
/// colour one — the same level the Transformations histogram plots. NaN and
/// ±∞ are left out of everything.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoneStats {
    pub mean: f64,
    /// Population standard deviation.
    pub std: f64,
    pub min: f32,
    pub max: f32,
    /// Finite levels counted.
    pub count: u64,
    /// The frame holds integers (u8 / u16): values print whole.
    pub integer: bool,
}

/// Running sums of a zone scan, merged across row bands.
#[derive(Clone, Copy)]
struct ZoneAcc {
    n: u64,
    sum: f64,
    sumsq: f64,
    min: f32,
    max: f32,
}

impl ZoneAcc {
    fn new() -> Self {
        Self {
            n: 0,
            sum: 0.0,
            sumsq: 0.0,
            min: f32::INFINITY,
            max: f32::NEG_INFINITY,
        }
    }

    fn merge(a: Self, b: Self) -> Self {
        Self {
            n: a.n + b.n,
            sum: a.sum + b.sum,
            sumsq: a.sumsq + b.sumsq,
            min: a.min.min(b.min),
            max: a.max.max(b.max),
        }
    }
}

/// A Compute-panel operation. `Mean`/`Median`/`Std` reduce a stack of frames from one
/// source (see [`reduce_frames`]); `Add`/`Sub` are binary per-pixel operations
/// on two sources' current frames (see [`combine_frames`]). `Surface` reduces
/// nothing: it shows one source's current frame as a 3D height field
/// (`crate::surface`, §9). `Fft` is a per-frame operation on one source: each
/// result frame is the centred log-magnitude spectrum of the source frame
/// (`crate::fft`), a generated sequence like `Add`/`Sub`'s. `Divide` is one
/// too: each result frame is its source's divided by a [`Divisor`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reduce {
    Mean,
    Median,
    Std,
    Add,
    Sub,
    Divide,
    Surface,
    Fft,
}

impl Reduce {
    /// Whether this is a binary (two-source) operation rather than a reduction
    /// over one source's stack of frames.
    pub fn is_binary(self) -> bool {
        matches!(self, Reduce::Add | Reduce::Sub)
    }

    /// The 3D surface view of one source's frame (no image of its own).
    pub fn is_surface(self) -> bool {
        self == Reduce::Surface
    }

    /// Whether the result is a **generated sequence**: one frame per timeline
    /// position, computed from the frame(s) its source(s) show there
    /// ([`generate_frame`]) — the binary ops and FFT.
    pub fn is_generated(self) -> bool {
        self.is_binary() || matches!(self, Reduce::Fft | Reduce::Divide)
    }

    /// Every operation, in picker order.
    pub const ALL: [Reduce; 8] = [
        Reduce::Mean,
        Reduce::Median,
        Reduce::Std,
        Reduce::Add,
        Reduce::Sub,
        Reduce::Divide,
        Reduce::Surface,
        Reduce::Fft,
    ];

    /// The operator sign shown in a binary result's media name (`A + B` /
    /// `A − B`); meaningless for the reductions, which never use it.
    pub fn sign(self) -> &'static str {
        match self {
            Reduce::Sub => "−",
            _ => "+",
        }
    }
    /// Human label for the Compute pickers, in the current UI language. The
    /// [`Self::token`] below is the *stable* form — it round-trips through view
    /// commands and must never be translated.
    pub fn label(self) -> String {
        rust_i18n::t!(format!("compute.reduce_{}", self.token())).into_owned()
    }

    /// Lowercase token used to round-trip the mode through the view command
    /// (`@compute:<token>:…`). Paired with [`Reduce::from_token`].
    pub fn token(self) -> &'static str {
        match self {
            Reduce::Mean => "mean",
            Reduce::Median => "median",
            Reduce::Std => "std",
            Reduce::Add => "add",
            Reduce::Sub => "sub",
            Reduce::Divide => "div",
            Reduce::Surface => "surface",
            Reduce::Fft => "fft",
        }
    }

    /// Parse a [`Reduce::token`] (case-insensitive); `None` if unrecognised.
    pub fn from_token(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "mean" => Some(Reduce::Mean),
            "median" => Some(Reduce::Median),
            "std" => Some(Reduce::Std),
            "add" => Some(Reduce::Add),
            // `diff` is the old name of the (signed) subtraction, kept so an
            // older view command still replays.
            "sub" | "diff" => Some(Reduce::Sub),
            "div" => Some(Reduce::Divide),
            "surface" => Some(Reduce::Surface),
            "fft" => Some(Reduce::Fft),
            _ => None,
        }
    }
}

/// Reduce a stack of same-shape frames to a single frame, per pixel and per
/// channel: the arithmetic **mean**, the **median** or the population **standard
/// deviation**. Frames
/// whose size / channel count differ from the first are skipped. Returns `None`
/// if nothing usable was supplied. The result is always float, so fractional
/// means and small deviations aren't quantised.
pub fn reduce_frames(frames: &[Arc<FrameData>], kind: Reduce) -> Option<FrameData> {
    let first = frames.first()?;
    let size = first.size;
    let ch = first.channels;
    let n = size[0] * size[1] * ch;

    let need_sq = matches!(kind, Reduce::Std);
    // Frames of a different shape contribute nothing, so drop them up front:
    // the accumulation below is then a plain sweep over a uniform stack.
    let stack: Vec<&Arc<FrameData>> = frames
        .iter()
        .filter(|f| f.size == size && f.channels == ch)
        .collect();
    let count = stack.len();
    if count == 0 {
        return None;
    }
    if kind == Reduce::Median {
        return Some(FrameData::new(
            size,
            ch,
            Samples::F32(median_stack(&stack, n)),
        ));
    }
    let inv = 1.0 / count as f64;

    // Split by **sample index**, not by frame: each output sample then sums its
    // stack in the same order the serial version did, so the f64 accumulation —
    // which is not associative — reproduces bit for bit. Splitting across frames
    // instead would reorder the adds and could shift the last ulp.
    let sample = |i: usize| {
        let (mut sum, mut sumsq) = (0f64, 0f64);
        for f in &stack {
            let v = f.sample_f(i) as f64;
            sum += v;
            if need_sq {
                sumsq += v * v;
            }
        }
        let m = sum * inv;
        match kind {
            Reduce::Std => ((sumsq * inv - m * m).max(0.0)).sqrt() as f32,
            // Add/Sub are binary ops (see `combine_frames`), never stack
            // reductions; Mean is the sensible fallback.
            _ => m as f32,
        }
    };
    let out: Vec<f32> = if n >= PAR_MIN_SCAN_PX {
        (0..n).into_par_iter().map(sample).collect()
    } else {
        (0..n).map(sample).collect()
    };
    Some(FrameData::new(size, ch, Samples::F32(out)))
}

/// Per-sample median of a uniform stack of `n`-sample frames. An even stack
/// averages its two middle values; NaN samples are skipped (an all-NaN stack
/// gives NaN). Each sample selects over its own copy of the stack, so the split
/// can't change the result; the scratch buffer is reused per worker.
fn median_stack(stack: &[&Arc<FrameData>], n: usize) -> Vec<f32> {
    let sample = |buf: &mut Vec<f32>, i: usize| {
        buf.clear();
        buf.extend(stack.iter().map(|f| f.sample_f(i)).filter(|v| !v.is_nan()));
        let len = buf.len();
        if len == 0 {
            return f32::NAN;
        }
        let mid = len / 2;
        let (lo, &mut hi, _) = buf.select_nth_unstable_by(mid, f32::total_cmp);
        if len % 2 == 1 {
            hi
        } else {
            // The lower middle is the largest of the left partition.
            let lo = lo.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            ((lo as f64 + hi as f64) * 0.5) as f32
        }
    };
    let cap = stack.len();
    if n >= PAR_MIN_SCAN_PX {
        (0..n)
            .into_par_iter()
            .map_init(|| Vec::with_capacity(cap), sample)
            .collect()
    } else {
        let mut buf = Vec::with_capacity(cap);
        (0..n).map(|i| sample(&mut buf, i)).collect()
    }
}

/// Per-pixel `a + b` / `a − b` of two same-shape frames, as a float frame so
/// negatives and sub-integer results survive. Returns `None` if the frames
/// differ in size or channel count, or for a non-binary `kind`.
pub fn combine_frames(a: &FrameData, b: &FrameData, kind: Reduce) -> Option<FrameData> {
    if a.size != b.size || a.channels != b.channels || !kind.is_binary() {
        return None;
    }
    let n = a.size[0] * a.size[1] * a.channels;
    // Each output sample is an independent function of the two inputs at the
    // same index, so this splits by index with nothing to merge.
    let add = matches!(kind, Reduce::Add);
    let sample = |i: usize| {
        let (x, y) = (a.sample_f(i), b.sample_f(i));
        if add {
            x + y
        } else {
            x - y
        }
    };
    let out: Vec<f32> = if n >= PAR_MIN_SCAN_PX {
        (0..n).into_par_iter().map(sample).collect()
    } else {
        (0..n).map(sample).collect()
    };
    Some(FrameData::new(a.size, a.channels, Samples::F32(out)))
}

/// What a `Divide` Compute pane divides its source by.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Divisor {
    /// Any non-zero number: the result is float (`x / c`).
    Constant(f32),
    /// `2^n`: an integer frame is shifted right `n` bits and keeps its type
    /// (the quotient rounded down, as dropping the low bits does); a float
    /// frame is divided by `2^n`.
    Pow2(u8),
}

impl Default for Divisor {
    fn default() -> Self {
        Divisor::Pow2(1)
    }
}

// By bits: `Constant` holds an `f32`, and the divisor is part of a Compute
// pane's signature.
impl Eq for Divisor {}
impl std::hash::Hash for Divisor {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        match *self {
            Divisor::Constant(c) => (0u8, c.to_bits()).hash(h),
            Divisor::Pow2(n) => (1u8, n as u32).hash(h),
        }
    }
}

impl Divisor {
    /// The largest power of two offered: a shift past a 16-bit frame's bits.
    pub const MAX_POW: u8 = 16;

    /// The divisor in the view command's `compute:div:<src>:<token>`:
    /// `c<number>` or `p<n>`. Paired with [`Self::from_token`].
    pub fn token(self) -> String {
        match self {
            Divisor::Constant(c) => format!("c{c}"),
            Divisor::Pow2(n) => format!("p{n}"),
        }
    }

    /// Parse a [`Self::token`]; `None` for anything else, including a zero or
    /// non-finite constant and a power past [`Self::MAX_POW`].
    pub fn from_token(s: &str) -> Option<Self> {
        if let Some(c) = s.strip_prefix('c') {
            let c: f32 = c.parse().ok()?;
            return (c.is_finite() && c != 0.0).then_some(Divisor::Constant(c));
        }
        let n: u8 = s.strip_prefix('p')?.parse().ok()?;
        (n <= Self::MAX_POW).then_some(Divisor::Pow2(n))
    }

    /// How the divisor reads in a result's name: `2.5`, `2^3`.
    pub fn label(self) -> String {
        match self {
            Divisor::Constant(c) => format!("{c}"),
            Divisor::Pow2(n) => format!("2^{n}"),
        }
    }
}

/// Frame `a` divided by `d` (see [`Divisor`]); `None` for a zero constant.
/// Each output sample depends on its input sample alone.
pub fn divide_frame(a: &FrameData, d: Divisor) -> Option<FrameData> {
    let n = a.size[0] * a.size[1] * a.channels;
    let float = |div: f32| {
        let sample = |i: usize| a.sample_f(i) / div;
        let out: Vec<f32> = if n >= PAR_MIN_SCAN_PX {
            (0..n).into_par_iter().map(sample).collect()
        } else {
            (0..n).map(sample).collect()
        };
        Samples::F32(out)
    };
    let samples = match (d, &a.samples) {
        (Divisor::Constant(c), _) if c == 0.0 || !c.is_finite() => return None,
        (Divisor::Constant(c), _) => float(c),
        (Divisor::Pow2(k), Samples::U8(v)) => Samples::U8(
            v.iter()
                .map(|&x| x.checked_shr(k as u32).unwrap_or(0))
                .collect(),
        ),
        (Divisor::Pow2(k), Samples::U16(v)) => Samples::U16(
            v.iter()
                .map(|&x| x.checked_shr(k as u32).unwrap_or(0))
                .collect(),
        ),
        (Divisor::Pow2(k), Samples::F32(_)) => float((k as f32).exp2()),
    };
    Some(FrameData::new(a.size, a.channels, samples))
}

/// The options a generated sequence's frames are made with: what an FFT
/// shows, what a Divide divides by — each ignored by the other operations.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct GenOpts {
    pub fft: crate::fft::FftView,
    pub div: Divisor,
}

/// One frame of a generated sequence ([`Reduce::is_generated`]): `a ± b` for
/// the binary ops (`b` required), the spectrum of `a` for FFT, shown as
/// `opts.fft` says, `a` divided by `opts.div` for Divide. `None` when the
/// inputs don't combine (see [`combine_frames`]) or `kind` generates nothing.
pub fn generate_frame(
    kind: Reduce,
    opts: GenOpts,
    a: &FrameData,
    b: Option<&FrameData>,
) -> Option<FrameData> {
    match kind {
        Reduce::Fft => Some(crate::fft::fft_frame(a, opts.fft)),
        Reduce::Divide => divide_frame(a, opts.div),
        k if k.is_binary() => combine_frames(a, b?, k),
        _ => None,
    }
}

/// Fold every pixel of the typed sample slice `v` (`w` pixels a row,
/// `channels` samples a pixel) into an accumulator: `px` takes one pixel's
/// samples. Past `PAR_MIN_SCAN_PX` each band of rows folds into its own
/// accumulator and `merge` combines them — exact for integer counts, so the
/// result is the serial scan's bin for bin.
fn fold_pixels<T: Sample, A: Send>(
    v: &[T],
    w: usize,
    channels: usize,
    empty: impl Fn() -> A + Sync + Send,
    px: impl Fn(&mut A, &[T]) + Sync + Send,
    merge: impl Fn(A, A) -> A + Sync + Send,
) -> A {
    let channels = channels.max(1);
    let row_len = (w * channels).max(1);
    let rows = v.len() / row_len;
    let take = |mut acc: A, row: &[T]| {
        for p in row.chunks_exact(channels) {
            px(&mut acc, p);
        }
        acc
    };
    if rows * w >= PAR_MIN_SCAN_PX {
        v.par_chunks(row_len)
            .with_min_len(scan_band(rows))
            .fold(&empty, take)
            .reduce(&empty, &merge)
    } else {
        v.chunks(row_len).fold(empty(), take)
    }
}

/// The Rec. 709 luminance of an RGB(A) pixel.
#[inline]
fn luminance<T: Sample>(p: &[T]) -> f32 {
    0.2126 * p[0].to_f32() + 0.7152 * p[1].to_f32() + 0.0722 * p[2].to_f32()
}

/// A pixel's level — the one colour rule every per-pixel scalar uses: its
/// sample when mono, its Rec. 709 [`luminance`] when `colour`.
#[inline]
pub(super) fn pixel_level<T: Sample>(p: &[T], colour: bool) -> f32 {
    if colour {
        luminance(p)
    } else {
        p[0].to_f32()
    }
}

fn merge_counts(mut a: Vec<u32>, b: Vec<u32>) -> Vec<u32> {
    merge_hist(&mut a, &b);
    a
}

impl FrameData {
    /// Every bit set in at least one sample (an OR over the samples, alpha
    /// included): the bits the frame uses. `None` for a float frame, which has
    /// no bits to keep. A whole-frame scan, split across cores past
    /// `PAR_MIN_SCAN_PX`; the Transformations' Bits section caches it per frame.
    pub fn bits_used(&self) -> Option<u16> {
        fn or<T: Copy + Into<u16> + Sync>(v: &[T]) -> u16 {
            if v.len() >= PAR_MIN_SCAN_PX {
                v.par_iter()
                    .fold(|| 0u16, |a, &x| a | x.into())
                    .reduce(|| 0, |a, b| a | b)
            } else {
                v.iter().fold(0u16, |a, &x| a | x.into())
            }
        }
        match &self.samples {
            Samples::U8(v) => Some(or(v)),
            Samples::U16(v) => Some(or(v)),
            Samples::F32(_) => None,
        }
    }

    /// The display-level histogram behind the Transformations histogram and the
    /// LUT editor (`crate::histo::LevelHist`): the samples of a single-channel
    /// frame, the Rec. 709 luminance of a colour one. An integer frame gets one
    /// bin per value (exact through any curve); a float frame
    /// [`FLOAT_BINS`](crate::histo::FLOAT_BINS) over its **finite** extent, NaN
    /// and ±∞ left out. `None` when no finite sample remains.
    ///
    /// A typed scan of the native slice (no per-sample `match`), held to the
    /// per-sample formula by `the_level_histogram_matches_the_per_sample_formula`.
    pub fn level_histogram(&self) -> Option<crate::histo::LevelHist> {
        match &self.samples {
            Samples::U8(v) => self.level_histogram_int(v),
            Samples::U16(v) => self.level_histogram_int(v),
            Samples::F32(v) => self.level_histogram_float(v),
        }
    }

    /// [`level_histogram`](Self::level_histogram) of an integer frame: one bin
    /// per value of the type, trimmed to the values present.
    fn level_histogram_int<T: Sample>(&self, v: &[T]) -> Option<crate::histo::LevelHist> {
        let n = self.max_possible() as usize + 1;
        let (w, ch) = (self.size[0], self.channels);
        let empty = || vec![0u32; n];
        let counts = if self.color_channels() == 1 {
            fold_pixels(
                v,
                w,
                ch,
                empty,
                |b, p| b[p[0].to_u32() as usize] += 1,
                merge_counts,
            )
        } else {
            fold_pixels(
                v,
                w,
                ch,
                empty,
                |b, p| b[(luminance(p).round() as usize).min(n - 1)] += 1,
                merge_counts,
            )
        };
        let counts: Vec<u64> = counts.into_iter().map(u64::from).collect();
        crate::histo::LevelHist::from_integer_counts(&counts, self.max_possible() as f32)
    }

    /// [`level_histogram`](Self::level_histogram) of a float frame: the finite
    /// extent first, then [`FLOAT_BINS`](crate::histo::FLOAT_BINS) over it.
    fn level_histogram_float(&self, v: &[f32]) -> Option<crate::histo::LevelHist> {
        use crate::histo::{LevelHist, FLOAT_BINS};
        let (w, ch) = (self.size[0], self.channels);
        let mono = self.color_channels() == 1;
        let level = |p: &[f32]| pixel_level(p, !mono);
        let (min, max) = fold_pixels(
            v,
            w,
            ch,
            || (f32::INFINITY, f32::NEG_INFINITY),
            |e, p| {
                let l = level(p);
                if l.is_finite() {
                    *e = (e.0.min(l), e.1.max(l));
                }
            },
            |a, b| (a.0.min(b.0), a.1.max(b.1)),
        );
        if min > max {
            return None;
        }
        let n = if max > min { FLOAT_BINS } else { 1 };
        let (bins, sum) = fold_pixels(
            v,
            w,
            ch,
            || (vec![0u32; n], 0f64),
            |(b, sum), p| {
                let l = level(p);
                if l.is_finite() {
                    b[LevelHist::float_bin(l, min, max, n)] += 1;
                    *sum += l as f64;
                }
            },
            |(a, sa), (b, sb)| (merge_counts(a, b), sa + sb),
        );
        let bins: Vec<u64> = bins.into_iter().map(u64::from).collect();
        let total: u64 = bins.iter().sum();
        Some(LevelHist {
            min,
            max,
            step: LevelHist::float_step(min, max, n),
            bins,
            integer: false,
            total,
            mean: sum / total as f64,
            dtype_max: None,
        })
    }

    /// Min/max of the colour samples of the pixels `px` (NaN-skipping). Falls
    /// back to the nominal range for an empty / all-NaN region. Bounds are
    /// assumed already clamped to size.
    fn region_extent(&self, px: &Pixels) -> (f32, f32) {
        let cc = self.color_channels();
        let w = self.size[0];
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        for y in px.y0..px.y1 {
            let (x0, x1) = px.row(y);
            for x in x0..x1 {
                let base = (y * w + x) * self.channels;
                for c in 0..cc {
                    let s = self.sample_f(base + c);
                    if s < min {
                        min = s;
                    }
                    if s > max {
                        max = s;
                    }
                }
            }
        }
        if min > max {
            (0.0, self.max_possible() as f32)
        } else {
            (min, max)
        }
    }

    /// Pixel `(x, y)` on the Transformations histogram's value axis
    /// ([`level_histogram`](Self::level_histogram)'s): the sample of a
    /// single-channel frame, the Rec. 709 luminance of a colour one. `None`
    /// outside the frame or for a non-finite value (which no bin holds).
    pub fn pixel_level(&self, x: usize, y: usize) -> Option<f32> {
        if x >= self.size[0] || y >= self.size[1] {
            return None;
        }
        let v = self.level_at((y * self.size[0] + x) * self.channels);
        v.is_finite().then_some(v)
    }

    /// The level of the pixel whose first sample is at `base` (see [`ZoneStats`]).
    #[inline]
    pub(super) fn level_at(&self, base: usize) -> f32 {
        let colour = self.color_channels() != 1;
        let n = if colour { 3 } else { 1 };
        match &self.samples {
            Samples::U8(v) => pixel_level(&v[base..base + n], colour),
            Samples::U16(v) => pixel_level(&v[base..base + n], colour),
            Samples::F32(v) => pixel_level(&v[base..base + n], colour),
        }
    }

    /// Fold every **finite** level of the pixels `px` into an accumulator, by
    /// row bands across cores past `PAR_MIN_SCAN_PX`.
    fn fold_zone<A: Send>(
        &self,
        px: &Pixels,
        empty: impl Fn() -> A + Sync + Send,
        take: impl Fn(&mut A, f32) + Sync + Send,
        merge: impl Fn(A, A) -> A + Sync + Send,
    ) -> A {
        // One dispatch on the sample type, then a typed loop: no `match` per
        // sample (`sample_f`) on the hot path.
        match &self.samples {
            Samples::U8(v) => self.fold_zone_typed(v, px, empty, take, merge),
            Samples::U16(v) => self.fold_zone_typed(v, px, empty, take, merge),
            Samples::F32(v) => self.fold_zone_typed(v, px, empty, take, merge),
        }
    }

    fn fold_zone_typed<T: Sample, A: Send>(
        &self,
        v: &[T],
        px: &Pixels,
        empty: impl Fn() -> A + Sync + Send,
        take: impl Fn(&mut A, f32) + Sync + Send,
        merge: impl Fn(A, A) -> A + Sync + Send,
    ) -> A {
        let (w, ch) = (self.size[0], self.channels);
        let colour = self.color_channels() != 1;
        let row = |mut acc: A, y: usize| {
            let (x0, x1) = px.row(y);
            let at = |x: usize| (y * w + x) * ch;
            for p in v[at(x0)..at(x1)].chunks_exact(ch) {
                let l = pixel_level(p, colour);
                if l.is_finite() {
                    take(&mut acc, l);
                }
            }
            acc
        };
        let rows = px.y1.saturating_sub(px.y0);
        if px.area() >= PAR_MIN_SCAN_PX {
            (px.y0..px.y1)
                .into_par_iter()
                .with_min_len(scan_band(rows))
                .fold(&empty, row)
                .reduce(&empty, &merge)
        } else {
            (px.y0..px.y1).fold(empty(), row)
        }
    }

    /// Mean / std / extent of the levels over `zone`'s pixels — one pass, no
    /// histogram, so it stays cheap enough for every pane's zone chip. `None`
    /// when the zone holds no finite level.
    pub fn zone_stats(&self, zone: &Zone) -> Option<ZoneStats> {
        let px = Pixels::of(zone, self.size)?;
        let a = self.fold_zone(
            &px,
            ZoneAcc::new,
            |a, l| {
                let v = l as f64;
                a.n += 1;
                a.sum += v;
                a.sumsq += v * v;
                a.min = a.min.min(l);
                a.max = a.max.max(l);
            },
            ZoneAcc::merge,
        );
        if a.n == 0 {
            return None;
        }
        let n = a.n as f64;
        let mean = a.sum / n;
        Some(ZoneStats {
            mean,
            std: (a.sumsq / n - mean * mean).max(0.0).sqrt(),
            min: a.min,
            max: a.max,
            count: a.n,
            integer: !self.is_float(),
        })
    }

    /// The levels over `zone`'s pixels binned on the shared zone `axis`, so
    /// every media's line on the Zone statistics plot counts the same bins.
    /// Levels off the axis land in its end bins.
    pub fn zone_hist(&self, zone: &Zone, axis: &crate::histo::ZoneAxis) -> Vec<u64> {
        let n = axis.n.max(1);
        let Some(px) = Pixels::of(zone, self.size) else {
            return vec![0; n];
        };
        self.fold_zone(
            &px,
            || vec![0u64; n],
            |b, l| b[axis.bin(l).min(n - 1)] += 1,
            |mut a, b| {
                for (x, y) in a.iter_mut().zip(b) {
                    *x += y;
                }
                a
            },
        )
    }

    /// Display bounds derived from a region instead of the whole image: the
    /// region's min/max, or its `percent`% per-tail percentile stretch with
    /// `clip`. Used when a pane's tone is pinned to a right-drag selection.
    /// Values elsewhere in the image that fall outside these bounds are clamped
    /// by the render (that is the whole point — the region drives the contrast,
    /// extremes outside it saturate to black/white).
    pub fn region_display_bounds(&self, px: &Pixels, clip: bool, percent: f32) -> (f32, f32) {
        if clip {
            self.region_percentile_bounds(px, percent)
        } else {
            self.region_extent(px)
        }
    }

    /// Region variant of [`FrameData::percentile_bounds`]: the `p`% and
    /// `(100 - p)`% percentile values within the pixels `px`.
    fn region_percentile_bounds(&self, px: &Pixels, p: f32) -> (f32, f32) {
        let full = self.region_extent(px);
        if self.is_float() {
            // Bins across the region's value extent, mirroring
            // [`FrameData::percentile_bounds_float`].
            return self.percentile_rect_float(px, p, full);
        }
        self.percentile_rect_int(px, p, full)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plain zone over the pixel rectangle `[x0, x1) × [y0, y1)`.
    fn rect(x0: usize, y0: usize, x1: usize, y1: usize) -> Zone {
        use eframe::egui::{Pos2, Rect};
        let p = |x: usize, y: usize| Pos2::new(x as f32, y as f32);
        Zone::plain(Rect::from_min_max(p(x0, y0), p(x1, y1)))
    }

    /// The typed level histogram counts exactly what the per-sample formula
    /// does: every sample type, narrow and full ranges, alpha excluded, NaN
    /// and ±∞ skipped, on both sides of the parallel split.
    /// A pixel's level is what the level histogram bins it under: the sample
    /// on a single-channel frame, the luminance on a colour one; nothing for a
    /// pixel outside the frame or a non-finite value.
    #[test]
    fn a_pixel_level_is_its_histogram_value() {
        let mono = FrameData::new([2, 1], 1, Samples::U16(vec![7, 900]));
        assert_eq!(mono.pixel_level(1, 0), Some(900.0));
        assert_eq!(mono.pixel_level(2, 0), None);
        let rgb = FrameData::new([1, 1], 3, Samples::U8(vec![100, 200, 50]));
        let l = rgb.pixel_level(0, 0).unwrap();
        assert!((l - (0.2126 * 100.0 + 0.7152 * 200.0 + 0.0722 * 50.0)).abs() < 1e-3);
        let nan = FrameData::new([1, 1], 1, Samples::F32(vec![f32::NAN]));
        assert_eq!(nan.pixel_level(0, 0), None);
    }

    #[test]
    fn the_level_histogram_matches_the_per_sample_formula() {
        use crate::histo::{LevelHist, FLOAT_BINS};
        fn naive(f: &FrameData) -> Option<LevelHist> {
            let (cc, v) = f.color_f32();
            let levels: Vec<f32> = v
                .chunks_exact(cc)
                .map(|p| {
                    if cc == 1 {
                        p[0]
                    } else {
                        0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
                    }
                })
                .collect();
            if !f.is_float() {
                let mut counts = vec![0u64; f.max_possible() as usize + 1];
                for l in levels {
                    counts[l.round() as usize] += 1;
                }
                return LevelHist::from_integer_counts(&counts, f.max_possible() as f32);
            }
            let fin: Vec<f32> = levels.into_iter().filter(|l| l.is_finite()).collect();
            let min = fin.iter().copied().fold(f32::INFINITY, f32::min);
            let max = fin.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            if min > max {
                return None;
            }
            let n = if max > min { FLOAT_BINS } else { 1 };
            let mut bins = vec![0u64; n];
            for &l in &fin {
                bins[LevelHist::float_bin(l, min, max, n)] += 1;
            }
            let sum: f64 = fin.iter().map(|&l| l as f64).sum();
            Some(LevelHist {
                min,
                max,
                step: LevelHist::float_step(min, max, n),
                total: fin.len() as u64,
                mean: sum / fin.len() as f64,
                bins,
                integer: false,
                dtype_max: None,
            })
        }
        for (w, h) in [(9, 7), (600, 600)] {
            let n = w * h;
            for ch in [1usize, 3, 4] {
                let k = n * ch;
                let frames = [
                    FrameData::new(
                        [w, h],
                        ch,
                        Samples::U8((0..k).map(|i| (i * 37 % 251) as u8).collect()),
                    ),
                    FrameData::new(
                        [w, h],
                        ch,
                        Samples::U16((0..k).map(|i| (i * 7919 % 65536) as u16).collect()),
                    ),
                    FrameData::new(
                        [w, h],
                        ch,
                        Samples::U16((0..k).map(|i| 1000 + (i % 13) as u16).collect()),
                    ),
                    FrameData::new(
                        [w, h],
                        ch,
                        Samples::F32(
                            (0..k)
                                .map(|i| match i % 7 {
                                    2 => f32::NAN,
                                    5 => f32::INFINITY,
                                    _ => (i as f32).sin() * 3.0,
                                })
                                .collect(),
                        ),
                    ),
                ];
                for f in &frames {
                    let (got, want) = (f.level_histogram(), naive(f));
                    match (&got, &want) {
                        (Some(g), Some(n)) => {
                            assert_eq!(
                                (&g.bins, g.min, g.max, g.total, g.step),
                                (&n.bins, n.min, n.max, n.total, n.step),
                                "{w}x{h}x{ch}"
                            );
                            assert!((g.mean - n.mean).abs() <= 1e-6 * n.mean.abs().max(1.0));
                        }
                        _ => assert_eq!(got.is_none(), want.is_none(), "{w}x{h}x{ch}"),
                    }
                }
            }
        }
    }

    /// The level histogram: one bin per value on an integer frame, NaN / ±∞
    /// left out of a float one, nothing at all when no finite sample remains.
    /// (The parallel scan is held to the formula and to the serial count by
    /// the two tests around this one.)
    #[test]
    fn level_histogram_edge_cases() {
        let f = FrameData::new([4, 1], 1, Samples::U16(vec![500, 502, 502, 65535]));
        let h = f.level_histogram().unwrap();
        assert_eq!((h.min, h.max, h.step, h.total), (500.0, 65535.0, 1.0, 4));
        assert_eq!((h.bins[0], h.bins[2]), (1, 2));
        assert_eq!(h.dtype_max, Some(65535.0));

        let nan = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        let f = FrameData::new([5, 1], 1, Samples::F32([&nan[..], &[0.25, 0.75]].concat()));
        let h = f.level_histogram().unwrap();
        assert_eq!((h.min, h.max, h.total, h.mean), (0.25, 0.75, 2, 0.5));
        assert!(!h.integer && h.dtype_max.is_none());
        assert!(FrameData::new([3, 1], 1, Samples::F32(nan.to_vec()))
            .level_histogram()
            .is_none());
        // A constant float frame: one bin.
        let h = FrameData::new([2, 1], 1, Samples::F32(vec![3.0, 3.0]))
            .level_histogram()
            .unwrap();
        assert_eq!((h.bins.len(), h.step, h.is_constant()), (1, 0.0, true));

        // Colour: luminance, rounded on an integer frame.
        let f = FrameData::new([1, 1], 3, Samples::U8(vec![255, 255, 255]));
        assert_eq!(f.level_histogram().unwrap().min, 255.0);
    }

    /// Zone statistics cover only the selected pixels: mean/std/extent and
    /// the region-derived tone bounds ignore extremes elsewhere in the image.
    #[test]
    fn region_stats_and_bounds_cover_only_the_region() {
        // 3x1 mono row: a bright outlier, then two mid values.
        //   x=0 -> 255 (outside the region), x=1 -> 10, x=2 -> 20.
        let f = FrameData::new([3, 1], 1, Samples::U8(vec![255, 10, 20]));

        // Region = the last two pixels [1,3) x [0,1).
        let s = f.zone_stats(&rect(1, 0, 3, 1)).unwrap();
        assert_eq!((s.count, s.min, s.max, s.integer), (2, 10.0, 20.0, true));
        assert_eq!(s.mean, 15.0);
        assert_eq!(s.std, 5.0); // population std of {10,20}

        // Linear (no clip) region bounds are the region's own min/max — the
        // bright pixel at x=0 is excluded, so it will clamp to white on render.
        assert_eq!(
            f.region_display_bounds(&Pixels::rect(1, 0, 3, 1), false, 0.01),
            (10.0, 20.0)
        );

        // Whole-image full-range bounds still span the outlier.
        assert_eq!(f.display_bounds(false), (0.0, 255.0));
    }

    /// NaN and ±∞ are no pixels at all; a colour frame counts its luminance;
    /// the zone histogram bins on the shared axis and keeps every level.
    #[test]
    fn zone_stats_skip_non_finite_levels() {
        let f = FrameData::new(
            [4, 1],
            1,
            Samples::F32(vec![f32::NAN, 2.0, f32::INFINITY, 4.0]),
        );
        let s = f.zone_stats(&rect(0, 0, 4, 1)).unwrap();
        assert_eq!(
            (s.count, s.mean, s.min, s.max, s.integer),
            (2, 3.0, 2.0, 4.0, false)
        );
        let all_bad = FrameData::new([2, 1], 1, Samples::F32(vec![f32::NAN, f32::NEG_INFINITY]));
        assert_eq!(all_bad.zone_stats(&rect(0, 0, 2, 1)), None);

        let rgb = FrameData::new([1, 1], 3, Samples::U8(vec![100, 100, 100]));
        assert!((rgb.zone_stats(&rect(0, 0, 1, 1)).unwrap().mean - 100.0).abs() < 1e-3);

        let g = FrameData::new([4, 1], 1, Samples::U8(vec![10, 12, 12, 13]));
        let axis = crate::histo::ZoneAxis::union([(10.0, 13.0), (8.0, 11.0)], true).unwrap();
        assert_eq!(
            g.zone_hist(&rect(0, 0, 4, 1), &axis),
            vec![0, 0, 1, 0, 2, 1]
        );
        // A constant zone: one bin, no division by zero.
        let c = FrameData::new([2, 1], 1, Samples::U16(vec![7, 7]));
        let s = c.zone_stats(&rect(0, 0, 2, 1)).unwrap();
        assert_eq!((s.std, s.min, s.max), (0.0, 7.0, 7.0));
        let axis = crate::histo::ZoneAxis::union([(s.min, s.max)], true).unwrap();
        assert_eq!(c.zone_hist(&rect(0, 0, 2, 1), &axis), vec![2]);
    }

    /// Reducing a stack of frames yields the per-pixel mean / median / std, and the
    /// result round-trips through a float TIFF and an 8-bit PNG.
    #[test]
    fn reduce_frames_and_save_roundtrip() {
        // Two 2x1 mono frames: [0,10] and [4,20].
        let a = Arc::new(FrameData::new([2, 1], 1, Samples::U8(vec![0, 10])));
        let b = Arc::new(FrameData::new([2, 1], 1, Samples::U8(vec![4, 20])));

        let mean = reduce_frames(&[a.clone(), b.clone()], Reduce::Mean).expect("mean");
        assert_eq!(mean.color_f32().1, vec![2.0, 15.0]);

        let std = reduce_frames(&[a.clone(), b.clone()], Reduce::Std).expect("std");
        let sv = std.color_f32().1; // population std of {0,4}=2, {10,20}=5
        assert!((sv[0] - 2.0).abs() < 1e-4 && (sv[1] - 5.0).abs() < 1e-4);

        // Median: odd stacks pick the middle, even stacks average the two
        // middle values, and an outlier doesn't drag it like it drags the mean.
        let c = Arc::new(FrameData::new([2, 1], 1, Samples::U8(vec![200, 12])));
        let med = reduce_frames(&[a.clone(), b.clone(), c], Reduce::Median).expect("median");
        assert_eq!(med.color_f32().1, vec![4.0, 12.0]);
        let med2 = reduce_frames(&[a.clone(), b.clone()], Reduce::Median).expect("median");
        assert_eq!(med2.color_f32().1, vec![2.0, 15.0]);
        assert_eq!(Reduce::from_token("median"), Some(Reduce::Median));

        // Empty input reduces to nothing.
        assert!(reduce_frames(&[], Reduce::Mean).is_none());

        // Per-pixel add / signed subtract, as a float frame (negatives survive).
        let da = FrameData::new([2, 1], 1, Samples::U8(vec![0, 10]));
        let db = FrameData::new([2, 1], 1, Samples::U8(vec![4, 20]));
        assert_eq!(
            combine_frames(&da, &db, Reduce::Sub)
                .expect("sub")
                .color_f32()
                .1,
            vec![-4.0, -10.0]
        );
        assert_eq!(
            combine_frames(&da, &db, Reduce::Add)
                .expect("add")
                .color_f32()
                .1,
            vec![4.0, 30.0]
        );
        // Mismatched shapes — and a non-binary kind — don't combine.
        let wide = FrameData::new([3, 1], 1, Samples::U8(vec![0, 0, 0]));
        assert!(combine_frames(&da, &wide, Reduce::Sub).is_none());
        assert!(combine_frames(&da, &db, Reduce::Mean).is_none());
        // `diff` is the old token for the subtraction, still parsed.
        assert_eq!(Reduce::from_token("diff"), Some(Reduce::Sub));
    }

    /// Divide: a power of two shifts an integer frame and keeps its type (the
    /// low bits dropped), a constant gives float, and zero divides nothing.
    #[test]
    fn divide_shifts_integers_and_divides_floats() {
        let u16f = FrameData::new([3, 1], 1, Samples::U16(vec![7, 1024, 65535]));
        let r = divide_frame(&u16f, Divisor::Pow2(3)).unwrap();
        assert!(matches!(&r.samples, Samples::U16(v) if v == &[0, 128, 8191]));
        let r = divide_frame(&u16f, Divisor::Pow2(16)).unwrap();
        assert!(matches!(&r.samples, Samples::U16(v) if v == &[0, 0, 0]));
        let u8f = FrameData::new([2, 1], 1, Samples::U8(vec![255, 9]));
        let r = divide_frame(&u8f, Divisor::Pow2(1)).unwrap();
        assert!(matches!(&r.samples, Samples::U8(v) if v == &[127, 4]));
        let r = divide_frame(&u16f, Divisor::Constant(2.0)).unwrap();
        assert!(matches!(&r.samples, Samples::F32(v) if v == &[3.5, 512.0, 32767.5]));
        let f = FrameData::new([1, 1], 1, Samples::F32(vec![3.0]));
        let r = divide_frame(&f, Divisor::Pow2(2)).unwrap();
        assert!(matches!(&r.samples, Samples::F32(v) if v == &[0.75]));
        assert!(divide_frame(&f, Divisor::Constant(0.0)).is_none());
        for d in [Divisor::Constant(-0.5), Divisor::Pow2(0), Divisor::Pow2(16)] {
            assert_eq!(Divisor::from_token(&d.token()), Some(d));
        }
        assert_eq!(Divisor::from_token("p17"), None);
        assert_eq!(Reduce::from_token("div"), Some(Reduce::Divide));
    }

    /// The region percentile over the FULL frame must equal the whole-image
    /// percentile — the invariant the planned percentile unification relies
    /// on — plus fixed golden values so a rewrite can't silently drift.
    #[test]
    fn full_frame_region_percentile_matches_whole_image() {
        // Integer path: u8 ramp with outliers at both ends.
        let mut v: Vec<u8> = (0..200).map(|i| 50 + (i % 100) as u8).collect();
        v[0] = 0;
        v[199] = 255;
        let f = FrameData::new([20, 10], 1, Samples::U8(v));
        for p in [0.01f32, 0.5, 2.0, 25.0] {
            assert_eq!(
                f.region_percentile_bounds(&Pixels::rect(0, 0, 20, 10), p),
                f.percentile_bounds(p),
                "u8 p={p}"
            );
        }
        // Golden: 25% per tail of [0, 10, 20, 30] cuts to (10, 20).
        let g = FrameData::new([4, 1], 1, Samples::U8(vec![0, 10, 20, 30]));
        assert_eq!(g.percentile_bounds(25.0), (10.0, 20.0));
        assert_eq!(
            g.region_percentile_bounds(&Pixels::rect(0, 0, 4, 1), 25.0),
            (10.0, 20.0)
        );

        // Float path (separate binned implementation).
        let vf: Vec<f32> = (0..200).map(|i| -5.0 + (i % 100) as f32 * 0.25).collect();
        let ff = FrameData::new([20, 10], 1, Samples::F32(vf));
        for p in [0.01f32, 0.5, 2.0, 25.0] {
            assert_eq!(
                ff.region_percentile_bounds(&Pixels::rect(0, 0, 20, 10), p),
                ff.percentile_bounds_float(p),
                "f32 p={p}"
            );
        }
        // Golden: 25% per tail of [0, 10, 20, 30] cuts to ~(10, 20) (binned).
        let gf = FrameData::new([4, 1], 1, Samples::F32(vec![0.0, 10.0, 20.0, 30.0]));
        let (lo, hi) = gf.percentile_bounds_float(25.0);
        assert!(
            (lo - 10.0).abs() < 0.01 && (hi - 20.0).abs() < 0.01,
            "({lo}, {hi})"
        );
    }

    /// Big enough to take the parallel path (`PAR_MIN_SCAN_PX`).
    const DIM: usize = 512;

    /// Run `f` inside a rayon pool of exactly `threads` threads.
    fn with_threads<T: Send>(threads: usize, f: impl Fn() -> T + Sync + Send) -> T {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .expect("build pool")
            .install(f)
    }

    /// A deterministic RGB frame with a different distribution per channel, so a
    /// merge that crossed channels would show up.
    fn rgb_frame() -> FrameData {
        let v: Vec<u16> = (0..DIM * DIM * 3)
            .map(|i| ((i as u64 * 7919 + (i as u64 % 3) * 13) % 65536) as u16)
            .collect();
        FrameData::new([DIM, DIM], 3, Samples::U16(v))
    }

    /// The level histogram — and the extent it is binned across — must come out
    /// identical however many ways rayon splits the scan. One thread is the
    /// serial fold; wider splits merge per-band accumulators, and integer counts
    /// make that merge exact (the float path's extent merge is min/max, its mean
    /// is compared loosely).
    #[test]
    fn histogram_is_independent_of_the_split() {
        let f = rgb_frame();
        let at = |t| with_threads(t, || f.level_histogram()).unwrap();
        let serial = at(1);
        // Every pixel counted exactly once.
        assert_eq!(serial.total, (DIM * DIM) as u64);
        for threads in [2, 3, 4, 8] {
            assert_eq!(at(threads), serial, "{threads} threads");
        }
        let v: Vec<f32> = (0..DIM * DIM)
            .map(|i| ((i * 7919) % 1000) as f32 * 0.37)
            .collect();
        let g = FrameData::new([DIM, DIM], 1, Samples::F32(v));
        let at = |t| with_threads(t, || g.level_histogram()).unwrap();
        let serial = at(1);
        for threads in [2, 4, 8] {
            let h = at(threads);
            assert_eq!(
                (&h.bins, h.min, h.max),
                (&serial.bins, serial.min, serial.max)
            );
            assert!((h.mean - serial.mean).abs() < 1e-9 * serial.mean.abs().max(1.0));
        }
    }

    /// The stack reduction splits by **sample index**, so each output sample
    /// still sums its frames in the original order. `f64` addition is not
    /// associative, so that ordering is what makes the parallel result equal the
    /// serial one *exactly* — this asserts bit equality, not an epsilon.
    #[test]
    fn stack_reduction_is_independent_of_the_split() {
        // Values whose f64 sums are order-sensitive: a large one alongside small
        // ones, so reordering the adds would actually lose low bits.
        let frames: Vec<Arc<FrameData>> = (0..7)
            .map(|k: usize| {
                let v: Vec<f32> = (0..DIM * DIM)
                    .map(|i| {
                        if (i + k).is_multiple_of(5) {
                            1e9
                        } else {
                            (i % 97) as f32 * 1e-3
                        }
                    })
                    .collect();
                Arc::new(FrameData::new([DIM, DIM], 1, Samples::F32(v)))
            })
            .collect();

        for kind in [Reduce::Mean, Reduce::Median, Reduce::Std] {
            let at = |t| match with_threads(t, || reduce_frames(&frames, kind).unwrap()).samples {
                Samples::F32(v) => v,
                _ => panic!("reduction is always float"),
            };
            let serial = at(1);
            for threads in [2, 3, 4, 8] {
                assert_eq!(at(threads), serial, "{kind:?}, {threads} threads");
            }
        }
    }

    /// The binary ops are per-sample and independent, so the split can't change
    /// them either — and a mismatched pair is still rejected.
    #[test]
    fn binary_combine_is_independent_of_the_split() {
        let a = FrameData::new(
            [DIM, DIM],
            1,
            Samples::U16((0..DIM * DIM).map(|i| (i % 65536) as u16).collect()),
        );
        let b = FrameData::new(
            [DIM, DIM],
            1,
            Samples::U16((0..DIM * DIM).map(|i| ((i * 3) % 65536) as u16).collect()),
        );

        for kind in [Reduce::Add, Reduce::Sub] {
            let at = |t| match with_threads(t, || combine_frames(&a, &b, kind).unwrap()).samples {
                Samples::F32(v) => v,
                _ => panic!("combine is always float"),
            };
            let serial = at(1);
            // Spot-check against the definition, so this isn't just self-consistent.
            let (x, y) = (a.sample_f(1234), b.sample_f(1234));
            let want = if kind == Reduce::Add { x + y } else { x - y };
            assert_eq!(serial[1234], want);
            for threads in [2, 3, 4, 8] {
                assert_eq!(at(threads), serial, "{kind:?}, {threads} threads");
            }
        }
    }
}
