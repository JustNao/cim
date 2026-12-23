//! Opening and decoding media files: the `load*` constructors that turn paths
//! into [`Media`], the stateless still decoders, and the persistent
//! [`SeqReader`] (plus the TIFF bilevel-mask bit handling).

use rust_i18n::t;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use tiff::decoder::{Decoder, DecodingResult};
use tiff::ColorType;

use super::source::{ConcatSeq, FileSeq, Media, SeqCache, TiffEntry, TiffSeq};
use super::{Format, FrameData, Samples};

/// Open any supported file as a `Media`. A TIFF reads only its first header
/// here; its pages decode on the pool.
pub fn load(path: &Path) -> Result<Media> {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    match Format::decoder_for(path) {
        Format::Tiff => open_tiff(path, name),
        Format::Video => super::video::open_video(path, name),
        // May decode at a reduced resolution level, and keeps its codestream.
        Format::Jp2 => open_jp2_still(path, name),
        Format::Raster => open_still(path, name),
        Format::Plugin { id, .. } => super::plugin::open(id, path, name),
    }
}

/// [`load`] with the first frame resident and its default display bounds
/// computed, for an open that runs off the UI thread: the pane then shows
/// without a round trip through the decode pool. A first page that fails to
/// decode is left to the pool, which reports the error in the pane.
pub fn load_ready(path: &Path) -> Result<Media> {
    let mut media = load(path)?;
    if media.resident(0).is_none() && Format::decoder_for(path) == Format::Tiff {
        if let Ok(frame) = decode_file(path) {
            media.insert(0, Arc::new(frame));
        }
    }
    warm_first_bounds(&media);
    Ok(media)
}

/// [`load_sequence`] counterpart of [`load_ready`].
pub fn load_sequence_ready(files: &[PathBuf], name: String) -> Result<Media> {
    let media = load_sequence(files, name)?;
    warm_first_bounds(&media);
    Ok(media)
}

/// Compute frame 0's bounds for the tone a new pane starts with (clip on for
/// deep media), so the first render doesn't scan the frame on the UI thread.
fn warm_first_bounds(media: &Media) {
    warm_bounds(media, 0);
}

/// [`warm_first_bounds`] for the frame a pane opens on.
fn warm_bounds(media: &Media, idx: usize) {
    if let Some(frame) = media.resident(idx) {
        let clip = if media.hi_depth() {
            crate::tone::Stretch::Clip(crate::settings::ToneOptions::default().clip.percent)
        } else {
            crate::tone::Stretch::Extent
        };
        crate::cpu::install(|| crate::tone::frame_bounds(&frame, clip, None));
    }
}

fn open_still(path: &Path, name: String) -> Result<Media> {
    Ok(Media::still(name, decode_still_frame(path)?))
}

/// A JPEG 2000 still: decoded at the level the detail budget allows, holding on
/// to its codestream so the level can change later without re-reading the file.
fn open_jp2_still(path: &Path, name: String) -> Result<Media> {
    let (frame, cache) = super::jp2::open_jp2(path, name)?;
    let hi_depth = frame.hi_depth();
    Ok(Media::Still(super::source::Still {
        name: cache.display_name(),
        frame: Arc::new(frame),
        hi_depth,
        jp2: Some(cache),
        native: None,
    }))
}

fn open_tiff(path: &Path, name: String) -> Result<Media> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut dec = Decoder::new(BufReader::new(file))?;

    let (w, h) = dec.dimensions()?;
    let ct = dec.colortype()?;
    let hi_depth = color_bits(ct) > 8;
    let is_mask = matches!(ct, ColorType::Gray(1));

    // Only page 0 is inspected here. The page count is discovered lazily as
    // later frames are shown — walking every IFD up front would stall opening a
    // long sequence, and pages may even differ in resolution.
    Ok(Media::TiffSeq(TiffSeq {
        name,
        path: path.to_path_buf(),
        size: [w as usize, h as usize],
        hi_depth,
        is_mask,
        frames: SeqCache::new(1),
        at_end: false,
        entry: TiffEntry::default(),
    }))
}

/// Open the multi-page TIFF at `path` entering it as `entry` says — from an
/// offset token (`PATH,PAGE@OFFSET` / `PATH@OFFSET`, §4): the landing page
/// (`entry.known`'s, else page 0 = `entry.origin`'s) is decoded straight from
/// its IFD offset, without walking the pages before it, and left resident
/// with its bounds warmed, like [`load_ready`]. The known length runs through
/// that page; the rest is discovered as usual (forward from `origin`).
///
/// An offset comes from outside cim, so it is checked before it is trusted:
/// a plausible page header there ([`super::check_ifd`]) and a page that
/// decodes. Either failing is an error rather than a guess.
pub fn load_entry(path: &Path, entry: TiffEntry) -> Result<Media> {
    if entry == TiffEntry::default() {
        return load_ready(path);
    }
    if Format::decoder_for(path) != Format::Tiff {
        return Err(anyhow!(t!(
            "error.offset_not_tiff",
            path = path.display().to_string()
        )
        .into_owned()));
    }
    let bad = |offset: u64, why: String| {
        anyhow!(t!(
            "error.no_ifd_at",
            path = path.display().to_string(),
            offset = offset,
            why = why
        )
        .into_owned())
    };
    for offset in entry.origin.into_iter().chain(entry.known.map(|k| k.1)) {
        super::check_ifd(path, offset).map_err(|why| bad(offset, why))?;
    }
    let (land, offset) = match (entry.known, entry.origin) {
        (Some((page, offset)), _) => (page, offset),
        (None, Some(origin)) => (0, origin),
        (None, None) => unreachable!("the default entry opened above"),
    };
    let mut reader = SeqReader::open_entry(path, Arc::default(), entry)?;
    let frame = reader
        .decode(land)
        .map_err(|e| bad(offset, e.to_string()))?
        .ok_or_else(|| bad(offset, "past the last page".into()))?;
    let file = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    // A sequence that starts mid-file says so: its frame numbers aren't the
    // file's page numbers.
    let name = match entry.origin {
        Some(origin) => format!("{file} @{origin}"),
        None => file,
    };
    let mut frames = SeqCache::new(1);
    frames.note_len_to(land + 1);
    let media = Media::TiffSeq(TiffSeq {
        name,
        path: path.to_path_buf(),
        size: frame.size,
        hi_depth: frame.hi_depth(),
        is_mask: frame.is_mask(),
        frames,
        at_end: false,
        entry,
    });
    let mut media = media;
    media.insert(land, Arc::new(frame));
    warm_bounds(&media, land);
    Ok(media)
}

/// Open a numbered file run (a compact `PREFIX%0Xu…,…` token) as a single media.
/// Multi-page TIFFs are **concatenated** into one continuous timeline
/// (`ConcatSeq`); any other extension is a still-per-file sequence (`FileSeq`).
/// `name` is the display label (typically the token itself).
pub fn load_sequence(files: &[PathBuf], name: String) -> Result<Media> {
    let first = files
        .first()
        .ok_or_else(|| anyhow!(t!("error.empty_sequence").into_owned()))?;
    if Format::decoder_for(first) == Format::Tiff {
        load_concat(files, name)
    } else {
        load_file_seq(files, name)
    }
}

/// A numbered still sequence — one image file per frame. The first file is
/// decoded up front for the size / bit depth and kept resident so the pane
/// shows something immediately; the rest decode on demand.
fn load_file_seq(files: &[PathBuf], name: String) -> Result<Media> {
    let f0 = decode_file(&files[0])?;
    let size = f0.size;
    let hi_depth = f0.hi_depth();

    let mut frames = SeqCache::new(files.len());
    frames.insert(0, Arc::new(f0));

    Ok(Media::FileSeq(FileSeq {
        name,
        paths: files.to_vec(),
        size,
        hi_depth,
        frames,
    }))
}

/// Several multi-page TIFFs concatenated into one timeline. Only the first
/// page of the first file is read up front (size / depth + an instant first
/// frame); page counts per file are discovered lazily while browsing, rolling
/// from one file to the next at each file's end.
fn load_concat(files: &[PathBuf], name: String) -> Result<Media> {
    let f0 = decode_file(&files[0])?; // page 0 of the first TIFF
    let size = f0.size;
    let hi_depth = f0.hi_depth();

    let mut frames = SeqCache::new(1);
    frames.insert(0, Arc::new(f0));

    Ok(Media::ConcatSeq(ConcatSeq {
        name,
        files: files.to_vec(),
        size,
        hi_depth,
        frames,
        map: vec![(0, 0)], // global frame 0 = file 0, page 0
        disc_file: 0,
        disc_page: 1, // next frontier probe: page 1 of file 0
        at_end: false,
    }))
}

/// Decode one standalone file (a still, or one frame of a numbered sequence) at
/// native bit depth. Dispatches by extension like [`load`]: multi-page TIFFs
/// go through the `tiff` crate (page 0), JPEG 2000 through `media::jp2`,
/// everything else through the `image` crate.
pub fn decode_file(path: &Path) -> Result<FrameData> {
    match Format::decoder_for(path) {
        Format::Tiff => {
            let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
            let mut dec = Decoder::new(BufReader::new(file))?;
            decode_current(&mut dec)
        }
        Format::Plugin { id, .. } => super::plugin::decode_file(id, path),
        _ => decode_still_frame(path),
    }
}

/// Decode a still image file into a `FrameData` at its native sample type.
fn decode_still_frame(path: &Path) -> Result<FrameData> {
    use image::ColorType as C;
    if Format::decoder_for(path) == Format::Jp2 {
        return super::jp2::decode_jp2(path);
    }
    // The format is sniffed from the content (the extension is only a
    // fallback), so a path named without one — a symbolic link to an image —
    // decodes too.
    let dynimg = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(image::ImageError::IoError)
        .and_then(|r| r.decode())
        .with_context(|| {
            // Not an image after all: a plugin's file, the plugin off?
            crate::plugins::unused_for(path)
                .unwrap_or_else(|| format!("decode image {}", path.display()))
        })?;
    let (w, h) = (dynimg.width() as usize, dynimg.height() as usize);
    // `into_*` hands the buffer over without a copy when the type already matches.
    let (samples, channels) = match dynimg.color() {
        C::L8 | C::La8 => (Samples::U8(dynimg.into_luma8().into_raw()), 1),
        C::L16 | C::La16 => (Samples::U16(dynimg.into_luma16().into_raw()), 1),
        C::Rgb16 => (Samples::U16(dynimg.into_rgb16().into_raw()), 3),
        C::Rgba16 => (Samples::U16(dynimg.into_rgba16().into_raw()), 4),
        C::Rgb8 => (Samples::U8(dynimg.into_rgb8().into_raw()), 3),
        C::Rgb32F => (Samples::F32(dynimg.into_rgb32f().into_raw()), 3),
        C::Rgba32F => (Samples::F32(dynimg.into_rgba32f().into_raw()), 4),
        _ => (Samples::U8(dynimg.into_rgba8().into_raw()), 4),
    };
    Ok(FrameData::new([w, h], channels, samples))
}

/// A `File` wrapped so the wall-clock time spent inside its `read` / `seek`
/// calls accumulates into a shared counter. The `tiff` crate interleaves file
/// reads with decompression inside `read_image`, so the I/O layer is the only
/// place true file time can be told apart from CPU decode — [`SeqReader`]
/// reports it per decode via `take_io`, splitting the profiler's Decode stage
/// into **Read (file I/O)** and **Decode (CPU)**. Two `Instant::now` per
/// syscall is noise next to the syscall itself, so it's not debug-gated.
///
/// It can also **patch the header's first-IFD pointer** on the fly (`patch`):
/// how a [`SeqReader`] opens a `tiff::Decoder` whose image 0 is an arbitrary
/// page whose IFD offset is already known (the crate has no public way to seed
/// its offset cache), so a jump doesn't re-walk the chain.
struct TimedFile {
    /// The reader's one handle, shared with its `FastScan` and every decoder
    /// it re-bases to (a `try_clone` would cost a descriptor each).
    file: Arc<File>,
    io_nanos: Arc<AtomicU64>,
    /// `(byte offset, bytes)` overlaid on whatever the file holds there.
    patch: Option<(u64, Vec<u8>)>,
    /// The file cursor, tracked so `read` knows where the patch falls.
    pos: u64,
}

impl Read for TimedFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let t = std::time::Instant::now();
        let r = (&*self.file).read(buf);
        self.io_nanos
            .fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        let n = r?;
        let start = self.pos;
        self.pos += n as u64;
        if let Some((at, bytes)) = &self.patch {
            let lo = start.max(*at);
            let hi = self.pos.min(at + bytes.len() as u64);
            for x in lo..hi {
                buf[(x - start) as usize] = bytes[(x - at) as usize];
            }
        }
        Ok(n)
    }
}

impl Seek for TimedFile {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let t = std::time::Instant::now();
        let r = (&*self.file).seek(pos);
        self.io_nanos
            .fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.pos = r?;
        Ok(self.pos)
    }
}

/// IFD offsets of a file's pages (page index → byte offset), shared by every
/// [`SeqReader`] open on that file. The frontier-probe reader runs on its own
/// file handle (see `decoder.rs`), so the chain it walks would otherwise be
/// invisible to the decode reader, which would then re-walk it — one network
/// round trip per page — the first time playback or a seek goes far ahead.
#[derive(Default)]
pub struct PageTable(Mutex<HashMap<usize, u64>>);

impl PageTable {
    fn get(&self, page: usize) -> Option<u64> {
        self.0.lock().unwrap().get(&page).copied()
    }

    fn insert(&self, page: usize, ifd: u64) {
        self.0.lock().unwrap().insert(page, ifd);
    }

    fn remove(&self, page: usize) {
        self.0.lock().unwrap().remove(&page);
    }
}

/// How far past its own cached chain a reader walks rather than re-basing on a
/// [`PageTable`] hit: playback steps one page at a time, and a short walk keeps
/// the decoder's cache growing instead of rebuilding it every frame.
const WALK_RATHER_THAN_REBASE: usize = 16;

/// Where a TIFF header keeps its first-IFD pointer, and how it's encoded.
#[derive(Clone, Copy)]
struct HeaderLayout {
    little_endian: bool,
    big_tiff: bool,
}

impl HeaderLayout {
    fn read(mut file: &File) -> Result<Self> {
        let mut h = [0u8; 4];
        file.seek(SeekFrom::Start(0))?;
        file.read_exact(&mut h)?;
        let little_endian = match &h[..2] {
            b"II" => true,
            b"MM" => false,
            _ => return Err(anyhow!("not a TIFF header")),
        };
        let magic = if little_endian {
            u16::from_le_bytes([h[2], h[3]])
        } else {
            u16::from_be_bytes([h[2], h[3]])
        };
        let big_tiff = match magic {
            42 => false,
            43 => true,
            _ => return Err(anyhow!("not a TIFF header")),
        };
        Ok(Self {
            little_endian,
            big_tiff,
        })
    }

    /// The header bytes that make `ifd` the file's first IFD.
    fn patch(self, ifd: u64) -> Result<(u64, Vec<u8>)> {
        Ok(if self.big_tiff {
            let b = if self.little_endian {
                ifd.to_le_bytes()
            } else {
                ifd.to_be_bytes()
            };
            (8, b.to_vec())
        } else {
            let ifd = u32::try_from(ifd)?;
            let b = if self.little_endian {
                ifd.to_le_bytes()
            } else {
                ifd.to_be_bytes()
            };
            (4, b.to_vec())
        })
    }
}

/// A persistent TIFF reader for one sequence.
///
/// The `tiff` crate caches the byte offset of each IFD it has walked, but only
/// within a single `Decoder`. Keeping one `SeqReader` alive per sequence keeps
/// that cache warm, so seeking to page `k` doesn't re-walk the IFD chain from
/// the start (a sweep would be O(N²)).
///
/// Offsets any reader on the file learns go into a shared [`PageTable`]; a page
/// found there but outside this decoder's own cache is reached by **re-basing**
/// — a fresh `Decoder` whose image 0 is that page (header pointer patched, see
/// [`TimedFile`]) — instead of walking to it. Its page `k` is then `base + k`.
///
/// When the file has a **regular page stride** (uniform uncompressed pages —
/// see [`FastScan`](super::fastscan::FastScan)), decodes and probes first try
/// the predicted position (O(1), validated before trust) and only fall back to
/// the chain walk when the prediction doesn't hold — so a far seek, and the
/// lookahead right after a fast jump, don't pay O(N) either.
pub struct SeqReader {
    dec: Decoder<BufReader<TimedFile>>,
    /// The one handle every `Decoder` and the `FastScan` read through (no
    /// reopen per re-base): a reader costs one file descriptor.
    file: Arc<File>,
    /// The page `dec`'s image 0 is (0 unless re-based).
    base: usize,
    /// How many images, from `base`, `dec` is known to have cached.
    cached: usize,
    pages: Arc<PageTable>,
    /// Read on the first re-base (at open when the sequence has an origin).
    header: Option<HeaderLayout>,
    /// The header patch that makes the sequence's page 0 image 0 (`None` = the
    /// file's own first IFD), for every decoder that starts at page 0.
    start: Option<(u64, Vec<u8>)>,
    io_nanos: Arc<AtomicU64>,
    /// Measured stride layout, when the file has one. Owns its own file handle;
    /// its handful of tiny header reads aren't counted in `io_nanos` (noise).
    fast: Option<super::fastscan::FastScan>,
}

impl SeqReader {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_shared(path, Arc::default())
    }

    /// Open sharing `pages` with the file's other readers.
    pub fn open_shared(path: &Path, pages: Arc<PageTable>) -> Result<Self> {
        Self::open_entry(path, pages, TiffEntry::default())
    }

    /// [`Self::open_shared`] entering the file as `entry` says: page 0 is the
    /// IFD at `entry.origin` when given (every page number then counts from
    /// it, and pages before it are out of reach), and `entry.known` is seeded
    /// into `pages` so that page is reached by re-basing, not walking.
    pub fn open_entry(path: &Path, pages: Arc<PageTable>, entry: TiffEntry) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
        let file = Arc::new(file);
        let io_nanos = Arc::new(AtomicU64::new(0));
        let header = match entry.origin {
            Some(_) => Some(HeaderLayout::read(&file)?),
            None => None,
        };
        let start = match (entry.origin, header) {
            (Some(origin), Some(h)) => Some(h.patch(origin)?),
            _ => None,
        };
        let dec = Self::decoder(&file, &io_nanos, start.clone())?;
        if let Some((page, ifd)) = entry.known {
            pages.insert(page, ifd);
        }
        // Irregular / unsupported layouts simply don't get the fast path.
        let fast = super::fastscan::FastScan::open_on(path, Arc::clone(&file), entry.origin).ok();
        let mut reader = Self {
            dec,
            file,
            base: 0,
            cached: 1,
            pages,
            header,
            start,
            io_nanos,
            fast,
        };
        reader.record(0);
        Ok(reader)
    }

    fn decoder(
        file: &Arc<File>,
        io_nanos: &Arc<AtomicU64>,
        patch: Option<(u64, Vec<u8>)>,
    ) -> Result<Decoder<BufReader<TimedFile>>> {
        // The handle's cursor is shared; start from a known position.
        (&**file).seek(SeekFrom::Start(0))?;
        Ok(Decoder::new(BufReader::new(TimedFile {
            file: Arc::clone(file),
            io_nanos: Arc::clone(io_nanos),
            patch,
            pos: 0,
        }))?)
    }

    /// Publish the current image's IFD offset as page `page`.
    fn record(&mut self, page: usize) {
        if let Some(ptr) = self.dec.ifd_pointer() {
            self.pages.insert(page, ptr.0);
        }
    }

    /// Replace `dec` with one whose image 0 is page `page`, at IFD `ifd`.
    fn rebase(&mut self, page: usize, ifd: u64) -> Result<()> {
        let header = match self.header {
            Some(h) => h,
            None => *self.header.insert(HeaderLayout::read(&self.file)?),
        };
        self.dec = Self::decoder(&self.file, &self.io_nanos, Some(header.patch(ifd)?))?;
        self.base = page;
        self.cached = 1;
        Ok(())
    }

    /// Make page `idx` the decoder's current image: `Ok(false)` when it is past
    /// the last page.
    fn seek(&mut self, idx: usize) -> Result<bool> {
        let own_reach = self.base + self.cached + WALK_RATHER_THAN_REBASE;
        if idx < self.base || idx >= own_reach {
            if let Some(ifd) = self.pages.get(idx) {
                if self.rebase(idx, ifd).is_ok() {
                    return Ok(true);
                }
                // A bad offset (shouldn't happen: a reload drops the table)
                // — forget it and fall back to the walk.
                self.pages.remove(idx);
            }
        }
        if idx < self.base {
            // Behind a re-based decoder with no shortcut: start over at page 0.
            self.dec = Self::decoder(&self.file, &self.io_nanos, self.start.clone())?;
            self.base = 0;
            self.cached = 1;
        }
        let rel = idx - self.base;
        if self.dec.seek_to_image(rel).is_err() {
            return Ok(false);
        }
        self.cached = self.cached.max(rel + 1);
        self.record(idx);
        Ok(true)
    }

    /// Drain the accumulated file-I/O time (reads + seeks) since the last call.
    /// The decode worker takes it once per job, so each `Done` carries the I/O
    /// share of that decode for the profiler.
    pub fn take_io(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(self.io_nanos.swap(0, Ordering::Relaxed))
    }

    /// Decode page `idx` at native bit depth, or `Ok(None)` when `idx` is past
    /// the last page (how the caller learns the true length without counting
    /// ahead). A measured stride layout decodes the page at its predicted
    /// position first (validated, bit-exact by test); otherwise — or when the
    /// prediction doesn't hold — seeks via the chain (cheap once the offset is
    /// cached here or in the shared [`PageTable`]).
    pub fn decode(&mut self, idx: usize) -> Result<Option<FrameData>> {
        if let Some(fast) = &mut self.fast {
            if let Some(frame) = fast.read_page(idx) {
                return Ok(Some(frame));
            }
            // Prediction failed: past the end, or irregular after all. The
            // chain walk below is the ground truth either way.
        }
        if !self.seek(idx)? {
            return Ok(None);
        }
        decode_current(&mut self.dec).map(Some)
    }

    /// Metadata-only frontier probe: seek to page `idx` and confirm it exists by
    /// reading its IFD, **without** decoding pixels. `Ok(true)` the page is
    /// there, `Ok(false)` it is past the last page. A measured stride layout
    /// answers from the predicted position (O(1)); the fallback walks the IFD
    /// chain (cheap once offsets are cached) but never touches the strip data,
    /// so fast-forwarding a seek this way skips the per-page decompress.
    pub fn probe(&mut self, idx: usize) -> Result<bool> {
        if let Some(fast) = &mut self.fast {
            if fast.validate(idx) {
                return Ok(true);
            }
            // A failed validation isn't proof of absence — fall through.
        }
        self.seek(idx)
    }
}

fn decode_current<R: Read + Seek>(dec: &mut Decoder<R>) -> Result<FrameData> {
    let (w, h) = dec.dimensions()?;
    let (w, h) = (w as usize, h as usize);
    let color = dec.colortype()?;
    let channels = match color {
        ColorType::Gray(_) => 1,
        ColorType::RGB(_) => 3,
        ColorType::RGBA(_) => 4,
        other => {
            return Err(anyhow!(t!(
                "error.tiff_color_type",
                kind = format!("{other:?}")
            )
            .into_owned()))
        }
    };

    let samples = match dec.read_image()? {
        DecodingResult::U8(b) => Samples::U8(b),
        DecodingResult::U16(b) => Samples::U16(b),
        DecodingResult::F32(b) => Samples::F32(b),
        // Less common numeric layouts: keep them viewable by widening to f32.
        DecodingResult::F64(b) => Samples::F32(b.into_iter().map(|x| x as f32).collect()),
        DecodingResult::U32(b) => Samples::F32(b.into_iter().map(|x| x as f32).collect()),
        DecodingResult::I8(b) => Samples::F32(b.into_iter().map(|x| x as f32).collect()),
        DecodingResult::I16(b) => Samples::F32(b.into_iter().map(|x| x as f32).collect()),
        DecodingResult::I32(b) => Samples::F32(b.into_iter().map(|x| x as f32).collect()),
        other => {
            return Err(anyhow!(t!(
                "error.tiff_sample_format",
                kind = format!("{:?}", std::mem::discriminant(&other))
            )
            .into_owned()))
        }
    };

    // A 1-bit bilevel page comes back with its pixels packed 8-to-a-byte;
    // expand to one 0/1 byte per pixel so the rest of the pipeline is uniform.
    //
    // A boolean mask's "true" is the raw stored sample bit — what the array
    // author actually set (e.g. `numpy` `True` → 1) — not the pixel's black/
    // white *appearance*. Those differ when PhotometricInterpretation is
    // WhiteIsZero (the TIFF baseline default, and what `tifffile` writes for a
    // bool array): there the bit `1` means black, and the `tiff` decoder has
    // already normalised the buffer to intensity (0 = black), flipping the bit.
    // Undo that here so mask-true == the set bit regardless of photometric.
    let is_mask = matches!(color, ColorType::Gray(1));
    let samples = if is_mask {
        let white_is_zero = dec
            .find_tag(tiff::tags::Tag::PhotometricInterpretation)
            .ok()
            .flatten()
            .and_then(|v| v.into_u16().ok())
            == Some(0);
        match samples {
            Samples::U8(packed) => Samples::U8(mask_bits(&packed, w, h, white_is_zero)),
            other => other,
        }
    } else {
        samples
    };

    let expected = w * h * channels;
    let got = match &samples {
        Samples::U8(v) => v.len(),
        Samples::U16(v) => v.len(),
        Samples::F32(v) => v.len(),
    };
    if got < expected {
        return Err(anyhow!(t!(
            "error.short_tiff",
            got = got,
            expected = expected
        )
        .into_owned()));
    }

    if is_mask {
        Ok(FrameData::new_mask([w, h], channels, samples))
    } else {
        Ok(FrameData::new([w, h], channels, samples))
    }
}

/// Boolean-mask bits from a decoded 1-bit page: unpack the bilevel buffer, then
/// (when the source was WhiteIsZero, so the `tiff` decoder already inverted the
/// stored bits to intensity) flip them back so a set pixel reads as `1`. The
/// result is the array author's original truth value, not the black/white look.
pub(super) fn mask_bits(packed: &[u8], w: usize, h: usize, white_is_zero: bool) -> Vec<u8> {
    let mut bits = unpack_bilevel(packed, w, h);
    if white_is_zero {
        for b in &mut bits {
            *b ^= 1;
        }
    }
    bits
}

/// Expand a packed 1-bit bilevel buffer — MSB-first, each row padded to a byte
/// boundary (the TIFF layout) — into one `0`/`1` byte per pixel.
fn unpack_bilevel(packed: &[u8], w: usize, h: usize) -> Vec<u8> {
    let stride = w.div_ceil(8);
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let row = y * stride;
        for x in 0..w {
            let byte = packed.get(row + x / 8).copied().unwrap_or(0);
            out[y * w + x] = (byte >> (7 - (x % 8))) & 1;
        }
    }
    out
}

/// Bits per sample carried by a TIFF colour type.
fn color_bits(c: ColorType) -> u8 {
    match c {
        ColorType::Gray(b)
        | ColorType::RGB(b)
        | ColorType::RGBA(b)
        | ColorType::GrayA(b)
        | ColorType::CMYK(b)
        | ColorType::CMYKA(b)
        | ColorType::YCbCr(b)
        | ColorType::Lab(b)
        | ColorType::Palette(b) => b,
        ColorType::Multiband { bit_depth, .. } => bit_depth,
        // `ColorType` is #[non_exhaustive]; assume 8-bit for anything new.
        _ => 8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{
        fixture_dir, write_multipage_bigtiff_u16, write_multipage_tiff_u16,
        write_multipage_tiff_u16_lzw,
    };

    fn u16s(f: &FrameData) -> Vec<u16> {
        match &f.samples {
            Samples::U16(v) => v.clone(),
            _ => panic!("expected u16 samples"),
        }
    }

    /// One reader discovers the chain (the probe thread's), another decodes
    /// through the same `PageTable` (the decode worker's): the decoder jumps to
    /// far pages by re-basing on the shared offsets instead of walking, walks a
    /// short step forward, re-bases back behind itself, and every page is
    /// bit-exact with a plain chain-walking reader.
    fn shared_offsets_round_trip(path: &Path, pages: usize) {
        let table = Arc::new(PageTable::default());
        let mut prober = SeqReader::open_shared(path, Arc::clone(&table)).unwrap();
        prober.fast = None; // exercise the chain, not stride prediction
        for k in 0..pages {
            assert!(prober.probe(k).unwrap(), "page {k} exists");
        }
        assert!(!prober.probe(pages).unwrap(), "past the end");

        let mut plain = SeqReader::open(path).unwrap();
        plain.fast = None;
        let mut dec = SeqReader::open_shared(path, table).unwrap();
        dec.fast = None;

        let far = pages - 2;
        let got = dec.decode(far).unwrap().expect("far page");
        assert_eq!(dec.base, far, "a far page re-bases on the shared offset");
        assert_eq!(u16s(&got), u16s(&plain.decode(far).unwrap().unwrap()));

        let next = dec.decode(far + 1).unwrap().expect("next page");
        assert_eq!(dec.base, far, "one step forward walks, no re-base");
        assert_eq!(u16s(&next), u16s(&plain.decode(far + 1).unwrap().unwrap()));
        assert!(dec.decode(pages).unwrap().is_none(), "past the end");

        let back = dec.decode(3).unwrap().expect("earlier page");
        assert_eq!(dec.base, 3, "behind the base re-bases again");
        assert_eq!(u16s(&back), u16s(&plain.decode(3).unwrap().unwrap()));
    }

    /// Shared offsets round-trip on a compressed file and on a BigTIFF, whose
    /// re-base patches a 64-bit header.
    #[test]
    fn decode_reader_reuses_offsets_a_prober_found() {
        let dir = fixture_dir("shared_pages");
        let lzw = dir.join("lzw.tif");
        write_multipage_tiff_u16_lzw(&lzw, &[[8, 6]; 40]);
        shared_offsets_round_trip(&lzw, 40);
        let big = dir.join("big.tif");
        write_multipage_bigtiff_u16(&big, &[[9, 7]; 40]);
        shared_offsets_round_trip(&big, 40);
    }

    /// Without a shared offset, a page behind a re-based decoder is still
    /// reached (by starting over at page 0), not reported missing.
    #[test]
    fn behind_the_base_without_an_offset_restarts() {
        let dir = fixture_dir("shared_pages_restart");
        let path = dir.join("lzw.tif");
        write_multipage_tiff_u16_lzw(&path, &[[8, 6]; 30]);
        let mut dec = SeqReader::open(&path).unwrap();
        assert!(dec.decode(25).unwrap().is_some());
        dec.rebase(25, dec.pages.get(25).unwrap()).unwrap();
        dec.pages.0.lock().unwrap().clear();
        let mut plain = SeqReader::open(&path).unwrap();
        let got = dec.decode(10).unwrap().expect("page 10");
        assert_eq!(dec.base, 0);
        assert_eq!(u16s(&got), u16s(&plain.decode(10).unwrap().unwrap()));
    }

    /// Every page's IFD offset, found by a plain chain walk.
    fn ifd_offsets(path: &Path, pages: usize) -> Vec<u64> {
        let table = Arc::new(PageTable::default());
        let mut r = SeqReader::open_shared(path, Arc::clone(&table)).unwrap();
        r.fast = None;
        (0..pages)
            .map(|k| {
                assert!(r.probe(k).unwrap());
                table.get(k).unwrap()
            })
            .collect()
    }

    /// `FILE@OFFSET`: the page at the offset is frame 0, the sequence runs on
    /// to the file's end (and no further), and going back behind a re-base
    /// restarts at the origin — never at the file's own first page.
    fn origin_round_trip(path: &Path, pages: usize, fast: bool) {
        let offs = ifd_offsets(path, pages);
        let k = 7;
        let entry = TiffEntry {
            origin: Some(offs[k]),
            known: None,
        };
        let mut plain = SeqReader::open(path).unwrap();
        let mut dec = SeqReader::open_entry(path, Arc::default(), entry).unwrap();
        if !fast {
            dec.fast = None;
        }
        for i in [0, 1, 5, pages - k - 1, 2, 0] {
            let got = dec.decode(i).unwrap().expect("page from the origin");
            let want = plain.decode(k + i).unwrap().unwrap();
            assert_eq!(u16s(&got), u16s(&want), "frame {i} = file page {}", k + i);
        }
        assert!(dec.decode(pages - k).unwrap().is_none(), "past the end");
        assert!(!dec.probe(pages - k).unwrap(), "probe past the end");
        assert!(dec.probe(pages - k - 1).unwrap());
    }

    #[test]
    fn origin_entry_reads_from_the_offset_on() {
        let dir = fixture_dir("entry_origin");
        let lzw = dir.join("lzw.tif");
        write_multipage_tiff_u16_lzw(&lzw, &[[8, 6]; 20]);
        origin_round_trip(&lzw, 20, false);
        let big = dir.join("big.tif");
        write_multipage_bigtiff_u16(&big, &[[9, 7]; 20]);
        origin_round_trip(&big, 20, false);
        // Uncompressed: stride prediction is measured from the origin too.
        let raw = dir.join("raw.tif");
        write_multipage_tiff_u16(&raw, &[[8, 6]; 20]);
        origin_round_trip(&raw, 20, true);
    }

    /// `FILE,PAGE@OFFSET`: the known page is reached by re-basing on the seeded
    /// offset, with no walk through the pages before it.
    #[test]
    fn known_entry_seeds_the_page_table() {
        let dir = fixture_dir("entry_known");
        let path = dir.join("lzw.tif");
        write_multipage_tiff_u16_lzw(&path, &[[8, 6]; 30]);
        let offs = ifd_offsets(&path, 30);
        let entry = TiffEntry {
            origin: None,
            known: Some((25, offs[25])),
        };
        let mut dec = SeqReader::open_entry(&path, Arc::default(), entry).unwrap();
        let got = dec.decode(25).unwrap().unwrap();
        assert_eq!(dec.base, 25, "re-based on the seeded offset");
        let mut plain = SeqReader::open(&path).unwrap();
        assert_eq!(u16s(&got), u16s(&plain.decode(25).unwrap().unwrap()));
        // Before it is still the file's own numbering.
        assert_eq!(
            u16s(&dec.decode(3).unwrap().unwrap()),
            u16s(&plain.decode(3).unwrap().unwrap())
        );
    }

    #[test]
    fn load_entry_lands_on_the_page_or_refuses_the_offset() {
        let dir = fixture_dir("entry_load");
        let path = dir.join("lzw.tif");
        write_multipage_tiff_u16_lzw(&path, &[[8, 6]; 12]);
        let offs = ifd_offsets(&path, 12);
        let mut plain = SeqReader::open(&path).unwrap();

        let known = TiffEntry {
            origin: None,
            known: Some((9, offs[9])),
        };
        let m = load_entry(&path, known).unwrap();
        assert_eq!(
            m.frame_count(),
            10,
            "known length runs through the landed page"
        );
        let f = m.resident(9).expect("landing page resident");
        assert_eq!(u16s(&f), u16s(&plain.decode(9).unwrap().unwrap()));
        assert!(m.resident(0).is_none(), "nothing before it was read");

        let origin = TiffEntry {
            origin: Some(offs[4]),
            known: None,
        };
        let m = load_entry(&path, origin).unwrap();
        assert_eq!(m.frame_count(), 1);
        assert!(m.name().ends_with(&format!("@{}", offs[4])));
        let f = m.resident(0).expect("origin page resident as frame 0");
        assert_eq!(u16s(&f), u16s(&plain.decode(4).unwrap().unwrap()));

        // An offset that isn't a page header is refused, never guessed at.
        for bad in [offs[4] + 1, 3, u64::MAX / 2] {
            let e = TiffEntry {
                origin: Some(bad),
                known: None,
            };
            assert!(load_entry(&path, e).is_err(), "offset {bad}");
        }
    }
}
