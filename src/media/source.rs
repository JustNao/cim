//! The `Media` model: the source kinds (still, multi-page TIFF, numbered file
//! run, concatenated TIFF run, video, computed sequence) behind one interface — length discovery,
//! residency / LRU bookkeeping, and how each frame is decoded (`DecodeReq`).

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::FrameData;
use crate::plugins::PluginId;

/// One media source shown in a pane.
pub enum Media {
    Still(Still),
    TiffSeq(TiffSeq),
    FileSeq(FileSeq),
    ConcatSeq(ConcatSeq),
    Video(VideoSeq),
    Plugin(PluginSeq),
    Computed(ComputedSeq),
}

/// A concatenation's frame files and its discovered `frame → (file, page)` map.
pub type ConcatLayout = (Vec<PathBuf>, Vec<(usize, usize)>);

/// How a media's frames lie in its files ([`Media::pages`]).
pub enum Pages {
    /// Every frame is a page of its only file.
    OneFile,
    /// One frame a file.
    PerFile,
    /// Each frame's (file, page).
    Map(Vec<(usize, usize)>),
    /// Several files, their pages not all counted yet.
    Unknown,
}

/// How the background pool should decode one frame of a sequence.
pub enum DecodeReq {
    /// Seek `page` of the multi-page TIFF at `path`, via a reader keyed by
    /// (pane id, `file`). A lone `TiffSeq` uses `file = 0` and `page = frame`;
    /// a `ConcatSeq` uses `file` to pick which TIFF in the run and `page` the
    /// page within it.
    ///
    /// `probe` = a **metadata-only** frontier probe: seek to the page and read
    /// just whether it exists (its IFD), without decoding pixels. Used to
    /// fast-forward lazy length discovery during a seek so the intervening pages
    /// aren't decompressed — only the landed target frame is.
    Tiff {
        file: usize,
        page: usize,
        path: PathBuf,
        probe: bool,
        /// Where the sequence enters the file (see [`TiffEntry`]); the default
        /// for every page of a concatenation.
        entry: TiffEntry,
    },
    /// Decode this standalone file — one frame of a numbered still sequence.
    File(PathBuf),
    /// Decode frame `frame` of the video at `path`, via the persistent per-pane
    /// `VideoReader` (keyed (pane id, 0)). A video's length is known up front,
    /// so it is only ever decoded, never probed.
    Video { path: PathBuf, frame: usize },
    /// Decode frame `frame` of the file at `path` through plugin `plugin`
    /// (§20): by any idle instance of it, or — `serial` — by the pane's only
    /// one, in queue order. Its length is known up front too.
    Plugin {
        plugin: PluginId,
        path: PathBuf,
        frame: usize,
        serial: bool,
    },
}

pub struct Still {
    pub(super) name: String,
    pub(super) frame: Arc<FrameData>,
    pub(super) hi_depth: bool,
    /// A JPEG 2000 still keeps its **codestream** here (see `media::jp2`): a
    /// fraction of the decoded frame's size, and what lets the image be
    /// re-levelled when the detail budget changes without re-reading the file.
    /// `None` for every other still (an ordinary image, a Compute result).
    pub(super) jp2: Option<super::jp2::Jp2Cache>,
    /// The decoded frame at its own size while `frame` holds a **Scale**d copy
    /// (see [`Media::set_scale_to`]) — kept so a new target, or turning Scale
    /// off, resamples from the original rather than from a resample. `None`
    /// when unscaled (`frame` is then the original).
    pub(super) native: Option<Arc<FrameData>>,
}

/// Sorted, inclusive `(first, last)` runs of resident frames.
pub type Runs = Arc<[(usize, usize)]>;

/// A sample `[min, max]`, `None` when there is nothing to measure.
type Extent = Option<(f32, f32)>;

/// Frame residency plus LRU / memory-budget bookkeeping, shared by both
/// sequence kinds (multi-page TIFF and numbered image files). Slots may be
/// evicted back to `None` to stay within the cache budget without changing the
/// known length.
pub(super) struct SeqCache {
    /// One slot per known frame; `None` = not resident (never decoded or evicted).
    cache: Vec<Option<Arc<FrameData>>>,
    /// Recency tick per frame, parallel to `cache`; the budget evicts the
    /// least-recently-used resident frames first.
    last_used: Vec<u64>,
    /// Running total of resident sample bytes (sum of `byte_len` over `Some`s).
    resident_bytes: usize,
    /// `(last_used, frame)` for every **resident** frame, ordered by recency, so
    /// the budget can peek the least-recently-used one in O(log n) instead of
    /// scanning + sorting the whole cache each over-budget tick. Kept in sync by
    /// `insert` / `touch` / `evict`; non-resident slots are never in the set.
    lru: BTreeSet<(u64, usize)>,
    /// The **Scale** target `[width, height]`: every frame stored is first
    /// nearest-resampled to it (see [`Media::set_scale_to`]). Applied here, in
    /// the one place frames enter the cache, so the background decodes (which
    /// normally arrive pre-scaled) and the synchronous fast-scan jumps alike
    /// hold scaled frames. `None` = frames keep their own size.
    fit: Option<[usize; 2]>,
    /// Bumped whenever the set of resident frames (or one of them) changes —
    /// the key of the two memos below, which the UI reads every update.
    residency: u64,
    /// `(residency, resident_extent)`: the fold over every resident frame's
    /// extent, recomputed only after the residency changes.
    extent_memo: Cell<Option<(u64, Extent)>>,
    /// `(residency, runs)`: the resident frames as sorted inclusive runs, for
    /// the scrubber's shading.
    runs_memo: RefCell<Option<(u64, Runs)>>,
}

impl SeqCache {
    /// A cache of `len` not-yet-resident frames.
    pub(super) fn new(len: usize) -> Self {
        Self {
            cache: vec![None; len],
            last_used: vec![0; len],
            resident_bytes: 0,
            lru: BTreeSet::new(),
            fit: None,
            residency: 0,
            extent_memo: Cell::new(None),
            runs_memo: RefCell::new(None),
        }
    }

    fn len(&self) -> usize {
        self.cache.len()
    }

    fn resident(&self, idx: usize) -> Option<Arc<FrameData>> {
        self.cache.get(idx).and_then(|slot| slot.clone())
    }

    /// Store a decoded frame. Replacing an existing slot re-accounts its bytes;
    /// inserting exactly at the end (`idx == len`) grows the known length by one
    /// (how a TIFF frontier probe discovers the next page). Out-of-range inserts
    /// are ignored.
    pub(super) fn insert(&mut self, idx: usize, frame: Arc<FrameData>) {
        let frame = FrameData::fitted(frame, self.fit);
        // Its sample min/max, for the global statistics (`resident_extent`).
        // Already memoized for a frame from the decode worker; this covers the
        // ones that reach the cache another way (a synchronous jump, a Computed
        // result, a resample to the Scale target just above).
        frame.value_extent();
        if idx <= self.cache.len() {
            self.residency += 1;
        }
        if idx < self.cache.len() {
            if let Some(old) = &self.cache[idx] {
                self.resident_bytes -= old.byte_len(); // already in `lru` at its tick
            } else {
                self.lru.insert((self.last_used[idx], idx)); // newly resident
            }
            self.resident_bytes += frame.byte_len();
            self.cache[idx] = Some(frame);
        } else if idx == self.cache.len() {
            self.resident_bytes += frame.byte_len();
            self.cache.push(Some(frame));
            self.last_used.push(0);
            self.lru.insert((0, idx));
        }
    }

    /// Grow the known length by one **empty** (non-resident) slot — how a
    /// metadata-only frontier probe records that a page exists without decoding
    /// it. Only advances at the frontier (`idx == len`); anything else is
    /// ignored (a real decode fills interior slots via `insert`).
    fn note_len(&mut self, idx: usize) {
        if idx == self.cache.len() {
            self.cache.push(None);
            self.last_used.push(0);
        }
    }

    /// Grow the known length to (at least) `len` in one step, all empty slots —
    /// how a **fast jump** records that pages exist through a validated target
    /// without probing each one. Never shrinks; existing slots are untouched.
    pub(super) fn note_len_to(&mut self, len: usize) {
        if len > self.cache.len() {
            self.cache.resize(len, None);
            self.last_used.resize(len, 0);
        }
    }

    fn touch(&mut self, idx: usize, clock: u64) {
        let Some(&old) = self.last_used.get(idx) else {
            return;
        };
        if old == clock {
            return;
        }
        // A resident frame moves within the recency order; keep `lru` in sync.
        if self.cache[idx].is_some() {
            self.lru.remove(&(old, idx));
            self.lru.insert((clock, idx));
        }
        self.last_used[idx] = clock;
    }

    fn evict(&mut self, idx: usize) {
        if let Some(Some(old)) = self.cache.get_mut(idx).map(|s| s.take()) {
            self.residency += 1;
            self.resident_bytes -= old.byte_len();
            self.lru.remove(&(self.last_used[idx], idx));
        }
    }

    /// Drop every resident frame (the known length stays) — a new Scale target
    /// makes them all the wrong size; they re-decode on demand.
    fn evict_all(&mut self) {
        for idx in 0..self.cache.len() {
            self.evict(idx);
        }
    }

    /// `[min, max]` over every resident frame's memoized sample extent, or
    /// `None` when nothing is resident.
    ///
    /// Read every update (global statistics feed `tone_sig`), so it is memoized
    /// on the residency: the fold — over the resident frames only, not every
    /// known slot — runs once per change.
    fn resident_extent(&self) -> Option<(f32, f32)> {
        if let Some((at, ext)) = self.extent_memo.get() {
            if at == self.residency {
                return ext;
            }
        }
        let ext = self
            .lru
            .iter()
            .filter_map(|&(_, i)| self.cache[i].as_ref())
            .map(|f| f.value_extent())
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
        self.extent_memo.set(Some((self.residency, ext)));
        ext
    }

    /// The resident frames as sorted, inclusive `(first, last)` runs —
    /// memoized on the residency, since the scrubber draws them every frame.
    fn resident_runs(&self) -> Runs {
        if let Some((at, runs)) = &*self.runs_memo.borrow() {
            if *at == self.residency {
                return runs.clone();
            }
        }
        let mut idx: Vec<usize> = self.lru.iter().map(|&(_, i)| i).collect();
        idx.sort_unstable();
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for k in idx {
            match runs.last_mut() {
                Some(last) if k == last.1 + 1 => last.1 = k,
                _ => runs.push((k, k)),
            }
        }
        let runs: Runs = runs.into();
        *self.runs_memo.borrow_mut() = Some((self.residency, runs.clone()));
        runs
    }

    /// The least-recently-used **resident** frame that isn't `protect` (the shown
    /// frame, never evicted), as `(last_used tick, frame, byte size)` — peeked
    /// from the recency order in O(log n). `None` when nothing else is resident.
    fn lru_evictable(&self, protect: usize) -> Option<(u64, usize, usize)> {
        self.lru.iter().find_map(|&(tick, frame)| {
            (frame != protect).then(|| {
                let bytes = self.cache[frame].as_ref().map_or(0, |f| f.byte_len());
                (tick, frame, bytes)
            })
        })
    }

    fn resident_count(&self) -> usize {
        self.lru.len() // exactly the resident frames
    }
}

/// A sequence **generated in memory** — a binary Compute pane's `A ± B`, one
/// result frame per timeline position. Nothing backs it on disk, so a frame is
/// never decoded: the app computes it from its inputs' resident frames and
/// `insert`s it. The frames live in an ordinary [`SeqCache`], so they share the
/// one cache budget with every other media and are evicted like any decoded
/// frame (an evicted one is simply recomputed when shown again).
pub struct ComputedSeq {
    pub(super) name: String,
    pub(super) size: [usize; 2],
    pub(super) frames: SeqCache,
    /// Frames computed at least once since the sequence was (re)built. The
    /// background fill skips these, so a frame the budget evicted isn't
    /// recomputed only to be evicted again — it comes back when it is *shown*.
    pub(super) done: Vec<bool>,
}

/// A video file (mp4/avi), decoded frame-by-frame through the ffmpeg CLI (see
/// `media/video.rs`). Its length is probed up front with ffprobe, so like a
/// `FileSeq` there is no lazy discovery and it is always "at end".
pub struct VideoSeq {
    pub(super) name: String,
    pub(super) path: PathBuf,
    pub(super) size: [usize; 2],
    /// Native frame rate (CFR assumption); kept for the seek math and a
    /// possible future "seed playback fps" feature.
    #[allow(dead_code)]
    pub(super) fps: f64,
    pub(super) frames: SeqCache,
}

/// A file read through a plugin's format (§20). Its length was given at opening,
/// so there is no lazy discovery and it is always "at end".
pub struct PluginSeq {
    pub(super) name: String,
    pub(super) path: PathBuf,
    pub(super) plugin: PluginId,
    /// Frame 0's; frames may differ.
    pub(super) size: [usize; 2],
    pub(super) hi_depth: bool,
    /// One instance reads every frame, in order (`cim_plugin::MediaInfo::serial`).
    pub(super) serial: bool,
    /// When each frame was taken, when the file says so.
    pub(super) clock: Option<Arc<crate::timeline::Clock>>,
    pub(super) frames: SeqCache,
}

/// How a multi-page TIFF sequence enters its file, from an offset token on the
/// command line (`PATH,PAGE@OFFSET` or `PATH@OFFSET`, typically from a
/// database of IFD offsets). Every reader of the file is opened with it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TiffEntry {
    /// The IFD byte offset that is the sequence's page 0 (`PATH@OFFSET`): the
    /// file is read from there on, so the jumped-at page is frame 0 and looping
    /// comes back to it. Pages before it in the file aren't part of the
    /// sequence. `None` = the header's first IFD, as usual.
    pub origin: Option<u64>,
    /// A page whose IFD offset is known up front (`PATH,PAGE@OFFSET`), seeded
    /// into each reader's [`PageTable`](super::PageTable) so it is read
    /// without walking the chain. Page numbers count from `origin`.
    pub known: Option<(usize, u64)>,
}

/// The frontier a header walk (`decoder::BackgroundDecoder::walk`) starts
/// from: the media's files, the next `(file, page)` to discover and the global
/// frame it would be. The walk follows the rule discovery does — the next page
/// of the file, else page 0 of the next file — so its answers land in order.
pub struct WalkStart {
    pub files: Vec<PathBuf>,
    pub entry: TiffEntry,
    pub file: usize,
    pub page: usize,
    pub frame: usize,
}

pub struct TiffSeq {
    pub(super) name: String,
    pub(super) path: PathBuf,
    pub(super) size: [usize; 2],
    pub(super) hi_depth: bool,
    /// Page 0 is 1-bit bilevel → this is a boolean-mask sequence.
    pub(super) is_mask: bool,
    /// Frames known so far. Grows lazily as later pages are decoded — we never
    /// walk the whole file to learn its length.
    pub(super) frames: SeqCache,
    /// Set once a probe past `frames.len()` found no more pages: the real end.
    pub(super) at_end: bool,
    pub(super) entry: TiffEntry,
}

/// A sequence whose frames are individual numbered image files (one file per
/// frame) — e.g. `frame_000.png … frame_011.png`, given on the command line as
/// a compact `PREFIX%0Xu SUFFIX,START,END` token. Unlike a TIFF its length is
/// known up front (the file list), so there is no lazy discovery and it is
/// always "at end".
pub struct FileSeq {
    pub(super) name: String,
    pub(super) paths: Vec<PathBuf>,
    pub(super) size: [usize; 2],
    pub(super) hi_depth: bool,
    pub(super) frames: SeqCache,
}

/// Several multi-page TIFFs presented as **one** continuous timeline: when
/// `movie_000.tif` runs out of pages the timeline rolls straight into
/// `movie_001.tif`, and so on. Opened from a compact `PREFIX%0Xu.tif,…` token.
///
/// Page counts per file aren't known up front (a TIFF's length is discovered
/// lazily, §4), so the global length grows one page at a time: the frontier
/// probe walks pages within the current file, and when a probe finds no page it
/// rolls over to the next file rather than ending the sequence — only the last
/// file's end is the real end.
pub struct ConcatSeq {
    pub(super) name: String,
    pub(super) files: Vec<PathBuf>,
    pub(super) size: [usize; 2],
    pub(super) hi_depth: bool,
    pub(super) frames: SeqCache,
    /// Global frame → (file index, page within that file). `map.len()` always
    /// equals `frames.len()` (the known length).
    pub(super) map: Vec<(usize, usize)>,
    /// The next (file, page) the frontier probe will try — not yet in `map`.
    pub(super) disc_file: usize,
    pub(super) disc_page: usize,
    /// Set once the *last* file has been exhausted: the real end.
    pub(super) at_end: bool,
}

impl Media {
    /// An empty generated sequence of `len` frames at `size` (see
    /// [`ComputedSeq`]); frames arrive through [`Self::insert`].
    pub fn computed(name: String, size: [usize; 2], len: usize) -> Media {
        Media::Computed(ComputedSeq {
            name,
            size,
            frames: SeqCache::new(len.max(1)),
            done: vec![false; len.max(1)],
        })
    }

    /// A generated sequence (see [`ComputedSeq`]).
    pub fn is_computed(&self) -> bool {
        matches!(self, Media::Computed(_))
    }

    /// Whether frame `idx` of a generated sequence has been computed since it
    /// was built (even if since evicted). `false` for any other media.
    pub fn computed_done(&self, idx: usize) -> bool {
        matches!(self, Media::Computed(c) if c.done.get(idx).copied().unwrap_or(false))
    }

    /// Grow a generated sequence to (at least) `len` frames — its inputs
    /// discovered more of their length. Never shrinks; other media ignore it.
    pub fn grow_computed(&mut self, len: usize) {
        if let Media::Computed(c) = self {
            c.frames.note_len_to(len);
            if c.done.len() < len {
                c.done.resize(len, false);
            }
        }
    }

    /// Wrap an in-memory frame as an always-resident still (e.g. a computed
    /// image). Not backed by a file.
    pub fn still(name: String, frame: FrameData) -> Media {
        let hi_depth = frame.hi_depth();
        Media::Still(Still {
            name,
            frame: Arc::new(frame),
            hi_depth,
            jp2: None,
            native: None,
        })
    }

    /// Re-decode a JPEG 2000 still at the level `budget` (decoded pixels) now
    /// implies, from the **kept codestream** — no file read. `Ok(false)` = not
    /// a JPEG 2000 still, or already at the right level, so nothing changed.
    /// Any other media is untouched.
    pub fn jp2_relevel(&mut self, budget: usize) -> anyhow::Result<bool> {
        let Media::Still(s) = self else {
            return Ok(false);
        };
        let Some(cache) = s.jp2.as_mut() else {
            return Ok(false);
        };
        match super::jp2::relevel(cache, budget)? {
            None => Ok(false),
            Some(frame) => {
                s.name = cache.display_name();
                s.hi_depth = frame.hi_depth();
                // A Scaled still stays scaled: the new level becomes the
                // original, and the shown frame its resample.
                let fit = s.native.as_ref().map(|_| s.frame.size);
                s.frame = Arc::new(frame);
                if let Some(size) = fit {
                    s.native = Some(s.frame.clone());
                    s.frame = Arc::new(s.frame.resample_nearest(size));
                }
                Ok(true)
            }
        }
    }

    /// For a JPEG 2000 still, the reduction it was decoded at: `(level, native
    /// size)`, level 0 meaning full resolution. `None` for anything else — the
    /// UI uses it to say what the detail budget did to the open images.
    pub fn jp2_level(&self) -> Option<(u32, [usize; 2])> {
        match self {
            Media::Still(s) => s.jp2.as_ref().map(|c| (c.level, c.native)),
            _ => None,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Media::Still(s) => &s.name,
            Media::TiffSeq(t) => &t.name,
            Media::FileSeq(f) => &f.name,
            Media::ConcatSeq(c) => &c.name,
            Media::Video(v) => &v.name,
            Media::Plugin(p) => &p.name,
            Media::Computed(c) => &c.name,
        }
    }

    /// A sequence's frame cache, or the still that has none. Most of what
    /// follows is "ask the cache, or answer for the still".
    fn store(&self) -> Result<&SeqCache, &Still> {
        match self {
            Media::Still(s) => Err(s),
            Media::TiffSeq(t) => Ok(&t.frames),
            Media::FileSeq(f) => Ok(&f.frames),
            Media::ConcatSeq(c) => Ok(&c.frames),
            Media::Video(v) => Ok(&v.frames),
            Media::Plugin(p) => Ok(&p.frames),
            Media::Computed(c) => Ok(&c.frames),
        }
    }

    fn store_mut(&mut self) -> Result<&mut SeqCache, &mut Still> {
        match self {
            Media::Still(s) => Err(s),
            Media::TiffSeq(t) => Ok(&mut t.frames),
            Media::FileSeq(f) => Ok(&mut f.frames),
            Media::ConcatSeq(c) => Ok(&mut c.frames),
            Media::Video(v) => Ok(&mut v.frames),
            Media::Plugin(p) => Ok(&mut p.frames),
            Media::Computed(c) => Ok(&mut c.frames),
        }
    }

    pub fn frame_count(&self) -> usize {
        match self.store() {
            Ok(f) => f.len(),
            Err(_) => 1,
        }
    }

    /// Whether this is a multi-frame sequence (not a single still). A multi-page
    /// TIFF counts even before its length is discovered (`frame_count` starts at
    /// 1), since it decodes and plays like a sequence; a generated one counts
    /// once it spans more than one frame.
    pub fn is_sequence(&self) -> bool {
        match self {
            Media::Still(_) => false,
            Media::Computed(c) => c.frames.len() > 1,
            _ => true,
        }
    }

    /// The size every frame is shown at: the **Scale** target when one is set
    /// (see [`Self::set_scale_to`]), else the media's own [`Self::native_size`].
    pub fn size(&self) -> [usize; 2] {
        self.scale_to().unwrap_or_else(|| self.native_size())
    }

    /// The media's own size (page 0 for a sequence), ignoring any Scale target.
    pub fn native_size(&self) -> [usize; 2] {
        match self {
            Media::Still(s) => s.native.as_ref().unwrap_or(&s.frame).size,
            Media::TiffSeq(t) => t.size,
            Media::FileSeq(f) => f.size,
            Media::ConcatSeq(c) => c.size,
            Media::Video(v) => v.size,
            Media::Plugin(p) => p.size,
            Media::Computed(c) => c.size,
        }
    }

    /// The **Scale** target this media's frames are resampled to, if any.
    pub fn scale_to(&self) -> Option<[usize; 2]> {
        match self.store() {
            Ok(f) => f.fit,
            Err(s) => s.native.as_ref().map(|_| s.frame.size),
        }
    }

    /// Show every frame **nearest-resampled** to `fit` (`[width, height]`), or at
    /// its own size for `None` — the media manager's **Scale** toggle, which
    /// brings an image onto the Control media's pixel grid. The media then *is*
    /// that size to everything downstream (view, readout, stats, overlays,
    /// export), and every sample it shows is still a true source sample. A still
    /// resamples its kept original at once; a sequence drops its resident frames,
    /// which re-decode already scaled (the decode pool resamples on its worker —
    /// [`Self::scale_to`] rides the request). Returns whether anything changed.
    pub fn set_scale_to(&mut self, fit: Option<[usize; 2]>) -> bool {
        // A target equal to the own size is no scaling at all.
        let fit = fit.filter(|&f| f != self.native_size());
        if fit == self.scale_to() {
            return false;
        }
        let cache = match self {
            Media::Still(s) => {
                let native = s.native.take().unwrap_or_else(|| s.frame.clone());
                match fit {
                    Some(size) => {
                        s.frame = Arc::new(native.resample_nearest(size));
                        s.native = Some(native);
                    }
                    None => s.frame = native,
                }
                return true;
            }
            Media::TiffSeq(t) => &mut t.frames,
            Media::FileSeq(f) => &mut f.frames,
            Media::ConcatSeq(c) => &mut c.frames,
            Media::Video(v) => &mut v.frames,
            Media::Plugin(p) => &mut p.frames,
            // Every computed frame is now the wrong size: forget them all, so the
            // fill recomputes them (already resampled, by `insert`).
            Media::Computed(c) => {
                c.done.iter_mut().for_each(|d| *d = false);
                &mut c.frames
            }
        };
        cache.fit = fit;
        cache.evict_all();
        true
    }

    /// For a sequence built from **several files concatenated into one timeline**
    /// (a numbered `%0Xd` run or a folder), the source file backing global frame
    /// `idx` and that frame's index **within** the file: a `FileSeq` is one still
    /// per file (in-file index always 0); a `ConcatSeq` maps the global frame to a
    /// `(file, page)` in its multi-page TIFFs. `None` for single-file media — a
    /// still or one multi-page TIFF — where there's no distinct local file to
    /// report (and for a not-yet-discovered `ConcatSeq` frame).
    pub fn local_file(&self, idx: usize) -> Option<(&Path, usize)> {
        match self {
            Media::FileSeq(f) => f.paths.get(idx).map(|p| (p.as_path(), 0)),
            Media::ConcatSeq(c) => c
                .map
                .get(idx)
                .map(|&(file, page)| (c.files[file].as_path(), page)),
            _ => None,
        }
    }

    /// Which file and page each frame is, for a worker that has no media to ask.
    pub fn pages(&self) -> Pages {
        match self {
            Media::FileSeq(_) => Pages::PerFile,
            Media::ConcatSeq(c) if c.at_end => Pages::Map(c.map.clone()),
            Media::ConcatSeq(_) => Pages::Unknown,
            _ => Pages::OneFile,
        }
    }

    /// When each frame was taken, as the file itself says (a plugin's format).
    pub fn clock(&self) -> Option<&Arc<crate::timeline::Clock>> {
        match self {
            Media::Plugin(p) => p.clock.as_ref(),
            _ => None,
        }
    }

    /// The rank, in the media's file list, of the file frame `idx` is in: the
    /// frame itself for a `FileSeq`, its file for a `ConcatSeq` (`None` while
    /// undiscovered), `0` for one-file media; `None` for a generated one.
    pub fn file_index(&self, idx: usize) -> Option<usize> {
        match self {
            Media::FileSeq(f) => (idx < f.paths.len()).then_some(idx),
            Media::ConcatSeq(c) => c.map.get(idx).map(|&(file, _)| file),
            Media::Computed(_) => None,
            _ => Some(0),
        }
    }

    /// The first frame of the file of rank `file` ([`Self::file_index`]'s
    /// inverse), from what is already discovered.
    pub fn file_start(&self, file: usize) -> Option<usize> {
        match self {
            Media::FileSeq(f) => (file < f.paths.len()).then_some(file),
            // The map runs file-major, page-minor: sorted, so a binary search.
            Media::ConcatSeq(c) => c.map.binary_search(&(file, 0)).ok(),
            Media::Computed(_) => None,
            _ => (file == 0).then_some(0),
        }
    }

    /// The inverse of [`Self::local_file`]: the global frame index showing `page`
    /// of `path`, or `None` when this media has no such frame **or hasn't
    /// discovered it yet**. Resolved from what is already known — the file list
    /// and, for a concatenation, the discovered part of the map — so this never
    /// touches the disk; a `ConcatSeq` freshly opened knows only its first page,
    /// and reaching further is [`super::fast_jump_to_file`]'s job.
    ///
    /// Used by a **reload** to land back on the file the user was watching rather
    /// than on the global index they were at — once a folder has gained or lost
    /// files, that index no longer names the same frame (§9).
    pub fn locate_file(&self, path: &Path, page: usize) -> Option<usize> {
        match self {
            // One still per file: the global index *is* the file's position.
            Media::FileSeq(f) if page == 0 => f.paths.iter().position(|p| p == path),
            Media::ConcatSeq(c) => {
                let file = c.files.iter().position(|p| p == path)?;
                // The map runs file-major, page-minor: sorted, so a binary search.
                c.map.binary_search(&(file, page)).ok()
            }
            _ => None,
        }
    }

    /// More than 8 bits per sample → clip-on-load is a sensible default.
    pub fn hi_depth(&self) -> bool {
        match self {
            Media::Still(s) => s.hi_depth,
            Media::TiffSeq(t) => t.hi_depth,
            Media::FileSeq(f) => f.hi_depth,
            Media::ConcatSeq(c) => c.hi_depth,
            // Video frames are always decoded to 8-bit (rgb24/gray).
            Media::Video(_) => false,
            Media::Plugin(p) => p.hi_depth,
            // Computed frames are float.
            Media::Computed(_) => true,
        }
    }

    /// Backed by one streaming reader (a `VideoReader`, a plugin's serial
    /// one). Worth knowing about because a
    /// non-sequential decode makes that reader kill and respawn its ffmpeg child
    /// with a new `-ss`, so an *opportunistic* decode (the timeline hover
    /// preview) must not issue one — it would throw away the streaming position
    /// playback depends on.
    pub fn is_video(&self) -> bool {
        match self {
            Media::Video(_) => true,
            Media::Plugin(p) => p.serial,
            _ => false,
        }
    }

    /// A boolean-mask media (1-bit bilevel TIFF): rendered black/white and
    /// available to tint another pane as an overlay. Only TIFFs are masks.
    pub fn is_mask(&self) -> bool {
        matches!(self, Media::TiffSeq(t) if t.is_mask)
    }

    pub fn resident(&self, idx: usize) -> Option<Arc<FrameData>> {
        match self.store() {
            Ok(f) => f.resident(idx),
            Err(s) => Some(s.frame.clone()),
        }
    }

    /// How the pool should decode frame `idx`, or `None` for an always-resident
    /// still. A TIFF page seeks in the persistent per-id reader; a numbered
    /// still sequence decodes that frame's own file; a concatenation maps the
    /// global frame to (file, page) — or, at the frontier, probes the next page.
    pub fn decode_job(&self, idx: usize) -> Option<DecodeReq> {
        self.job(idx, false)
    }

    /// A **metadata-only** frontier probe for frame `idx` (TIFF-backed media
    /// only): confirms the page exists without decoding its pixels, so a seek
    /// can pass it cheaply. `None` for stills / numbered still runs (a still
    /// run's length is known up front, so it never needs probing).
    pub fn probe_job(&self, idx: usize) -> Option<DecodeReq> {
        self.job(idx, true)
    }

    fn job(&self, idx: usize, probe: bool) -> Option<DecodeReq> {
        match self {
            Media::Still(_) => None,
            Media::TiffSeq(t) => Some(DecodeReq::Tiff {
                file: 0,
                page: idx,
                path: t.path.clone(),
                probe,
                entry: t.entry,
            }),
            // A numbered still run knows its length up front, so it is only ever
            // decoded, never probed.
            Media::FileSeq(f) if !probe => f.paths.get(idx).cloned().map(DecodeReq::File),
            Media::FileSeq(_) => None,
            Media::ConcatSeq(c) => c.job(idx, probe),
            // A video's length is known up front too: decode only, never probe.
            Media::Video(v) if !probe && idx < v.frames.len() => Some(DecodeReq::Video {
                path: v.path.clone(),
                frame: idx,
            }),
            Media::Video(_) => None,
            Media::Plugin(p) if !probe && idx < p.frames.len() => Some(DecodeReq::Plugin {
                plugin: p.plugin,
                path: p.path.clone(),
                frame: idx,
                serial: p.serial,
            }),
            Media::Plugin(_) => None,
            // Computed by the app from its inputs, never decoded.
            Media::Computed(_) => None,
        }
    }

    pub fn insert(&mut self, idx: usize, frame: Arc<FrameData>) {
        match self {
            Media::Still(_) => {}
            Media::TiffSeq(t) => t.frames.insert(idx, frame),
            Media::FileSeq(f) => f.frames.insert(idx, frame),
            Media::ConcatSeq(c) => c.insert(idx, frame),
            Media::Video(v) => v.frames.insert(idx, frame),
            Media::Plugin(p) => p.frames.insert(idx, frame),
            Media::Computed(c) => {
                if idx < c.frames.len() {
                    c.frames.insert(idx, frame);
                    c.done[idx] = true;
                }
            }
        }
    }

    /// Mark frame `idx` as used at `clock`, so the budget evicts it last.
    pub fn touch(&mut self, idx: usize, clock: u64) {
        if let Ok(f) = self.store_mut() {
            f.touch(idx, clock);
        }
    }

    /// Drop a resident frame to reclaim memory. The known length is unchanged;
    /// the frame simply re-decodes on demand if shown again.
    pub fn evict(&mut self, idx: usize) {
        if let Ok(f) = self.store_mut() {
            f.evict(idx);
        }
    }

    /// Sample bytes currently resident, for the memory budget.
    pub fn resident_bytes(&self) -> usize {
        match self.store() {
            // A JPEG 2000 still's kept codestream counts too: it is real
            // resident memory, and hiding it from the budget would make the
            // slider's frame count a lie (stills never evict, so this only
            // ever *reports* — it can't be reclaimed).
            Ok(f) => f.resident_bytes,
            Err(s) => {
                s.frame.byte_len()
                    + s.native.as_ref().map_or(0, |f| f.byte_len())
                    + s.jp2.as_ref().map_or(0, |c| c.bytes.len())
            }
        }
    }

    /// The **global statistics**: `[min, max]` of the samples over every frame
    /// in memory, folded from each frame's memoized extent (computed by the
    /// decode worker, so this never scans pixels for a decoded frame). A still
    /// is its one frame. `None` when nothing is resident.
    /// Every frame in memory (a still's one frame).
    pub fn resident_frames_all(&self) -> Vec<Arc<FrameData>> {
        match self.store() {
            Ok(f) => f
                .lru
                .iter()
                .filter_map(|&(_, i)| f.cache[i].clone())
                .collect(),
            Err(s) => vec![s.frame.clone()],
        }
    }

    pub fn resident_extent(&self) -> Option<(f32, f32)> {
        match self.store() {
            Ok(f) => f.resident_extent(),
            Err(s) => Some(s.frame.value_extent()),
        }
    }

    /// The resident frames as sorted, inclusive `(first, last)` runs (memoized
    /// until residency changes). Stills return empty — their single frame is
    /// always needed and never evicted.
    pub fn resident_runs(&self) -> Runs {
        match self.store() {
            Ok(f) => f.resident_runs(),
            Err(_) => Arc::new([]),
        }
    }

    /// The least-recently-used evictable frame as `(tick, frame, bytes)`, never
    /// `protect` (the shown frame). Peeked from the recency order in O(log n) so
    /// the budget doesn't scan every slot. `None` for a still (never evicts) or
    /// when nothing else is resident.
    pub fn lru_evictable(&self, protect: usize) -> Option<(u64, usize, usize)> {
        match self.store() {
            Ok(f) => f.lru_evictable(protect),
            Err(_) => None,
        }
    }

    /// The kind of source, as an agent's `state` names it.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Media::Still(_) => "still",
            Media::TiffSeq(_) => "tiff",
            Media::FileSeq(_) => "files",
            Media::ConcatSeq(_) => "concat",
            Media::Video(_) => "video",
            Media::Plugin(_) => "plugin",
            Media::Computed(_) => "computed",
        }
    }

    /// A concatenation's pages per file, as far as discovered (a file not
    /// reached yet counts 0, the one being walked what is known of it).
    pub fn pages_known(&self) -> Option<Vec<usize>> {
        let Media::ConcatSeq(c) = self else {
            return None;
        };
        let mut pages = vec![0; c.files.len()];
        for &(file, _) in &c.map {
            pages[file] += 1;
        }
        Some(pages)
    }

    /// True once we've confirmed there is no page beyond what we already know.
    /// Always true for a still or a numbered still sequence (length is known);
    /// discovered lazily for a TIFF or a concatenation.
    pub fn at_end(&self) -> bool {
        match self {
            Media::Still(_)
            | Media::FileSeq(_)
            | Media::Video(_)
            | Media::Plugin(_)
            | Media::Computed(_) => true,
            Media::TiffSeq(t) => t.at_end,
            Media::ConcatSeq(c) => c.at_end,
        }
    }

    /// A frontier probe at `idx` found no page where one was expected. A
    /// `TiffSeq` has reached its real end; a `ConcatSeq` has finished the current
    /// file and rolls over to the next (only the last file's end is the real end).
    ///
    /// **Only at the frontier** (`idx == len`), the same rule
    /// [`Self::note_frontier`] follows — because the frontier is probed several
    /// pages ahead at once (`CimApp::probe_ahead`), so a probe past the real end
    /// can land while earlier pages are still in flight. Ending the sequence on it
    /// would fix the length short of pages that do exist. A dropped result costs
    /// nothing: the probe is re-issued once the frontier reaches it.
    #[cfg(test)]
    pub fn frontier_ended(&mut self, idx: usize) {
        self.frontier_ended_at(idx, None);
    }

    /// [`frontier_ended`](Self::frontier_ended) for an answer about `(file,
    /// page)`: a concatenation rolls on only when that is the page its frontier
    /// is at. Two answers for one frontier — a header walk's and a decode's —
    /// would otherwise each roll it, skipping a whole file.
    pub fn frontier_ended_at(&mut self, idx: usize, at: Option<(usize, usize)>) {
        if idx != self.frame_count() || !self.frontier_is(at) {
            return;
        }
        match self {
            Media::TiffSeq(t) => t.at_end = true,
            Media::ConcatSeq(c) => c.roll_to_next_file(),
            _ => {}
        }
    }

    /// A **metadata-only** frontier probe confirmed a page exists at `idx`
    /// without decoding it: grow the known length by one empty (non-resident)
    /// slot so a seek can pass it. The frame decodes on demand when actually
    /// shown. Only advances at the frontier (`idx == len`).
    #[cfg(test)]
    pub fn note_frontier(&mut self, idx: usize) {
        self.note_frontier_at(idx, None);
    }

    /// [`note_frontier`](Self::note_frontier) for an answer about `(file,
    /// page)`, taken only when that is the page the frontier is at.
    pub fn note_frontier_at(&mut self, idx: usize, at: Option<(usize, usize)>) {
        if !self.frontier_is(at) {
            return;
        }
        match self {
            Media::TiffSeq(t) => t.frames.note_len(idx),
            Media::ConcatSeq(c) => c.note_frontier(idx),
            _ => {}
        }
    }

    /// Whether `at` (a `(file, page)` an answer was about, `None` = unsaid) is
    /// where a concatenation's frontier is; anything else has one file.
    fn frontier_is(&self, at: Option<(usize, usize)>) -> bool {
        match (self, at) {
            (Media::ConcatSeq(c), Some(at)) => at == (c.disc_file, c.disc_page),
            _ => true,
        }
    }

    /// Where a header walk past the known length starts (see
    /// [`WalkStart`]): `None` once the end is known, or for media whose length
    /// isn't discovered (stills, numbered runs, videos).
    pub fn walk_start(&self) -> Option<WalkStart> {
        match self {
            Media::TiffSeq(t) if !t.at_end => Some(WalkStart {
                files: vec![t.path.clone()],
                entry: t.entry,
                file: 0,
                page: t.frames.len(),
                frame: t.frames.len(),
            }),
            Media::ConcatSeq(c) if !c.at_end => Some(WalkStart {
                files: c.files.clone(),
                entry: TiffEntry::default(),
                file: c.disc_file,
                page: c.disc_page,
                frame: c.map.len(),
            }),
            _ => None,
        }
    }

    /// A counter that moves whenever a frame is inserted or evicted — so "has
    /// anything in memory changed?" is one comparison. Only comparable within
    /// the same `Media` (a fresh one starts again at 0); a still never changes.
    pub fn residency(&self) -> u64 {
        match self.store() {
            Ok(f) => f.residency,
            Err(_) => 0,
        }
    }

    pub fn resident_count(&self) -> usize {
        match self.store() {
            Ok(f) => f.resident_count(),
            Err(_) => 1,
        }
    }

    /// For a concatenation, the file list plus the discovered global→(file,page)
    /// map, so an export can snapshot it. `None` for other media.
    pub fn concat_layout(&self) -> Option<ConcatLayout> {
        match self {
            Media::ConcatSeq(c) => Some((c.files.clone(), c.map.clone())),
            _ => None,
        }
    }
}

const DISAGREE: &str = "measured page counts disagree with the discovered timeline";

/// The global `(file, page)` map of files with `counts` pages each, with room
/// for `extra` more entries.
fn layout_map(counts: &[usize], extra: usize) -> Vec<(usize, usize)> {
    let mut map = Vec::with_capacity(counts.iter().sum::<usize>() + extra);
    for (i, &n) in counts.iter().enumerate() {
        map.extend((0..n).map(|p| (i, p)));
    }
    map
}

impl ConcatSeq {
    /// Map global frame `idx` to a decode (or, with `probe`, a metadata-only)
    /// request. Frames already in `map` resolve directly; the frontier
    /// (`idx == map.len()`) probes the next (file, page) to discover.
    fn job(&self, idx: usize, probe: bool) -> Option<DecodeReq> {
        let (file, page) = if idx < self.map.len() {
            self.map[idx]
        } else if idx == self.map.len() {
            (self.disc_file, self.disc_page)
        } else {
            return None;
        };
        self.files.get(file).map(|path| DecodeReq::Tiff {
            file,
            page,
            path: path.clone(),
            probe,
            entry: TiffEntry::default(),
        })
    }

    fn insert(&mut self, idx: usize, frame: Arc<FrameData>) {
        if idx == self.frames.len() {
            self.advance_map();
        }
        self.frames.insert(idx, frame);
    }

    /// A metadata-only frontier probe confirmed the next global frame exists
    /// (still within the current file): record where it lives and grow the
    /// known length by one empty slot, without decoding its pixels.
    fn note_frontier(&mut self, idx: usize) {
        if idx == self.frames.len() {
            self.advance_map();
            self.frames.note_len(idx);
        }
    }

    /// Frontier confirmed: record where this global frame lives and step the
    /// probe to the next page of the same file.
    fn advance_map(&mut self) {
        self.map.push((self.disc_file, self.disc_page));
        self.disc_page += 1;
    }

    /// The current file has no more pages: continue the timeline at the start of
    /// the next file, or mark the real end if this was the last file.
    fn roll_to_next_file(&mut self) {
        self.disc_file += 1;
        self.disc_page = 0;
        if self.disc_file >= self.files.len() {
            self.at_end = true;
        }
    }

    /// A **fast jump** measured the exact page counts of files `0..file`
    /// (`counts`, one per file) and validated the target page at (`file`,
    /// `page`): extend the global map through the target in one step, without
    /// probing anything in between. The measured layout must agree with
    /// whatever prefix ordinary discovery had already built — a mismatch means
    /// the stride prediction and the real IFD chain disagree, so the jump is
    /// refused (`Err`) and **nothing changes**. Never shrinks the known length.
    pub(super) fn extend_known(
        &mut self,
        counts: &[usize],
        file: usize,
        page: usize,
    ) -> Result<(), String> {
        debug_assert_eq!(counts.len(), file);
        let mut new_map = layout_map(counts, page + 1);
        new_map.extend((0..=page).map(|p| (file, p)));
        self.agrees_with(&new_map)?;
        if new_map.len() <= self.map.len() {
            return Ok(()); // already discovered this far — nothing to extend
        }
        self.map = new_map;
        self.disc_file = file;
        self.disc_page = page + 1;
        self.frames.note_len_to(self.map.len());
        Ok(())
    }

    /// `Err` unless `new_map` matches the map discovery already built over the
    /// span both cover.
    fn agrees_with(&self, new_map: &[(usize, usize)]) -> Result<(), String> {
        let known = self.map.len().min(new_map.len());
        if self.map[..known] != new_map[..known] {
            return Err(DISAGREE.into());
        }
        Ok(())
    }

    /// A **fast offset discovery** measured every file's exact page count
    /// (`counts`, one per file): build the complete global map from them, grow
    /// the known length to the total, and mark the real end — so the whole
    /// timeline becomes seekable at once. Like `extend_known`, the measured
    /// layout must agree with whatever prefix ordinary discovery already built
    /// (`Err` on disagreement, nothing changed).
    pub(super) fn set_full_layout(&mut self, counts: &[usize]) -> Result<(), String> {
        debug_assert_eq!(counts.len(), self.files.len());
        let new_map = layout_map(counts, 0);
        self.agrees_with(&new_map)?;
        // The complete layout replaces the map outright, so unlike
        // `extend_known` a shorter one can't be a no-op: it would leave frames
        // discovered past its end with no `(file, page)` behind them.
        if new_map.len() < self.map.len() {
            return Err(DISAGREE.into());
        }
        self.map = new_map;
        self.frames.note_len_to(self.map.len());
        self.disc_file = self.files.len();
        self.disc_page = 0;
        self.at_end = true;
        Ok(())
    }
}
