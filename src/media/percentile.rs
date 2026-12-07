//! The per-tail percentile histogram scan, shared by whole-image auto-contrast
//! (`render.rs`) and region-driven tone (`stats.rs`). A "full frame" percentile
//! is just the rectangle covering the whole image, so both are the same scan
//! over a pixel rectangle — only the pixel set and the degenerate-case fallback
//! differ, and those are parameters.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rayon::prelude::*;

use super::{merge_hist, scan_band, FrameData, Pixels, Sample, Samples, PAR_MIN_SCAN_PX};

/// Float histogram resolution for the arithmetic (non-integer) percentile scan.
pub(super) const FLOAT_BINS: usize = 4096;

/// A whole-image histogram is memoized only when it is at most this fraction of
/// the frame's own sample bytes.
///
/// The table is fixed-size (64 Ki `u32` = 256 KiB for 16-bit data, 1 KiB for
/// 8-bit), so its *relative* cost is entirely a question of how big the image
/// is — and so is the benefit, since the scan it replaces is O(pixels) while the
/// walk is O(bins). Both point the same way: cache it for the large frames where
/// the scan is expensive and the table is noise, skip it for the small ones
/// where the scan is already cheap and the table would be a meaningful addition
/// to a frame the cache budget is accounting for. At 1/16 the worst case is a
/// 6.25% overshoot of `cache_budget_mb`, and only for frames whose bounds have
/// actually been asked for at a non-default percentile.
const HIST_CACHE_RATIO: usize = 16;

impl FrameData {
    /// Fold `take` over the rows of `px` (each with its run `[a, b)`), into a `(histogram,
    /// total)` accumulator built by `empty` — serially, or past
    /// [`PAR_MIN_SCAN_PX`] one band of rows per thread with the per-band
    /// histograms summed at the end.
    ///
    /// The counts are integers, so the merge is exact and order-independent: a
    /// parallel scan produces the same histogram — and hence the same
    /// percentile bounds — as the serial one. Both percentile scans below share
    /// this, so the two can't drift apart in how they split.
    ///
    /// A whole-image auto-contrast pass is what makes this worth parallelising;
    /// a small region (a right-drag selection) falls under the threshold and
    /// stays serial.
    fn scan_rows(
        &self,
        px: &Pixels,
        empty: impl Fn() -> (Vec<u32>, u32) + Sync + Send,
        take: impl Fn((Vec<u32>, u32), usize, (usize, usize)) -> (Vec<u32>, u32) + Sync + Send,
    ) -> (Vec<u32>, u32) {
        let rows = px.y1.saturating_sub(px.y0);
        let take = |acc, y| take(acc, y, px.row(y));
        if px.area() < PAR_MIN_SCAN_PX {
            return (px.y0..px.y1).fold(empty(), take);
        }
        (px.y0..px.y1)
            .into_par_iter()
            .with_min_len(scan_band(rows))
            .fold(&empty, take)
            .reduce(&empty, |(mut a, ta), (b, tb)| {
                merge_hist(&mut a, &b);
                (a, ta + tb)
            })
    }

    /// Integer percentile bounds over the pixel rectangle `[x0,x1) × [y0,y1)`:
    /// the values at the `p`% and `(100-p)`% percentiles via a per-value
    /// histogram. `fallback` is returned for an empty rectangle or when the two
    /// percentiles collapse (whole-image passes the nominal range, a region its
    /// own extent).
    pub(super) fn percentile_rect_int(
        &self,
        px: &Pixels,
        p: f32,
        fallback: (f32, f32),
    ) -> (f32, f32) {
        let nb = self.max_possible() as usize + 1;
        // A whole-image rectangle can reuse the memoized histogram; a region
        // (right-drag stats selection) bins its own pixels, and is small.
        let cached = self.covers_frame(px).then(|| self.full_hist_int());
        let owned;
        let (hist, total) = match &cached {
            Some(Some((h, t))) => (&h[..], *t),
            _ => {
                owned = self.bin_rect_int(px, nb);
                (&owned.0[..], owned.1)
            }
        };
        if total == 0 {
            return fallback;
        }
        match percentile_walk(nb, total as u64, p, |b| hist[b] as u64) {
            Some((lo, hi)) => (lo as f32, hi as f32),
            None => fallback,
        }
    }

    /// Whether `[x0,x1) × [y0,y1)` is the whole image — the case whose histogram
    /// is memoized, since it is the one recomputed on every repaint.
    fn covers_frame(&self, px: &Pixels) -> bool {
        px.covers(self.size)
    }

    /// The per-value histogram of the rectangle's colour samples, and their
    /// count. Split out of [`percentile_rect_int`](Self::percentile_rect_int) so
    /// the *binning* (O(pixels)) can be memoized independently of the *walk*
    /// (O(bins)), which is what the percentile actually varies.
    fn bin_rect_int(&self, px: &Pixels, nb: usize) -> (Vec<u32>, u32) {
        let cc = self.color_channels();
        let w = self.size[0];
        let empty = || (vec![0u32; nb], 0u32);
        let ch = self.channels;
        // Typed per row (one match a row, not one a sample).
        let take = |(mut hist, mut total): (Vec<u32>, u32), y: usize, (x0, x1): (usize, usize)| {
            let row = (y * w + x0) * ch..(y * w + x1) * ch;
            let mut count = |s: u32| {
                hist[s as usize] += 1;
                total += 1;
            };
            match &self.samples {
                Samples::U8(v) => each_colour(&v[row], ch, cc, |s| count(s.to_u32())),
                Samples::U16(v) => each_colour(&v[row], ch, cc, |s| count(s.to_u32())),
                Samples::F32(v) => each_colour(&v[row], ch, cc, |s| count(s.to_u32())),
            }
            (hist, total)
        };
        self.scan_rows(px, empty, take)
    }

    /// The memoized whole-image integer histogram, or `None` for a frame too
    /// small to be worth caching one for (see [`HIST_CACHE_RATIO`]).
    ///
    /// This is the fix for the clip-percentile slider: `bounds_clip` memoizes
    /// only the 0.01% default, so every other value re-binned the entire image
    /// on the UI thread, once per update, while the user dragged. The histogram
    /// is a function of the frame alone, so it is computed once and every
    /// percentile after that is a walk over 64 Ki bins instead of a scan over
    /// however many million samples.
    fn full_hist_int(&self) -> &Option<(Vec<u32>, u32)> {
        self.hist_int.get_or_init(|| {
            let nb = self.max_possible() as usize + 1;
            let [w, h] = self.size;
            (nb * std::mem::size_of::<u32>() <= self.byte_len() / HIST_CACHE_RATIO)
                .then(|| self.bin_rect_int(&Pixels::rect(0, 0, w, h), nb))
        })
    }

    /// The float counterpart of [`bin_rect_int`](Self::bin_rect_int): bin the
    /// rectangle's colour samples across `[min, min + span]`, skipping NaN.
    fn bin_rect_float(&self, px: &Pixels, min: f32, span: f32) -> (Vec<u32>, u32) {
        let last = (FLOAT_BINS - 1) as f32;
        let cc = self.color_channels();
        let w = self.size[0];
        let empty = || (vec![0u32; FLOAT_BINS], 0u32);
        let ch = self.channels;
        let take = |(mut hist, mut total): (Vec<u32>, u32), y: usize, (x0, x1): (usize, usize)| {
            let row = (y * w + x0) * ch..(y * w + x1) * ch;
            let mut count = |s: f32| {
                if s.is_nan() {
                    return;
                }
                let b = (((s - min) / span) * last) as usize;
                hist[b.min(FLOAT_BINS - 1)] += 1;
                total += 1;
            };
            match &self.samples {
                Samples::U8(v) => each_colour(&v[row], ch, cc, |s| count(s.to_f32())),
                Samples::U16(v) => each_colour(&v[row], ch, cc, |s| count(s.to_f32())),
                Samples::F32(v) => each_colour(&v[row], ch, cc, count),
            }
            (hist, total)
        };
        self.scan_rows(px, empty, take)
    }

    /// The memoized whole-image float histogram, over the frame's own value
    /// extent. Unconditionally worth keeping — [`FLOAT_BINS`] fixes it at 16 KiB
    /// however large the image — so the only `None` here is the degenerate
    /// (empty-extent) frame, which has no bins to walk.
    fn full_hist_float(&self) -> &Option<(Vec<u32>, u32)> {
        self.hist_float.get_or_init(|| {
            let (min, max) = self.value_extent();
            if max <= min {
                return None;
            }
            let [w, h] = self.size;
            Some(self.bin_rect_float(&Pixels::rect(0, 0, w, h), min, max - min))
        })
    }

    /// Float percentile bounds over the pixel rectangle, binned across `extent`
    /// (the rectangle's own min/max — floats can't index a per-value histogram
    /// like integers do). `extent` is returned when it is degenerate or the
    /// percentiles collapse.
    pub(super) fn percentile_rect_float(
        &self,
        px: &Pixels,
        p: f32,
        extent: (f32, f32),
    ) -> (f32, f32) {
        let (min, max) = extent;
        if max <= min {
            return (min, max);
        }
        let span = max - min;
        let last = (FLOAT_BINS - 1) as f32;
        // As in the integer path: a whole-image rectangle reuses the memoized
        // histogram, a region bins its own pixels. Binning depends on `extent`
        // as well as the pixels, and the memoized one is built over the frame's
        // own extent — so it is only reusable when this call uses that too.
        let cached = (self.covers_frame(px) && extent == self.value_extent())
            .then(|| self.full_hist_float());
        let owned;
        let (hist, total) = match &cached {
            Some(Some((h, t))) => (&h[..], *t),
            _ => {
                owned = self.bin_rect_float(px, min, span);
                (&owned.0[..], owned.1)
            }
        };
        if total == 0 {
            return (min, max);
        }
        let lo_t = (total as f32 * p / 100.0) as u32;
        let hi_t = (total as f32 * (1.0 - p / 100.0)) as u32;

        let bin_val = |b: usize| min + (b as f32 / last) * span;
        let mut cum = 0u32;
        let mut lo = 0usize;
        while lo + 1 < FLOAT_BINS {
            cum += hist[lo];
            if cum > lo_t {
                break;
            }
            lo += 1;
        }
        let mut cum = 0u32;
        let mut hi = 0usize;
        while hi + 1 < FLOAT_BINS {
            cum += hist[hi];
            if cum >= hi_t {
                break;
            }
            hi += 1;
        }
        if hi <= lo {
            (min, max)
        } else {
            (bin_val(lo), bin_val(hi))
        }
    }
}

/// The values at the `p`% and `(100 - p)`% percentiles of a per-value
/// histogram of `nb` bins holding `total` samples (`count(b)` for bin `b`), or
/// `None` when the two collapse. The one walk both the frame's clip and the
/// Global statistics clip read, so one frame in memory gives that frame's
/// own clip exactly.
fn percentile_walk(
    nb: usize,
    total: u64,
    p: f32,
    count: impl Fn(usize) -> u64,
) -> Option<(usize, usize)> {
    let lo_t = (total as f32 * p / 100.0) as u64;
    let hi_t = (total as f32 * (1.0 - p / 100.0)) as u64;
    let mut cum = 0u64;
    let mut lo = 0usize;
    while lo + 1 < nb {
        cum += count(lo);
        if cum > lo_t {
            break;
        }
        lo += 1;
    }
    let mut cum = 0u64;
    let mut hi = 0usize;
    while hi + 1 < nb {
        cum += count(hi);
        if cum >= hi_t {
            break;
        }
        hi += 1;
    }
    (hi > lo).then_some((lo, hi))
}

/// An integer frame's per-value counts of its colour samples, kept only over
/// `[lo, lo + counts.len())` — the values it holds — so a frame spanning a few
/// thousand of 65 536 levels costs a few KiB rather than 256.
pub struct LevelCounts {
    lo: usize,
    counts: Vec<u32>,
    total: u64,
    /// Bins of the sample type (256 or 65 536): its nominal range.
    nb: usize,
}

impl FrameData {
    /// This frame's [`LevelCounts`], computed on first call (a whole-image
    /// scan — call it off the UI thread); `None` for a float frame.
    pub fn level_counts(&self) -> Option<Arc<LevelCounts>> {
        self.counts
            .get_or_init(|| {
                if self.is_float() {
                    return None;
                }
                let nb = self.max_possible() as usize + 1;
                let [w, h] = self.size;
                let owned;
                let (hist, total) = match self.full_hist_int() {
                    Some((h, t)) => (&h[..], *t),
                    None => {
                        owned = self.bin_rect_int(&Pixels::rect(0, 0, w, h), nb);
                        (&owned.0[..], owned.1)
                    }
                };
                let first = hist.iter().position(|&c| c > 0).unwrap_or(0);
                let last = hist.iter().rposition(|&c| c > 0).unwrap_or(0);
                Some(Arc::new(LevelCounts {
                    lo: first,
                    counts: hist[first..=last.max(first)].to_vec(),
                    total: total as u64,
                    nb,
                }))
            })
            .clone()
    }

    /// [`level_counts`](Self::level_counts) when already computed, else `None`
    /// — never scans.
    pub fn level_counts_ready(&self) -> Option<Arc<LevelCounts>> {
        self.counts.get().cloned().flatten()
    }

    /// Whether this frame still needs its counts computed for a global clip.
    pub fn level_counts_pending(&self) -> bool {
        !self.is_float() && self.counts.get().is_none()
    }
}

/// A clip answer kept by [`CountsSum`]: the percentile's bits and the bounds.
type ClipMemo = (u32, Option<(f32, f32)>);

/// The sum of the [`LevelCounts`] of the frames of one media in memory, kept up
/// to date as frames load and evict ([`sync`](Self::sync)) — what a Global
/// statistics clip walks.
#[derive(Default)]
pub struct CountsSum {
    sum: Vec<u64>,
    total: u64,
    /// The counted frames, by `FrameData::uid`.
    members: HashMap<u64, Arc<LevelCounts>>,
    /// The last `clip_bounds` answer: `(percentile bits, bounds)`, dropped
    /// when the members change.
    memo: Cell<Option<ClipMemo>>,
    /// Every frame in memory has been counted at least once since the sum
    /// started: its clip describes them all. Stays set while frames decoded
    /// later wait for their counts, so the clip then only grows smoothly.
    ready: bool,
}

impl CountsSum {
    /// Bring the sum to `frames` (the media's resident frames): add those whose
    /// counts are ready, take out those no longer there. True when it changed.
    pub fn sync(&mut self, frames: &[Arc<FrameData>]) -> bool {
        let now: HashSet<u64> = frames.iter().map(|f| f.uid()).collect();
        let gone: Vec<u64> = self
            .members
            .keys()
            .filter(|u| !now.contains(u))
            .copied()
            .collect();
        let mut changed = !gone.is_empty();
        for u in gone {
            if let Some(c) = self.members.remove(&u) {
                self.apply(&c, false);
            }
        }
        for f in frames {
            if self.members.contains_key(&f.uid()) {
                continue;
            }
            if let Some(c) = f.level_counts_ready() {
                self.apply(&c, true);
                self.members.insert(f.uid(), c);
                changed = true;
            }
        }
        if changed {
            self.memo.set(None);
        }
        if frames
            .iter()
            .all(|f| self.members.contains_key(&f.uid()) || f.is_float())
        {
            self.ready = true;
        }
        changed
    }

    /// Whether every frame in memory has been counted once (see `ready`).
    pub fn ready(&self) -> bool {
        self.ready
    }

    fn apply(&mut self, c: &LevelCounts, add: bool) {
        if self.sum.len() < c.nb {
            self.sum.resize(c.nb, 0);
        }
        for (k, &n) in c.counts.iter().enumerate() {
            let s = &mut self.sum[c.lo + k];
            *s = if add { *s + n as u64 } else { *s - n as u64 };
        }
        self.total = if add {
            self.total + c.total
        } else {
            self.total - c.total
        };
    }

    /// How many frames are counted.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.members.len()
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// The `p`% per-tail clip over every counted frame — the frame clip's own
    /// walk ([`FrameData::clip_bounds`]), so one frame gives exactly its clip,
    /// falling back like it to the nominal range when the tails collapse.
    /// `None` while nothing is counted.
    pub fn clip_bounds(&self, p: f32) -> Option<(f32, f32)> {
        if let Some((bits, b)) = self.memo.get() {
            if bits == p.to_bits() {
                return b;
            }
        }
        let nb = self.sum.len();
        let b =
            (self.total > 0).then(
                || match percentile_walk(nb, self.total, p, |b| self.sum[b]) {
                    Some((lo, hi)) => (lo as f32, hi as f32),
                    None => (0.0, (nb - 1) as f32),
                },
            );
        self.memo.set(Some((p.to_bits(), b)));
        b
    }
}

/// Call `f` on each colour sample of `row` (`channels` per pixel, the first
/// `cc` colour) — one flat run when there is no alpha to skip.
#[inline]
fn each_colour<T: Sample>(row: &[T], channels: usize, cc: usize, mut f: impl FnMut(T)) {
    if cc == channels {
        row.iter().for_each(|&s| f(s));
    } else {
        for p in row.chunks_exact(channels) {
            p[..cc].iter().for_each(|&s| f(s));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Samples;

    /// A spread of 16-bit values with distinct tails; `offset` shifts it.
    fn spread(w: usize, h: usize, offset: u16) -> Vec<u16> {
        (0..w * h)
            .map(|i| offset + ((i as u64 * 7919) % 20000) as u16)
            .collect()
    }

    /// The Global statistics clip walks the frame clip's own walk: one frame
    /// counted gives exactly that frame's clip, two give the clip of their
    /// samples pooled, and a frame evicted is taken back out.
    #[test]
    fn the_global_clip_is_the_clip_of_the_frames_pooled() {
        let (w, h) = (64, 48);
        let (a, b) = (spread(w, h, 100), spread(w, h, 9000));
        let fa = Arc::new(FrameData::new([w, h], 1, Samples::U16(a.clone())));
        let fb = Arc::new(FrameData::new([w, h], 1, Samples::U16(b.clone())));
        let both = FrameData::new([w, 2 * h], 1, Samples::U16([a, b].concat()));
        for f in [&fa, &fb] {
            assert!(f.level_counts_pending());
            f.level_counts();
            assert!(!f.level_counts_pending());
        }
        let mut sum = CountsSum::default();
        assert_eq!(sum.clip_bounds(0.5), None, "nothing counted");
        let fc = Arc::new(FrameData::new([w, h], 1, Samples::U16(spread(w, h, 5))));
        sum.sync(&[fa.clone(), fc.clone()]);
        assert!(!sum.ready(), "a frame in memory is not counted yet");
        fc.level_counts();
        sum.sync(&[fa.clone(), fc.clone()]);
        assert!(sum.ready());
        let mut sum = CountsSum::default();
        assert!(sum.sync(std::slice::from_ref(&fa)));
        for p in [0.01, 0.5, 2.0, 10.0] {
            assert_eq!(
                sum.clip_bounds(p),
                Some(fa.clip_bounds(p)),
                "one frame, {p}%"
            );
        }
        assert!(sum.sync(&[fa.clone(), fb.clone()]));
        assert_eq!(sum.len(), 2);
        for p in [0.01, 0.5, 2.0, 10.0] {
            assert_eq!(
                sum.clip_bounds(p),
                Some(both.clip_bounds(p)),
                "two frames, {p}%"
            );
        }
        assert!(!sum.sync(&[fa.clone(), fb.clone()]), "nothing moved");
        assert!(sum.sync(std::slice::from_ref(&fb)), "a evicted");
        assert_eq!(sum.clip_bounds(0.5), Some(fb.clip_bounds(0.5)));

        // A constant frame's tails collapse: the nominal range, as its clip.
        let flat = Arc::new(FrameData::new([4, 4], 1, Samples::U16(vec![7; 16])));
        flat.level_counts();
        let mut sum = CountsSum::default();
        sum.sync(std::slice::from_ref(&flat));
        assert_eq!(sum.clip_bounds(1.0), Some(flat.clip_bounds(1.0)));

        // Floats have no per-value counts.
        let ff = FrameData::new([2, 1], 1, Samples::F32(vec![0.5, 1.5]));
        assert!(!ff.level_counts_pending());
        assert!(ff.level_counts().is_none());
    }

    /// Big enough that `scan_rows` takes the parallel path (`PAR_MIN_SCAN_PX`).
    const DIM: usize = 512;

    /// Run `f` inside a rayon pool of exactly `threads` threads, so the scan is
    /// forced to split a chosen number of ways.
    fn with_threads<T: Send>(threads: usize, f: impl Fn() -> T + Sync + Send) -> T {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .expect("build pool")
            .install(f)
    }

    /// A whole-image percentile scan must not depend on how many ways rayon
    /// splits it: one thread is the serial fold, and every wider split has to
    /// agree with it. This is the invariant that lets the scan be parallel at
    /// all — the bounds it returns drive auto-contrast, so a split-dependent
    /// answer would make a pane's tone vary run to run.
    #[test]
    fn percentile_scan_is_independent_of_the_split() {
        // A spread of values with distinct tails, so the percentiles are not
        // degenerate and a dropped/double-counted band would move them.
        let ints: Vec<u16> = (0..DIM * DIM)
            .map(|i| ((i as u64 * 7919) % 65536) as u16)
            .collect();
        let floats: Vec<f32> = ints.iter().map(|&v| v as f32 * 0.001).collect();
        let fi = FrameData::new([DIM, DIM], 1, Samples::U16(ints));
        let ff = FrameData::new([DIM, DIM], 1, Samples::F32(floats));

        let int_at = |t| {
            with_threads(t, || {
                fi.percentile_rect_int(&Pixels::rect(0, 0, DIM, DIM), 1.0, (0.0, 1.0))
            })
        };
        let float_at = |t| {
            with_threads(t, || {
                ff.percentile_rect_float(&Pixels::rect(0, 0, DIM, DIM), 1.0, (0.0, 65.535))
            })
        };

        let (serial_int, serial_float) = (int_at(1), float_at(1));
        // A real percentile, not a collapsed fallback — otherwise the equality
        // below would hold trivially.
        assert_ne!(serial_int, (0.0, 1.0));
        assert_ne!(serial_float, (0.0, 65.535));
        for threads in [2, 3, 4, 8] {
            assert_eq!(int_at(threads), serial_int, "int, {threads} threads");
            assert_eq!(float_at(threads), serial_float, "float, {threads} threads");
        }
    }

    /// The parallel scan bins a **region** the same way too — the rows of a
    /// rectangle are a sub-range of the image, so the per-band offsets have to
    /// account for the crop rather than the full width. And the whole-image
    /// histogram cache never answers for a region: a region bins its own
    /// pixels, which is the bug a "just memoize the histogram" version of the
    /// cache would have.
    #[test]
    fn percentile_scan_of_a_region_ignores_pixels_outside_it() {
        // Left half all 0, right half all 1000: a scan of the right half only
        // must see 1000s, whatever the split.
        let v: Vec<u16> = (0..DIM * DIM)
            .map(|i| if i % DIM < DIM / 2 { 0 } else { 1000 })
            .collect();
        let f = FrameData::new([DIM, DIM], 1, Samples::U16(v));
        // Warm the whole-image path first, so a leak would have something to
        // leak: the whole image spans both values and does not collapse.
        let whole = f.percentile_rect_int(&Pixels::rect(0, 0, DIM, DIM), 1.0, (7.0, 7.0));
        assert_ne!(whole, (7.0, 7.0));
        for threads in [1, 2, 4, 8] {
            let got = with_threads(threads, || {
                f.percentile_rect_int(&Pixels::rect(DIM / 2, 0, DIM, DIM), 1.0, (7.0, 7.0))
            });
            // Every sampled value is 1000, so the two percentiles collapse and
            // the fallback comes back — proof the scan saw only the right half.
            assert_eq!(got, (7.0, 7.0), "{threads} threads");
        }
    }

    /// Memoizing the histogram must not change a single bound. The cache stores
    /// the *binning*, which is a function of the frame alone; the percentile
    /// only ever varied the walk. So a frame asked for many percentiles in a row
    /// (a slider drag — the case this exists for) has to give exactly what a
    /// freshly built frame gives for each one, and the first call must not be
    /// privileged over the rest either.
    #[test]
    fn the_memoized_histogram_changes_no_bounds() {
        // 256x256 u8: 64 KiB of samples against a 1 KiB table, so it is over
        // `HIST_CACHE_RATIO` and really is cached (asserted below).
        let vals: Vec<u8> = (0..256 * 256).map(|i| (i * 7 % 251) as u8).collect();
        let reused = FrameData::new([256, 256], 1, Samples::U8(vals.clone()));
        assert!(
            reused.full_hist_int().is_some(),
            "this frame is meant to exercise the cached path"
        );
        for p in [0.0, 0.005, 0.01, 0.1, 0.5, 1.0, 5.0, 12.5, 49.9] {
            // A frame that has never been asked anything: the uncached answer.
            let fresh = FrameData::new([256, 256], 1, Samples::U8(vals.clone()));
            assert_eq!(
                reused.percentile_bounds(p),
                fresh.percentile_bounds(p),
                "p={p}"
            );
        }

        // Same for floats, where the table is a fixed 16 KiB and always kept.
        let fvals: Vec<f32> = (0..64 * 64).map(|i| i as f32 * 0.25 - 300.0).collect();
        let reused = FrameData::new([64, 64], 1, Samples::F32(fvals.clone()));
        assert!(reused.full_hist_float().is_some());
        for p in [0.0, 0.01, 0.2, 2.0, 20.0, 49.9] {
            let fresh = FrameData::new([64, 64], 1, Samples::F32(fvals.clone()));
            assert_eq!(
                reused.percentile_bounds_float(p),
                fresh.percentile_bounds_float(p),
                "p={p}"
            );
        }
    }

    /// A frame small enough that the table would be a real share of its
    /// footprint keeps no table — the scan it would save is cheap there anyway,
    /// and the frame cache's byte accounting stays honest. 16x16 u16 is 512 B of
    /// samples against a 256 KiB table.
    #[test]
    fn a_small_frame_caches_no_histogram() {
        let f = FrameData::new([16, 16], 1, Samples::U16(vec![3; 16 * 16]));
        assert!(f.full_hist_int().is_none());
        // And still answers correctly, through the uncached path.
        assert_eq!(f.percentile_bounds(1.0), (0.0, f.max_possible() as f32));
    }
}
