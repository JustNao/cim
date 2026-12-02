//! Media sources: still images and multi-page TIFF sequences.
//!
//! Frames keep their **original** samples (8- or 16-bit, 1/3/4 channels) so the
//! UI can report true pixel values and histograms at native bit depth. The
//! 8-bit RGBA needed for display is derived on demand (see `render.rs`).
//!
//! Decoding runs on the background pool (see `decoder.rs`), so the pieces that
//! pool needs are exposed here: the decode requests ([`Media::decode_job`]),
//! the persistent readers ([`SeqReader`], [`VideoReader`]) and the cache
//! accessors ([`Media::resident`] / [`Media::insert`]).

mod fastscan;
mod format;
pub mod jp2;
mod loader;
mod percentile;
mod render;
mod source;
mod stats;
mod video;

pub use fastscan::{
    apply_offset_counts, availability as fast_jump_availability, check_ifd, fast_jump,
    fast_jump_to_file, offset_jump, offset_paths, scan_offset_counts, PageAnchor,
};
pub use format::{Format, LOADABLE_EXTS, VIDEO_EXTS};
pub use loader::{
    decode_file, load, load_entry, load_ready, load_sequence, load_sequence_ready, PageTable,
    SeqReader,
};
pub use render::{expand_gray16, Region, RgbaSink, ToneLut};
pub use source::{DecodeReq, Media, TiffEntry};
pub use stats::{combine_frames, reduce_frames, HistData, Reduce, RegionStats};
pub use video::VideoReader;

use std::sync::{Arc, OnceLock};

use rayon::prelude::*;

/// Pixels below which an analytic whole-image scan — value extent, histogram,
/// percentile — stays serial. Each is a map-reduce over the samples, so the
/// parallel form costs a split/join plus a per-chunk accumulator merge (a
/// histogram's is a few thousand adds); below this the scan itself is not much
/// more than that. Distinct from `render::PAR_MIN_PX`, which guards a *render*
/// splitting into disjoint output slices with no merge at all, and so can afford
/// to wait for a larger frame before bothering.
const PAR_MIN_SCAN_PX: usize = 1 << 18;

/// Element-wise `a += b` over two equal-length histograms — the merge step of a
/// parallel binning scan. Counts are integers, so the merge is exact and
/// order-independent: the parallel total equals the serial one bin for bin.
fn merge_hist(a: &mut [u32], b: &[u32]) {
    for (x, y) in a.iter_mut().zip(b) {
        *x += y;
    }
}

/// Rows per job for a parallel binning scan, sized so the rectangle is covered
/// by roughly one job per thread.
///
/// Unlike an extent scan — whose accumulator is two floats — a binning scan
/// allocates and merges a **whole histogram** per job, 65536 bins for 16-bit
/// data. Letting rayon split down to its default granularity would make that
/// merge cost dominate the scan, so the job count is pinned to the thread count
/// instead. Rows of a rectangle cost the same, so nothing is lost by not
/// splitting finer for work-stealing.
fn scan_band(rows: usize) -> usize {
    rows.div_ceil(rayon::current_num_threads()).max(1)
}

/// A native sample type, so a per-pixel scan is written once and compiled per
/// type — matching on [`Samples`] per sample instead cost the scans most of
/// their speed (the extent ran at under 1 GB/s).
pub(crate) trait Sample: Copy + PartialOrd + Send + Sync {
    /// Below / above every value (`±∞` for floats).
    const LOWEST: Self;
    const HIGHEST: Self;
    fn to_f32(self) -> f32;
    /// The value as an integer histogram index — what `FrameData::sample`
    /// gives (a float truncates, as it always has there).
    fn to_u32(self) -> u32;
}

impl Sample for u8 {
    #[inline]
    fn to_u32(self) -> u32 {
        self as u32
    }
    const LOWEST: Self = 0;
    const HIGHEST: Self = u8::MAX;
    #[inline]
    fn to_f32(self) -> f32 {
        self as f32
    }
}

impl Sample for u16 {
    #[inline]
    fn to_u32(self) -> u32 {
        self as u32
    }
    const LOWEST: Self = 0;
    const HIGHEST: Self = u16::MAX;
    #[inline]
    fn to_f32(self) -> f32 {
        self as f32
    }
}

impl Sample for f32 {
    #[inline]
    fn to_u32(self) -> u32 {
        self as u32
    }
    const LOWEST: Self = f32::NEG_INFINITY;
    const HIGHEST: Self = f32::INFINITY;
    #[inline]
    fn to_f32(self) -> f32 {
        self
    }
}

/// `[min, max]` over the colour samples of interleaved `v` (`channels` per
/// pixel, the first `cc` of them colour), `(∞, −∞)` when there are none. NaN
/// fails both comparisons, so it never enters the extent.
///
/// Past [`PAR_MIN_SCAN_PX`] it splits across cores: min/max is associative, so
/// the per-chunk extents merge to exactly the serial answer whatever order the
/// chunks finish in. Compared in the native type, which for the integers is
/// the same order as their exact `f32` values.
fn sample_extent<T: Sample>(v: &[T], channels: usize, cc: usize) -> (f32, f32) {
    let px = v.len() / channels.max(1);
    if px == 0 {
        return (f32::INFINITY, f32::NEG_INFINITY);
    }
    // Starting from the type's bounds is exact for a non-empty chunk: an
    // integer at a bound (an all-255 u8 frame) leaves that bound standing, which
    // is its value; an all-NaN float chunk keeps `(∞, −∞)`, i.e. "none".
    let fold = |chunk: &[T]| {
        let (mut min, mut max) = (T::HIGHEST, T::LOWEST);
        let mut take = |s: T| {
            if s < min {
                min = s;
            }
            if s > max {
                max = s;
            }
        };
        if cc == channels {
            chunk.iter().for_each(|&s| take(s)); // no alpha: one flat run
        } else {
            for p in chunk.chunks_exact(channels) {
                p[..cc].iter().for_each(|&s| take(s));
            }
        }
        (min.to_f32(), max.to_f32())
    };
    let merge = |a: (f32, f32), b: (f32, f32)| (a.0.min(b.0), a.1.max(b.1));
    if px >= PAR_MIN_SCAN_PX {
        v.par_chunks(scan_band(px).max(1) * channels)
            .map(fold)
            .reduce(|| (f32::INFINITY, f32::NEG_INFINITY), merge)
    } else {
        fold(v)
    }
}

/// Original interleaved samples, at native bit depth.
pub enum Samples {
    U8(Vec<u8>),
    U16(Vec<u16>),
    F32(Vec<f32>),
}

/// Hands out one [`FrameData::uid`] per frame ever built in this process.
static NEXT_FRAME_UID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A single decoded frame at native bit depth.
pub struct FrameData {
    pub size: [usize; 2], // [width, height]
    pub channels: usize,  // 1 (gray), 3 (rgb) or 4 (rgba)
    pub samples: Samples,
    /// Process-unique identity of this frame's contents, for caches keyed on
    /// "the same frame" outside the `Arc` (the GPU's resident sample buffers —
    /// see `crate::gpu`). An address can't serve: a frame the LRU evicted frees
    /// its allocation, and the next frame may be handed the same one, which
    /// would silently alias two different images. Never reused, so a stale key
    /// simply misses.
    uid: u64,
    /// Display bounds are content-invariant per frame, so memoize them the
    /// first time each mapping is needed (full-range vs 0.01% clip) — the clip
    /// path otherwise re-scans the whole image on every redraw.
    bounds_full: OnceLock<(f32, f32)>,
    bounds_clip: OnceLock<(f32, f32)>,
    /// The actual sample `[min, max]` ([`FrameData::value_extent`]), memoized
    /// for the same reason.
    extent: OnceLock<(f32, f32)>,
    /// The whole-image percentile histogram and its sample total, memoized for
    /// the same reason the bounds above are — it is content-invariant — but for
    /// a different caller: the *non-default* clip percentile.
    ///
    /// `bounds_clip` only covers 0.01%; any other percentile is computed fresh,
    /// and each one re-scanned the whole image. The histogram, though, does not
    /// depend on the percentile at all — only the walk over it does. So dragging
    /// the clip slider was re-binning 16.7 M samples per update to answer a
    /// question a 64 Ki-bin walk answers, on the UI thread, in both CPU and GPU
    /// modes. See [`FrameData::full_hist_int`].
    ///
    /// Filled lazily and **only for frames big enough to be worth it** (see
    /// [`HIST_CACHE_RATIO`]), so this is never a large fraction of a frame's
    /// footprint and the frame cache's accounting stays honest.
    hist_int: OnceLock<Option<(Vec<u32>, u32)>>,
    /// The float counterpart, binned over the frame's own value extent. Always
    /// worth memoizing — [`percentile::FLOAT_BINS`] is 4096, so the table is
    /// 16 KiB whatever the image size.
    hist_float: OnceLock<Option<(Vec<u32>, u32)>>,
    /// Decoded from a 1-bit bilevel TIFF: a boolean mask. Rendered as pure
    /// black/white (false/true) rather than through the tone mapping, and
    /// available to tint another pane as an overlay.
    mask: bool,
}

/// A small neutral still, used as the initial image of a fresh Compute pane
/// before a source has been chosen / reduced.
pub fn placeholder_frame() -> FrameData {
    FrameData::new([64, 64], 1, Samples::U8(vec![40; 64 * 64]))
}

impl FrameData {
    pub fn new(size: [usize; 2], channels: usize, samples: Samples) -> Self {
        Self {
            size,
            channels,
            samples,
            uid: NEXT_FRAME_UID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            bounds_full: OnceLock::new(),
            bounds_clip: OnceLock::new(),
            extent: OnceLock::new(),
            hist_int: OnceLock::new(),
            hist_float: OnceLock::new(),
            mask: false,
        }
    }

    /// This frame's process-unique identity — see [`FrameData::uid`].
    #[inline]
    pub fn uid(&self) -> u64 {
        self.uid
    }

    /// Like [`FrameData::new`] but flagged as a boolean mask (1-bit source).
    pub fn new_mask(size: [usize; 2], channels: usize, samples: Samples) -> Self {
        let mut f = Self::new(size, channels, samples);
        f.mask = true;
        f
    }

    /// Extract the axis-aligned sub-rectangle `[x, y, w, h]` (clamped to the
    /// frame) as a new **independent** frame — same sample type / channel count /
    /// mask flag, but its own memoized bounds. The export uses this to run the
    /// whole tone pipeline (LUT bounds + LUT render + the proprietary operators)
    /// on **only** the cropped region instead of the full image.
    pub fn crop(&self, x: usize, y: usize, w: usize, h: usize) -> FrameData {
        let sw = self.size[0];
        let x0 = x.min(sw);
        let y0 = y.min(self.size[1]);
        let x1 = (x0 + w).min(sw);
        let y1 = (y0 + h).min(self.size[1]);
        let (cw, ch) = (x1 - x0, y1 - y0);
        let n = self.channels;
        // Copy each output row as one contiguous slice of the source row.
        macro_rules! rows {
            ($v:expr) => {{
                let mut out = Vec::with_capacity(cw * ch * n);
                for row in y0..y1 {
                    let s = (row * sw + x0) * n;
                    out.extend_from_slice(&$v[s..s + cw * n]);
                }
                out
            }};
        }
        let samples = match &self.samples {
            Samples::U8(v) => Samples::U8(rows!(v)),
            Samples::U16(v) => Samples::U16(rows!(v)),
            Samples::F32(v) => Samples::F32(rows!(v)),
        };
        let mut f = FrameData::new([cw, ch], n, samples);
        f.mask = self.mask;
        f
    }

    /// `frame` at the Scale target `fit`: itself when there is none or it is
    /// already that size, else its [`Self::resample_nearest`]. The one rule the
    /// cache, the decode pool and the export share.
    pub fn fitted(frame: Arc<FrameData>, fit: Option<[usize; 2]>) -> Arc<FrameData> {
        match fit {
            Some(size) if frame.size != size => Arc::new(frame.resample_nearest(size)),
            _ => frame,
        }
    }

    /// This frame **nearest-neighbour** resampled to `size` (`[width, height]`)
    /// as a new independent frame — same sample type / channels / mask flag. Every
    /// output sample is a copy of the source sample whose area its centre falls
    /// in (never a blend), so the result still holds only true source values: a
    /// ×2 upscale repeats each sample twice per axis, a ÷2 downscale keeps one of
    /// each 2×2 block. How a pane's **Scale** toggle brings a same-ratio image of
    /// another resolution onto the Control media's grid.
    pub fn resample_nearest(&self, size: [usize; 2]) -> FrameData {
        let [sw, sh] = self.size;
        let [w, h] = size;
        let n = self.channels;
        // Source column/row of each output column/row: the sample under the
        // output pixel's centre, `floor((x + ½) · sw / w)`, in integers.
        let map = |dst: usize, src: usize| -> Vec<usize> {
            (0..dst)
                .map(|x| ((2 * x + 1) * src / (2 * dst)).min(src.saturating_sub(1)))
                .collect()
        };
        let (xs, ys) = (map(w, sw), map(h, sh));
        macro_rules! pick {
            ($v:expr) => {{
                let mut out = Vec::with_capacity(w * h * n);
                for &sy in &ys {
                    let row = &$v[sy * sw * n..(sy + 1) * sw * n];
                    for &sx in &xs {
                        out.extend_from_slice(&row[sx * n..(sx + 1) * n]);
                    }
                }
                out
            }};
        }
        let samples = if sw == 0 || sh == 0 {
            // Nothing to sample from: an empty frame of the right type.
            match &self.samples {
                Samples::U8(_) => Samples::U8(vec![0; w * h * n]),
                Samples::U16(_) => Samples::U16(vec![0; w * h * n]),
                Samples::F32(_) => Samples::F32(vec![0.0; w * h * n]),
            }
        } else {
            match &self.samples {
                Samples::U8(v) => Samples::U8(pick!(v)),
                Samples::U16(v) => Samples::U16(pick!(v)),
                Samples::F32(v) => Samples::F32(pick!(v)),
            }
        };
        let mut f = FrameData::new(size, n, samples);
        f.mask = self.mask;
        f
    }

    /// True when this frame is a boolean mask (decoded from a 1-bit TIFF).
    pub fn is_mask(&self) -> bool {
        self.mask
    }

    /// Bytes held by the sample buffer, for the cache memory budget.
    pub fn byte_len(&self) -> usize {
        let n = self.size[0] * self.size[1] * self.channels;
        n * match self.samples {
            Samples::U8(_) => 1,
            Samples::U16(_) => 2,
            Samples::F32(_) => 4,
        }
    }

    #[inline]
    pub fn sample(&self, idx: usize) -> u32 {
        match &self.samples {
            Samples::U8(v) => v[idx] as u32,
            Samples::U16(v) => v[idx] as u32,
            Samples::F32(v) => v[idx] as u32, // fallback; float paths use sample_f
        }
    }

    /// Native value of one sample as `f32` (float-aware).
    #[inline]
    fn sample_f(&self, idx: usize) -> f32 {
        match &self.samples {
            Samples::U8(v) => v[idx] as f32,
            Samples::U16(v) => v[idx] as f32,
            Samples::F32(v) => v[idx],
        }
    }

    #[inline]
    pub fn is_float(&self) -> bool {
        matches!(self.samples, Samples::F32(_))
    }

    /// 16-bit unsigned samples — the proprietary operators' native input format
    /// (`crate::imageproc::accepts`).
    #[inline]
    pub fn is_u16(&self) -> bool {
        matches!(self.samples, Samples::U16(_))
    }

    /// Short native-format label for the footer readout (`uint8` / `uint16` /
    /// `float32`).
    pub fn kind_label(&self) -> &'static str {
        match self.samples {
            Samples::U8(_) => "uint8",
            Samples::U16(_) => "uint16",
            Samples::F32(_) => "float32",
        }
    }

    /// More than 8 bits per sample (16-bit or float) → clip-on-load default.
    pub fn hi_depth(&self) -> bool {
        !matches!(self.samples, Samples::U8(_))
    }

    /// Largest representable value for the sample type (255 or 65535). For
    /// floats there is no fixed maximum, so display code uses the data extent
    /// instead — this returns the nominal scene-linear ceiling of `1.0`.
    pub fn max_possible(&self) -> u32 {
        match self.samples {
            Samples::U8(_) => 255,
            Samples::U16(_) => 65535,
            Samples::F32(_) => 1,
        }
    }

    /// Actual [min, max] of the colour samples, in native units (NaN-skipping).
    /// Falls back to the nominal range for empty / all-NaN frames.
    ///
    /// Memoized: the decode worker computes it as each frame is decoded, before
    /// it enters the cache, so the per-media **global statistics**
    /// (`Media::resident_extent`) fold already-known values instead of scanning
    /// every resident frame on the UI thread.
    pub fn value_extent(&self) -> (f32, f32) {
        *self.extent.get_or_init(|| self.compute_value_extent())
    }

    /// The scan behind [`FrameData::value_extent`].
    ///
    /// Past [`PAR_MIN_SCAN_PX`] the scan splits across cores: min/max is
    /// associative, so the per-chunk extents merge to exactly the serial answer
    /// whatever order the chunks finish in. NaN survives the split too — a NaN
    /// sample fails both `<` and `>`, so it never enters a local extent, and the
    /// merge below uses `f32::min`/`max`, which return the non-NaN operand.
    fn compute_value_extent(&self) -> (f32, f32) {
        let (min, max) = match &self.samples {
            Samples::U8(v) => sample_extent(v, self.channels, self.color_channels()),
            Samples::U16(v) => sample_extent(v, self.channels, self.color_channels()),
            Samples::F32(v) => sample_extent(v, self.channels, self.color_channels()),
        };
        if min > max {
            (0.0, self.max_possible() as f32)
        } else {
            (min, max)
        }
    }

    /// The colour samples as interleaved `f32`, alpha excluded: returns the
    /// colour-channel count (1 or 3) and a `w*h*cc` buffer. Lets a test read a
    /// frame's values back regardless of its sample type.
    #[cfg(test)]
    pub fn color_f32(&self) -> (usize, Vec<f32>) {
        let cc = self.color_channels();
        let px = self.size[0] * self.size[1];
        let mut out = Vec::with_capacity(px * cc);
        for i in 0..px {
            let base = i * self.channels;
            for c in 0..cc {
                out.push(self.sample_f(base + c));
            }
        }
        (cc, out)
    }

    /// Channels that carry colour (alpha excluded) — used for stats and to gate
    /// the mono-only Colormap tone.
    pub(crate) fn color_channels(&self) -> usize {
        if self.channels >= 3 {
            3
        } else {
            1
        }
    }

    /// Native-value readout of one pixel, e.g. `14273` or `R 201 G 198 B 195`.
    pub fn pixel_string(&self, x: usize, y: usize) -> String {
        let base = (y * self.size[0] + x) * self.channels;
        if self.is_float() {
            if self.color_channels() == 1 {
                format!("{:.4}", self.sample_f(base))
            } else {
                format!(
                    "R {:.4} G {:.4} B {:.4}",
                    self.sample_f(base),
                    self.sample_f(base + 1),
                    self.sample_f(base + 2)
                )
            }
        } else if self.color_channels() == 1 {
            format!("{}", self.sample(base))
        } else {
            format!(
                "R {} G {} B {}",
                self.sample(base),
                self.sample(base + 1),
                self.sample(base + 2)
            )
        }
    }

    /// Mean native intensity of one pixel across its colour channels (alpha
    /// excluded) — the scalar value plotted along the line-profile graph. Mono
    /// frames return the single sample; colour frames the average of R/G/B.
    pub fn intensity_at(&self, x: usize, y: usize) -> f32 {
        let base = (y * self.size[0] + x) * self.channels;
        let cc = self.color_channels();
        let mut sum = 0.0;
        for c in 0..cc {
            sum += self.sample_f(base + c);
        }
        sum / cc as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::loader::mask_bits;
    use crate::testutil::*;

    /// Nearest resampling copies whole samples: ×2 repeats each one twice per
    /// axis, ÷2 keeps one per 2×2 block, and channels stay interleaved together.
    #[test]
    fn resample_nearest_copies_true_samples() {
        let f = FrameData::new([2, 2], 1, Samples::U16(vec![1, 2, 3, 4]));
        let up = f.resample_nearest([4, 4]);
        let Samples::U16(v) = &up.samples else {
            panic!("sample type changed");
        };
        assert_eq!(up.size, [4, 4]);
        assert_eq!(v, &[1, 1, 2, 2, 1, 1, 2, 2, 3, 3, 4, 4, 3, 3, 4, 4]);
        let down = up.resample_nearest([2, 2]);
        let Samples::U16(v) = &down.samples else {
            panic!("sample type changed");
        };
        assert_eq!(v, &[1, 2, 3, 4]);

        let rgb = FrameData::new([2, 1], 3, Samples::U8(vec![1, 2, 3, 4, 5, 6]));
        let Samples::U8(v) = rgb.resample_nearest([4, 1]).samples else {
            panic!("sample type changed");
        };
        assert_eq!(v, vec![1, 2, 3, 1, 2, 3, 4, 5, 6, 4, 5, 6]);

        let mask = FrameData::new_mask([2, 2], 1, Samples::U8(vec![0, 1, 1, 0]));
        assert!(mask.resample_nearest([3, 3]).is_mask());
    }

    /// A Scale target resizes a still from its kept original (so a second
    /// target, or turning it off, never resamples a resample), and a sequence
    /// drops its resident frames and stores new ones at the target size.
    #[test]
    fn scale_target_resizes_stills_and_sequences() {
        let orig = FrameData::new([2, 2], 1, Samples::U8(vec![1, 2, 3, 4]));
        let mut still = Media::still("s".into(), orig);
        assert!(still.set_scale_to(Some([4, 4])));
        assert_eq!(still.size(), [4, 4]);
        assert_eq!(still.native_size(), [2, 2]);
        assert_eq!(still.resident(0).unwrap().size, [4, 4]);
        assert!(!still.set_scale_to(Some([4, 4])), "same target is a no-op");
        assert!(still.set_scale_to(Some([1, 1])));
        assert!(still.set_scale_to(None));
        let Samples::U8(v) = &still.resident(0).unwrap().samples else {
            panic!("sample type changed");
        };
        assert_eq!(v, &[1, 2, 3, 4], "original restored untouched");
        // A target equal to the own size is no scaling.
        assert!(!still.set_scale_to(Some([2, 2])));
        assert_eq!(still.scale_to(), None);

        let dir = fixture_dir("scale_seq");
        let files = write_png_run(&dir, 2, 8, 6);
        let mut seq = load_sequence(&files, "run".into()).expect("open run");
        let frame = |p: &std::path::Path| Arc::new(decode_file(p).unwrap());
        seq.insert(0, frame(&files[0]));
        assert!(seq.set_scale_to(Some([16, 12])));
        assert!(seq.resident(0).is_none(), "wrong-size frames dropped");
        assert_eq!(seq.size(), [16, 12]);
        seq.insert(1, frame(&files[1]));
        assert_eq!(seq.resident(1).unwrap().size, [16, 12]);
    }

    /// Opening a TIFF must not walk the whole file: the length starts at one
    /// page and pages are discovered by decoding, with `Ok(None)` marking the
    /// end. Pages differ in resolution on purpose (like real captures).
    #[test]
    fn tiff_length_is_discovered_lazily() {
        let dir = fixture_dir("lazy_len");
        let path = dir.join("seq.tif");
        write_multipage_tiff_u16(&path, &[[32, 24], [16, 12], [32, 24]]);
        let m = load(&path).expect("open tiff");
        // Fresh open knows only the first page and hasn't confirmed the end.
        assert_eq!(m.frame_count(), 1);
        assert!(!m.at_end());

        // Walk pages the way the app does until a probe finds nothing.
        let mut reader = SeqReader::open(&path).expect("open");
        let mut pages = 0;
        while let Some(frame) = reader.decode(pages).expect("decode") {
            // Per-page native size and values survive the round trip.
            let [w, h] = frame.size;
            assert_eq!(
                frame.sample(0),
                gray16_page(w, h, pages as u16 * 1000)[0] as u32
            );
            pages += 1;
        }
        assert_eq!(pages, 3, "all written pages decode");
        // Probing exactly at the end reports None, not an error.
        assert!(reader.decode(pages).unwrap().is_none());
    }

    /// The metadata-only frontier probe (`SeqReader::probe` + `Media::note_frontier`)
    /// discovers exactly the same length as a decode walk, but **without** making
    /// any frame resident — this is the seek fast-path that skips decompressing
    /// every page it rides past. `probe` reports the page's existence; the real
    /// The frontier is probed several pages ahead at once (`CimApp::probe_ahead`),
    /// so results arrive for indices that aren't the frontier yet — including,
    /// past the real end, a miss. Both outcomes must be ignored unless they land
    /// exactly at the frontier, or a batch would fix the length short of pages
    /// that actually exist.
    #[test]
    fn out_of_order_probe_results_cannot_truncate() {
        let dir = fixture_dir("probe_batch");
        let path = dir.join("seq.tif");
        write_multipage_tiff_u16(&path, &[[8, 6]; 4]);
        let mut m = load(&path).expect("open tiff");
        let mut reader = SeqReader::open(&path).expect("open");

        // A batch probing 0..8 against a 4-page file: pages 1..3 exist, 4..7 are
        // misses. Deliver the misses *first* — the order a pipelined batch can
        // genuinely produce, and the one that used to end the sequence at 1.
        for idx in [7usize, 6, 5, 4] {
            assert!(
                !reader.probe(idx).expect("probe"),
                "page {idx} is past the end"
            );
            m.frontier_ended(idx);
        }
        assert!(!m.at_end(), "a miss away from the frontier must not end it");
        assert_eq!(m.frame_count(), 1, "nor grow or shrink the known length");

        // Hits ahead of the frontier are likewise ignored, then applied in order
        // as the frontier reaches them.
        m.note_frontier(3);
        assert_eq!(
            m.frame_count(),
            1,
            "a hit away from the frontier is dropped"
        );
        for idx in 1..4 {
            assert!(reader.probe(idx).expect("probe"));
            m.note_frontier(idx);
        }
        assert_eq!(m.frame_count(), 4);

        // Only the miss *at* the frontier ends it — with the true length.
        assert!(!reader.probe(4).expect("probe"));
        m.frontier_ended(4);
        assert!(m.at_end());
        assert_eq!(m.frame_count(), 4, "every written page survived the batch");
    }

    /// length lands identically to `tiff_length_is_discovered_lazily`.
    #[test]
    fn probe_discovers_length_without_decoding() {
        let dir = fixture_dir("probe_len");
        let path = dir.join("seq.tif");
        write_multipage_tiff_u16(&path, &[[24, 16], [24, 16], [12, 8], [24, 16]]);
        let mut m = load(&path).expect("open tiff");
        let mut reader = SeqReader::open(&path).expect("open");

        // Walk the frontier via metadata-only probes, exactly as `drive_seek`
        // does, growing the known length one empty slot at a time.
        let mut guard = 0;
        while !m.at_end() {
            guard += 1;
            assert!(guard < 10_000, "probe discovery should terminate");
            let known = m.frame_count();
            if reader.probe(known).expect("probe") {
                m.note_frontier(known);
            } else {
                m.frontier_ended(known);
            }
        }

        // Compare against the true page count from a decode walk.
        let mut dec = SeqReader::open(&path).expect("open");
        let mut pages = 0;
        while dec.decode(pages).expect("decode").is_some() {
            pages += 1;
        }
        assert_eq!(pages, 4, "decode walk sees every written page");
        assert_eq!(m.frame_count(), pages, "probe length == decode length");
        assert_eq!(
            m.resident_count(),
            0,
            "probing must not decode/keep any frame resident"
        );
        assert_eq!(m.resident_bytes(), 0);
    }

    /// A numbered still run opens as one `FileSeq` media whose length is the
    /// file count (known up front, so it is immediately "at end"), with the
    /// first frame decoded eagerly and later frames decodable per file.
    #[test]
    fn file_sequence_opens_as_one_media() {
        let dir = fixture_dir("file_seq");
        let files = write_png_run(&dir, 12, 20, 10);
        let m = load_sequence(&files, "frame".into()).expect("open sequence");
        assert_eq!(m.frame_count(), 12);
        assert!(m.at_end(), "a file sequence knows its length up front");
        assert!(m.resident(0).is_some(), "first frame decoded eagerly");
        // A later frame decodes standalone from its own file.
        let f7 = decode_file(&files[7]).expect("decode frame 7");
        assert!(f7.size[0] > 0 && f7.size[1] > 0);
    }

    /// A run of multi-page TIFFs opens as one `ConcatSeq` whose length is the
    /// **sum** of the files' page counts, discovered lazily by rolling from one
    /// file to the next. Drives discovery exactly as the app does: probe the
    /// frontier, `insert` a decoded page or `frontier_ended` on a miss.
    #[test]
    fn concat_sequence_concatenates_pages() {
        let dir = fixture_dir("concat");
        let files = vec![dir.join("clip_000.tif"), dir.join("clip_001.tif")];
        write_multipage_tiff_u16(&files[0], &[[16, 12]; 4]); // 4 pages
        write_multipage_tiff_u16(&files[1], &[[16, 12]; 3]); // 3 pages
        let mut m = load_sequence(&files, "clip".into()).expect("open concat");
        assert!(matches!(m, Media::ConcatSeq(_)), "tiff run → ConcatSeq");
        assert_eq!(m.frame_count(), 1); // only the first page known at open

        // Walk the frontier until the real end, opening a fresh reader per probe.
        let mut guard = 0;
        while !m.at_end() {
            guard += 1;
            assert!(guard < 100, "discovery should terminate");
            let known = m.frame_count();
            let Some(DecodeReq::Tiff { page, path, .. }) = m.decode_job(known) else {
                break;
            };
            match SeqReader::open(&path).unwrap().decode(page).unwrap() {
                Some(frame) => m.insert(known, Arc::new(frame)),
                None => m.frontier_ended(known),
            }
        }

        assert_eq!(m.frame_count(), 7, "4 + 3 pages concatenated");
        let (_, map) = m.concat_layout().expect("concat layout");
        assert_eq!(map[0], (0, 0), "frame 0 = file 0 page 0");
        assert_eq!(map[3], (0, 3), "frame 3 = file 0 page 3 (last of clip_000)");
        assert_eq!(map[4], (1, 0), "frame 4 rolls into file 1 page 0");
        assert_eq!(map[6], (1, 2), "frame 6 = file 1 page 2 (last of clip_001)");
    }

    /// A complete measured layout shorter than what discovery already found
    /// (the files were rewritten shorter) is refused rather than adopted: the
    /// map would end before the known length, leaving frames with no
    /// `(file, page)` behind them.
    #[test]
    fn a_full_layout_shorter_than_discovery_is_refused() {
        let dir = fixture_dir("concat_shrink");
        let files = vec![dir.join("clip_000.tif"), dir.join("clip_001.tif")];
        write_multipage_tiff_u16(&files[0], &[[16, 12]; 4]);
        write_multipage_tiff_u16(&files[1], &[[16, 12]; 3]);
        let mut m = load_sequence(&files, "clip".into()).expect("open concat");
        while !m.at_end() {
            let known = m.frame_count();
            let Some(DecodeReq::Tiff { page, path, .. }) = m.decode_job(known) else {
                break;
            };
            match SeqReader::open(&path).unwrap().decode(page).unwrap() {
                Some(frame) => m.insert(known, Arc::new(frame)),
                None => m.frontier_ended(known),
            }
        }
        assert_eq!(m.frame_count(), 7);

        assert!(
            apply_offset_counts(&mut m, &[4, 2]).is_err(),
            "6 < 7 discovered"
        );
        assert_eq!(m.frame_count(), 7);
        assert_eq!(m.concat_layout().unwrap().1.len(), 7, "map left untouched");
        assert!(
            apply_offset_counts(&mut m, &[4, 3]).is_ok(),
            "the true layout"
        );
    }

    /// Mask truth is the stored bit the author set, independent of the TIFF's
    /// black/white sense. The `tiff` decoder normalises to intensity (inverting
    /// WhiteIsZero), so `mask_bits` flips it back for WhiteIsZero. Both cases
    /// must recover the same "left half set" pattern a `numpy` `True` block
    /// would produce. One row of 8 px; the packed byte is the decoder's output.
    #[test]
    fn mask_bits_recover_stored_true_regardless_of_photometric() {
        // BlackIsZero: decoder leaves stored bits as-is (set → 1 → 0b11110000).
        assert_eq!(
            mask_bits(&[0b1111_0000], 8, 1, false),
            vec![1, 1, 1, 1, 0, 0, 0, 0],
        );
        // WhiteIsZero: decoder already inverted the stored bits to intensity
        // (0b00001111); flipping back recovers the same set-region truth.
        assert_eq!(
            mask_bits(&[0b0000_1111], 8, 1, true),
            vec![1, 1, 1, 1, 0, 0, 0, 0],
        );
    }

    /// A 1-bit bilevel TIFF opens as a mask media whose decoded truth is the
    /// **stored bit** the author set, for both PhotometricInterpretation senses
    /// (the `tiff` decoder inverts WhiteIsZero to intensity; `mask_bits` flips
    /// it back). Width 13 exercises the byte-padded row unpacking.
    #[test]
    fn bilevel_tiff_opens_as_mask() {
        let dir = fixture_dir("bilevel");
        let (w, h) = (13usize, 6usize);
        // Stored truth: left half true — what a `numpy` bool block would set.
        let bits: Vec<u8> = (0..w * h).map(|i| u8::from(i % w < w / 2)).collect();

        for white_is_zero in [true, false] {
            let path = dir.join(format!("mask_wiz{}.tif", white_is_zero as u8));
            write_bilevel_tiff(&path, w, h, &bits, white_is_zero);

            let m = load(&path).expect("open mask tiff");
            assert!(m.is_mask(), "1-bit bilevel TIFF should be a mask media");
            let frame = SeqReader::open(&path)
                .unwrap()
                .decode(0)
                .unwrap()
                .expect("page 0");
            assert!(frame.is_mask(), "decoded page should be flagged as a mask");
            assert_eq!(frame.size, [w, h]);

            // Decoded truth == stored truth, independent of the photometric.
            for (i, &b) in bits.iter().enumerate() {
                assert_eq!(
                    frame.sample(i),
                    b as u32,
                    "px {i} (white_is_zero = {white_is_zero})"
                );
            }

            // Renders black/white at native size.
            let mut out = Vec::new();
            frame.render_into(0.0, 255.0, &mut out);
            assert_eq!(out.len(), w * h * 4);
        }
    }

    /// `crop` extracts the sub-rectangle's samples (clamped to the frame),
    /// preserving channels and mask flag, with independent (fresh) bounds.
    #[test]
    fn crop_extracts_subrect() {
        // 4×3 single-channel gradient, value = y*4 + x.
        let f = FrameData::new([4, 3], 1, Samples::U8((0..12).collect()));
        // Crop the 2×2 at (1, 1): values [5,6 / 9,10].
        let c = f.crop(1, 1, 2, 2);
        assert_eq!(c.size, [2, 2]);
        assert_eq!(c.channels, 1);
        match &c.samples {
            Samples::U8(v) => assert_eq!(v, &vec![5, 6, 9, 10]),
            _ => panic!("wrong sample type"),
        }
        // Out-of-bounds request clamps to the frame edge.
        let e = f.crop(3, 2, 10, 10);
        assert_eq!(e.size, [1, 1]);
        match &e.samples {
            Samples::U8(v) => assert_eq!(v, &vec![11]),
            _ => panic!("wrong sample type"),
        }
    }

    /// Inserting a frame accounts its bytes; evicting frees them and keeps the
    /// known length intact so the frame can be re-decoded later.
    #[test]
    fn eviction_frees_bytes_and_keeps_length() {
        let dir = fixture_dir("evict");
        let path = dir.join("seq.tif");
        write_multipage_tiff_u16(&path, &[[32, 24], [32, 24]]);
        let mut m = load(&path).expect("open tiff");
        assert_eq!(m.resident_bytes(), 0);

        let frame = SeqReader::open(&path)
            .unwrap()
            .decode(0)
            .unwrap()
            .expect("page 0");
        let bytes = frame.byte_len();
        assert!(bytes > 0);

        m.insert(0, Arc::new(frame));
        assert_eq!(m.resident_bytes(), bytes);
        assert!(m.resident(0).is_some());
        let len = m.frame_count();

        m.evict(0);
        assert_eq!(m.resident_bytes(), 0);
        assert!(m.resident(0).is_none());
        assert_eq!(
            m.frame_count(),
            len,
            "eviction must not change known length"
        );
    }

    /// The global statistics are the min/max over exactly the frames in memory:
    /// they widen as frames arrive and narrow again when one is evicted.
    #[test]
    fn resident_extent_folds_the_frames_in_memory() {
        let dir = fixture_dir("extent");
        let path = dir.join("seq.tif");
        write_multipage_tiff_u16(&path, &[[2, 1], [2, 1], [2, 1]]);
        let mut m = load(&path).expect("open tiff");
        assert_eq!(m.resident_extent(), None);

        let frame = |a, b| Arc::new(FrameData::new([2, 1], 1, Samples::U16(vec![a, b])));
        m.insert(0, frame(100, 200));
        assert_eq!(m.resident_extent(), Some((100.0, 200.0)));
        m.insert(1, frame(50, 150));
        m.insert(2, frame(120, 900));
        assert_eq!(m.resident_extent(), Some((50.0, 900.0)));
        m.evict(2);
        assert_eq!(m.resident_extent(), Some((50.0, 200.0)));
        // Replacing a resident frame is a change too (the fold is memoized on
        // the residency, so every way it moves must invalidate it).
        m.insert(1, frame(7, 8));
        assert_eq!(m.resident_extent(), Some((7.0, 200.0)));
        assert_eq!(m.resident_count(), 2);
        assert_eq!(&*m.resident_runs(), &[(0, 1)]);
        m.insert(2, frame(1, 2));
        m.evict(1);
        assert_eq!(&*m.resident_runs(), &[(0, 0), (2, 2)]);
        assert_eq!(m.resident_extent(), Some((1.0, 200.0)));
        // A Scale change drops every frame.
        m.set_scale_to(Some([4, 2]));
        assert_eq!((m.resident_extent(), m.resident_count()), (None, 0));
        assert!(m.resident_runs().is_empty());
    }

    /// The typed extent scan is the naive per-sample fold, exactly: every
    /// sample type, with and without alpha, NaN skipped, at bounds, and on both
    /// sides of the parallel threshold.
    #[test]
    fn the_extent_scan_matches_a_naive_fold() {
        fn naive(f: &FrameData) -> (f32, f32) {
            let (_, v) = f.color_f32();
            let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
            for s in v {
                if s < lo {
                    lo = s;
                }
                if s > hi {
                    hi = s;
                }
            }
            if lo > hi {
                (0.0, f.max_possible() as f32)
            } else {
                (lo, hi)
            }
        }
        let big = 600 * 600; // past PAR_MIN_SCAN_PX
        for (w, h) in [(7, 5), (600, 600)] {
            let n = w * h;
            for ch in [1usize, 3, 4] {
                let k = n * ch;
                let frames = [
                    FrameData::new(
                        [w, h],
                        ch,
                        Samples::U8((0..k).map(|i| (i * 37 % 251) as u8 + 2).collect()),
                    ),
                    FrameData::new([w, h], ch, Samples::U8(vec![255; k])),
                    FrameData::new(
                        [w, h],
                        ch,
                        Samples::U16((0..k).map(|i| (i * 7919 % 60000) as u16 + 9).collect()),
                    ),
                    FrameData::new([w, h], ch, Samples::U16(vec![0; k])),
                    FrameData::new(
                        [w, h],
                        ch,
                        Samples::F32(
                            (0..k)
                                .map(|i| {
                                    if i % 11 == 3 {
                                        f32::NAN
                                    } else {
                                        i as f32 * 0.37 - 50.0
                                    }
                                })
                                .collect(),
                        ),
                    ),
                    FrameData::new([w, h], ch, Samples::F32(vec![f32::NAN; k])),
                ];
                for f in &frames {
                    assert_eq!(
                        f.compute_value_extent(),
                        naive(f),
                        "{w}x{h}x{ch} (big: {})",
                        n >= big
                    );
                }
            }
        }
    }

    /// The extent is memoized on the frame — computed once, as it enters the
    /// cache — and is the true sample range, not the nominal one.
    #[test]
    fn value_extent_is_memoized_on_insert() {
        let dir = fixture_dir("extent_memo");
        let path = dir.join("seq.tif");
        write_multipage_tiff_u16(&path, &[[2, 2]]);
        let mut m = load(&path).expect("open tiff");
        let f = Arc::new(FrameData::new([2, 2], 1, Samples::U16(vec![7, 3, 9, 4])));
        assert!(f.extent.get().is_none());
        m.insert(0, f.clone());
        assert_eq!(f.extent.get(), Some(&(3.0, 9.0)));
        assert_eq!(f.value_extent(), (3.0, 9.0));
    }

    /// The incremental LRU peeks the oldest resident frame (by `last_used`),
    /// never the protected/shown one, and stays correct as frames are touched
    /// and evicted — the property `enforce_cache_budget` relies on.
    #[test]
    fn lru_evicts_oldest_and_protects_shown() {
        let dir = fixture_dir("lru");
        let path = dir.join("seq.tif");
        write_multipage_tiff_u16(&path, &[[16, 16], [16, 16], [16, 16], [16, 16]]);
        let mut m = load(&path).expect("open tiff");

        // Make frames 0..4 resident with strictly increasing recency (frame i
        // used at tick i+1), so frame 0 is the least recently used.
        for i in 0..4 {
            let f = SeqReader::open(&path)
                .unwrap()
                .decode(i)
                .unwrap()
                .expect("page");
            m.insert(i, Arc::new(f));
            m.touch(i, i as u64 + 1);
        }

        // Protecting the shown frame 0, the oldest evictable is frame 1.
        assert_eq!(m.lru_evictable(0).map(|(t, f, _)| (t, f)), Some((2, 1)));

        // Re-touching frame 1 to newest moves it to the back of the order.
        m.touch(1, 99);
        assert_eq!(m.lru_evictable(0).map(|(_, f, _)| f), Some(2));

        // Eviction walks the recency order: 2, then 3, then 1.
        m.evict(2);
        assert_eq!(m.lru_evictable(0).map(|(_, f, _)| f), Some(3));
        m.evict(3);
        assert_eq!(m.lru_evictable(0).map(|(_, f, _)| f), Some(1));
        m.evict(1);
        assert_eq!(m.lru_evictable(0), None); // only the shown frame is left
    }

    /// A generated (Compute add/sub) sequence is a pooled sequence like any
    /// other: frames count toward the budget and evict, and each frame
    /// remembers it was computed so the background fill doesn't redo an
    /// evicted one — until a Scale change invalidates them all.
    #[test]
    fn a_computed_sequence_shares_the_cache_and_remembers_what_it_computed() {
        let frame = || Arc::new(FrameData::new([4, 4], 1, Samples::F32(vec![1.0; 16])));
        let mut m = Media::computed("A − B".into(), [4, 4], 3);
        assert!(m.is_computed() && m.is_sequence() && m.at_end());
        assert_eq!(m.frame_count(), 3);
        assert!(m.decode_job(0).is_none(), "never decoded");
        assert_eq!((m.resident_count(), m.resident_bytes()), (0, 0));

        m.insert(1, frame());
        m.touch(1, 5);
        assert!(m.computed_done(1) && !m.computed_done(0));
        assert_eq!(m.resident_bytes(), 16 * 4);
        assert_eq!(m.lru_evictable(0).map(|(t, f, _)| (t, f)), Some((5, 1)));

        // Evicted, but still known as computed: the fill leaves it alone.
        m.evict(1);
        assert!(m.resident(1).is_none() && m.computed_done(1));
        assert_eq!(m.resident_bytes(), 0);

        // The inputs discovered more frames: the sequence grows, never shrinks.
        m.grow_computed(5);
        assert_eq!(m.frame_count(), 5);
        m.grow_computed(2);
        assert_eq!(m.frame_count(), 5);
        m.insert(4, frame());
        assert!(m.computed_done(4));

        // A Scale target makes every frame the wrong size: all forgotten.
        assert!(m.set_scale_to(Some([2, 2])));
        assert!(!m.computed_done(1) && !m.computed_done(4));
        assert_eq!(m.resident_count(), 0);
        m.insert(0, frame());
        assert_eq!(
            m.resident(0).map(|f| f.size),
            Some([2, 2]),
            "stored resampled"
        );
    }
}
