//! Fast jump: predict a page's byte position in a **regularly laid out**
//! multi-page TIFF instead of walking the IFD chain to it.
//!
//! A TIFF page is an IFD (tag list) plus strip data at arbitrary offsets, so in
//! general reaching page N means following N next-IFD pointers — O(N), the cost
//! `pending_seek` rides out one probe at a time (§4). But the scientific writers
//! this tool mostly reads (`tifffile`, ImageJ) emit **uniform, uncompressed**
//! pages back to back, so every page sits at a fixed byte stride. [`FastScan`]
//! measures that stride from the first two IFDs, predicts page N's position as
//! `ifd0 + N × stride`, and **validates before trusting**: the predicted IFD
//! must match the first page's shape tag for tag, its strip data must sit at
//! the same stride, and its predecessor's next-IFD pointer must land on it. A
//! prediction that fails any check is discarded (never a wrong frame — the
//! caller falls back to the ordinary chain walk or cancels), so this is purely
//! an opportunistic O(1) shortcut. Both classic TIFF and **BigTIFF** (64-bit
//! offsets, wider IFDs — the ≥4 GiB case where the shortcut matters most) are
//! handled; the width-dependent reads branch on `FastScan::big`.
//!
//! Used three ways: [`SeqReader`](super::SeqReader) consults a measured layout
//! to make far probes/decodes O(1); a sequence's whole length is discovered on
//! open by [`scan_offset_counts`] (binary-searching each file's page count, run
//! off the UI thread) + [`apply_offset_counts`]; and the frame readout calls
//! [`fast_jump`] to validate + decode an arbitrary typed index directly (falling
//! back to riding the frontier when the prediction can't be made).
//! [`availability`] rides the *Load offsets* hover text.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::source::Media;
use super::{FrameData, Samples};

// TIFF tag ids (classic, baseline).
const T_WIDTH: u16 = 256;
const T_HEIGHT: u16 = 257;
const T_BITS: u16 = 258;
const T_COMPRESSION: u16 = 259;
const T_PHOTOMETRIC: u16 = 262;
const T_STRIP_OFFSETS: u16 = 273;
const T_SPP: u16 = 277;
const T_STRIP_COUNTS: u16 = 279;
const T_PLANAR: u16 = 284;
const T_PREDICTOR: u16 = 317;
const T_TILE_WIDTH: u16 = 322;
const T_SAMPLE_FORMAT: u16 = 339;

/// The fields of one IFD that determine whether a page matches the measured
/// template (and how to read its pixels). Unknown tags are ignored — they don't
/// affect where the strip data lives, which is all prediction relies on.
#[derive(Clone, PartialEq)]
struct PageIfd {
    entries: u64,
    width: u32,
    height: u32,
    /// Bits per sample, one per channel (all required equal).
    bits: Vec<u16>,
    spp: u16,
    compression: u16,
    photometric: u16,
    /// 1 = unsigned int (the default), 3 = IEEE float.
    sample_format: u16,
    planar: u16,
    predictor: u16,
    tiled: bool,
    strip_offsets: Vec<u64>,
    strip_counts: Vec<u64>,
    next: u64,
}

/// Ceiling on how many IFDs [`offset_jump`] will walk to (re)build an anchor, so
/// a pathological file can't stall the UI thread — past it the caller falls back
/// to riding the frontier. Each step is a couple of small header reads, so even
/// the ceiling is a fraction of a second on a warm file.
const MAX_ANCHOR_WALK: usize = 100_000;

/// Where one page of a multi-page TIFF sits, remembered so a **reload** can jump
/// straight back to the frame the user was on instead of rediscovering the pages
/// before it. Unlike stride prediction ([`FastScan`]) this needs no regular
/// layout — it pins one page rather than deriving all of them.
///
/// The pin is only reused when the reloaded file still matches it: same overall
/// file shape (length and first-IFD offset), a **byte-identical** page header
/// still at `offset` (so the same dimensions, format *and* strip positions), and
/// the page chain still entering it through the same predecessor. That is
/// precisely the auto-reload case this exists for — a tool overwriting a file in
/// place with the same layout (`tifffile.memmap`) — and anything structurally
/// different (a page spliced in, a re-encode, a different file) fails one of the
/// checks and falls back to the ordinary discovery, so the index can't drift onto
/// a wrong frame.
#[derive(Clone)]
pub struct PageAnchor {
    /// The file it pins a page of. A concatenation anchors a page of *one* of its
    /// files, so an anchor is only ever reused against the file it was taken from.
    path: PathBuf,
    /// The page this pins — the frame index for a lone TIFF, the page within its
    /// own file for a concatenation. An anchor is only reused for the same page.
    idx: usize,
    /// Byte offset of the page's IFD.
    offset: u64,
    /// The predecessor page's IFD offset (`None` for page 0), so the chain can be
    /// checked to still reach `offset`.
    prev: Option<u64>,
    /// The page header as it was, compared in full on re-validation.
    ifd: PageIfd,
    /// The file's shape when the anchor was taken.
    ifd0: u64,
    file_len: u64,
}

impl PageAnchor {
    /// Whether this anchor is the one for page `idx` of `path`. Both halves
    /// matter: a concatenation's anchor pins a page of one particular file, and
    /// reusing it against another file (or another page) would validate a byte
    /// offset that means something else there.
    fn pins(&self, path: &Path, idx: usize) -> bool {
        self.idx == idx && self.path == path
    }
}

/// A measured regular layout plus its own file handle: page N's IFD is
/// predicted at `ifd0 + N × stride` and validated against `template` before
/// anything is trusted. Built by [`FastScan::open`]; the `Err(reason)` strings
/// are user-facing (they ride the *Load offsets* hover text).
pub struct FastScan {
    file: Arc<File>,
    /// The file this reads, carried so an anchor records which file it pins.
    path: PathBuf,
    file_len: u64,
    big_endian: bool,
    /// BigTIFF (magic 43): 64-bit offsets, an 8-byte IFD entry count, 20-byte
    /// entries and an 8-byte value/offset field — otherwise identical to classic
    /// TIFF (magic 42). All the width-dependent reads branch on this.
    big: bool,
    ifd0: u64,
    stride: u64,
    template: PageIfd,
}

impl FastScan {
    /// Width of the IFD entry-count field at the start of an IFD (u16 classic,
    /// u64 BigTIFF).
    fn count_width(&self) -> u64 {
        if self.big {
            8
        } else {
            2
        }
    }

    /// Width of an entry's *value count* field and its value/offset field, both
    /// this wide (u32 classic, u64 BigTIFF). An entry is thus `4 + 2·field_width`
    /// bytes (12 classic, 20 BigTIFF), with the value/offset at `4 + field_width`.
    fn field_width(&self) -> usize {
        if self.big {
            8
        } else {
            4
        }
    }

    /// Read a field/offset-sized integer: u32 (classic) or u64 (BigTIFF).
    fn read_field(&self, b: &[u8]) -> u64 {
        if self.big {
            get_u64(b, self.big_endian)
        } else {
            get_u32(b, self.big_endian) as u64
        }
    }

    /// Read the IFD entry count: u16 (classic) or u64 (BigTIFF).
    fn read_count(&self, b: &[u8]) -> u64 {
        if self.big {
            get_u64(b, self.big_endian)
        } else {
            get_u16(b, self.big_endian) as u64
        }
    }
}

impl FastScan {
    /// Open `path` (classic TIFF or BigTIFF) and measure its page stride from the
    /// first two IFDs, rejecting (with a human-readable reason) any file whose
    /// page positions can't be predicted: compression, tiling, planar layout,
    /// pages differing in shape, an irregular stride, or sample layouts the raw
    /// reader can't reproduce bit-exactly.
    pub fn open(path: &Path) -> Result<FastScan, String> {
        FastScan::open_from(path, None)
    }

    /// [`Self::open`] for a sequence that starts at IFD `origin` instead of the
    /// header's first IFD (an `@OFFSET` token, §4): page 0 is the page at
    /// `origin` and everything — stride, prediction, counting, walking — is
    /// measured from there. `None` = the file's own first IFD.
    pub fn open_from(path: &Path, origin: Option<u64>) -> Result<FastScan, String> {
        let file = File::open(path).map_err(|e| format!("can't open the file: {e}"))?;
        FastScan::measure(FastScan::header_of(path, Arc::new(file), origin)?)
    }

    /// [`Self::open_from`] reading through `file`, a handle already open on the
    /// TIFF — a [`SeqReader`](super::SeqReader)'s, so the two share one file
    /// descriptor (positional reads touch no cursor).
    pub(super) fn open_on(
        path: &Path,
        file: Arc<File>,
        origin: Option<u64>,
    ) -> Result<FastScan, String> {
        FastScan::measure(FastScan::header_of(path, file, origin)?)
    }

    /// Measure the stride of a scan whose header is read.
    fn measure(mut scan: FastScan) -> Result<FastScan, String> {
        let ifd0 = scan.ifd0;
        let p0 = scan.read_ifd(ifd0).ok_or("unreadable first page header")?;

        // Everything prediction (and the raw strip reader) depends on.
        raw_decodable(&p0)?;

        if p0.next == 0 {
            return Err("single-page TIFF (no stride to measure)".into());
        }
        let p1 = scan
            .read_ifd(p0.next)
            .ok_or("unreadable second page header")?;
        if !p1.same_shape(&p0) {
            return Err("the first two pages differ in size or format".into());
        }
        if p0.next <= ifd0 {
            return Err("pages aren't laid out forward in the file".into());
        }
        let stride = p0.next - ifd0;
        // The data must ride the same stride as the IFDs, and page 2 (if any)
        // must continue it — one irregular writer quirk and prediction is off.
        if !offsets_at_stride(&p1.strip_offsets, &p0.strip_offsets, stride)
            || (p1.next != 0 && p1.next != ifd0 + 2 * stride)
        {
            return Err("irregular page placement (positions can't be predicted)".into());
        }

        scan.stride = stride;
        scan.template = p0;
        Ok(scan)
    }

    /// Parse just the TIFF header (byte order, classic vs BigTIFF, first-IFD
    /// offset) — everything needed to read IFDs, with **no** layout requirement.
    /// `stride`/`template` are left unset: only the stride-prediction methods
    /// (`predicted`/`validate`/`read_page`/`page_count`) need them, and the
    /// offset-anchored path (`offset_jump`) works without either.
    fn open_header(path: &Path) -> Result<FastScan, String> {
        FastScan::open_header_from(path, None)
    }

    /// [`Self::open_header`] with page 0 at IFD `origin` when given (see
    /// [`Self::open_from`]).
    fn open_header_from(path: &Path, origin: Option<u64>) -> Result<FastScan, String> {
        let file = File::open(path).map_err(|e| format!("can't open the file: {e}"))?;
        FastScan::header_of(path, Arc::new(file), origin)
    }

    fn header_of(path: &Path, file: Arc<File>, origin: Option<u64>) -> Result<FastScan, String> {
        let file_len = file
            .metadata()
            .map_err(|e| format!("can't stat the file: {e}"))?
            .len();

        // 16 bytes covers both header shapes (any real TIFF is far larger).
        let mut header = [0u8; 16];
        read_at(&file, 0, &mut header).ok_or("not a readable TIFF")?;
        let big_endian = match &header[..2] {
            b"II" => false,
            b"MM" => true,
            _ => return Err("not a TIFF file".into()),
        };
        // Classic TIFF (magic 42): 8-byte header, 32-bit first-IFD offset.
        // BigTIFF (magic 43): a 16-byte header carrying the offset bytesize
        // (must be 8) + a zero word, then the 64-bit first-IFD offset.
        let (big, ifd0) = match get_u16(&header[2..4], big_endian) {
            42 => (false, get_u32(&header[4..8], big_endian) as u64),
            43 => {
                if get_u16(&header[4..6], big_endian) != 8
                    || get_u16(&header[6..8], big_endian) != 0
                {
                    return Err("malformed BigTIFF header".into());
                }
                (true, get_u64(&header[8..16], big_endian))
            }
            _ => return Err("not a TIFF file".into()),
        };

        Ok(FastScan {
            file,
            path: path.to_path_buf(),
            file_len,
            big_endian,
            big,
            ifd0: origin.unwrap_or(ifd0),
            stride: 0,                    // measured by `open`
            template: PageIfd::default(), // replaced by `open`
        })
    }

    /// Predicted byte offset of page `idx`'s IFD.
    fn predicted(&self, idx: usize) -> u64 {
        self.ifd0 + idx as u64 * self.stride
    }

    /// Whether a page exists at its predicted position: its IFD must match the
    /// template tag for tag, its strip data must sit at the predicted stride,
    /// its next-IFD pointer must continue the stride (or end the file), and its
    /// predecessor's next-IFD pointer must land on it (so the real page chain
    /// enters the predicted position — a truncated or spliced file fails here).
    /// `false` covers both "past the end" and "irregular"; the caller decides
    /// whether to fall back to the chain walk or cancel.
    pub fn validate(&mut self, idx: usize) -> bool {
        if idx == 0 {
            return true; // the template itself
        }
        let off = self.predicted(idx);
        let Some(p) = self.read_ifd(off) else {
            return false;
        };
        let shift = idx as u64 * self.stride;
        if !p.same_shape(&self.template)
            || !offsets_at_stride(&p.strip_offsets, &self.template.strip_offsets, shift)
            || (p.next != 0 && p.next != off + self.stride)
        {
            return false;
        }
        self.next_of(off - self.stride) == Some(off)
    }

    /// Validate page `idx` and decode it from its raw strips — bit-exact with
    /// the `tiff`-crate decode for the layouts `open` admits (uncompressed
    /// BlackIsZero / RGB chunky data, where the strip bytes *are* the samples,
    /// modulo byte order). `None` when the prediction doesn't validate.
    pub fn read_page(&mut self, idx: usize) -> Option<FrameData> {
        if !self.validate(idx) {
            return None;
        }
        // The template's strip positions, shifted by the page's stride offset.
        let t = self.template.clone();
        let shift = idx as u64 * self.stride;
        let offsets: Vec<u64> = t.strip_offsets.iter().map(|o| o + shift).collect();
        self.decode_strips(&t, &offsets)
    }

    /// Decode the page described by `p` from its **own** strip positions — the
    /// offset-anchored counterpart of `read_page` (which shifts the template's).
    /// `None` when the raw reader can't reproduce this page bit-exactly (it is
    /// compressed, tiled, planar…): the page's *position* is still known, so the
    /// caller lands the frame anyway and leaves the pixels to the ordinary
    /// codec-aware decoder rather than reading strip bytes that aren't samples.
    fn decode_ifd(&mut self, p: &PageIfd) -> Option<FrameData> {
        raw_decodable(p).ok()?;
        let offsets = p.strip_offsets.clone();
        self.decode_strips(p, &offsets)
    }

    /// Read `p`'s strips from `offsets` (same order/lengths as `p.strip_counts`)
    /// and build the frame — bit-exact with the `tiff`-crate decode for the
    /// layouts `raw_decodable` admits (uncompressed BlackIsZero / RGB chunky
    /// data, where the strip bytes *are* the samples, modulo byte order).
    fn decode_strips(&mut self, p: &PageIfd, offsets: &[u64]) -> Option<FrameData> {
        let total: u64 = p.strip_counts.iter().sum();
        let mut raw = vec![0u8; total as usize];

        // Strips are fetched in **runs**: a maximal group already contiguous in
        // the file is read with one call instead of one per strip. `raw` is
        // filled in strip order, so a contiguous source run lands in a
        // contiguous destination slice — the same bytes, no extra copy, just far
        // fewer reads. Writers lay strips down back to back, so in practice a
        // whole page is one run: a 4096² u16 page goes from ~68 reads to 1.
        //
        // This is for the network mount (§15). Each read there is a round trip,
        // and the kernel can only keep readahead RPCs in flight *within* one
        // request — 68 small blocking reads give it one read's worth of work at
        // a time. Contiguous runs only: bridging a gap would mean fetching bytes
        // we then discard, and the mount is shared, so that spends someone
        // else's bandwidth to save our round trip.
        let strips = offsets.len().min(p.strip_counts.len());
        let mut at = 0usize; // write cursor into `raw`
        let mut run_start = 0usize; // where the run being accumulated began
        let mut run_off = 0u64; // its offset in the file
        for i in 0..strips {
            let (off, n) = (offsets[i], p.strip_counts[i]);
            if at == run_start {
                run_off = off; // first strip of a fresh run
            }
            at += n as usize;
            // Flush unless the next strip starts exactly where this one ends.
            if i + 1 == strips || off + n != offsets[i + 1] {
                read_at(&self.file, run_off, &mut raw[run_start..at])?;
                run_start = at;
            }
        }

        let be = self.big_endian;
        let samples = match (*p.bits.first()?, p.sample_format) {
            (8, _) => Samples::U8(raw),
            (16, _) => Samples::U16(
                raw.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| get_u16(c, be))
                    .collect(),
            ),
            (32, 3) => Samples::F32(
                raw.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| f32::from_bits(get_u32(c, be)))
                    .collect(),
            ),
            // 32-bit uint: widen to f32, matching `decode_current`'s fallback.
            (32, _) => Samples::F32(
                raw.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| get_u32(c, be) as f32)
                    .collect(),
            ),
            _ => return None, // `raw_decodable` admits no other layout
        };
        Some(FrameData::new(
            [p.width as usize, p.height as usize],
            p.spp as usize,
            samples,
        ))
    }

    /// Exact page count, found by binary-searching the largest index that
    /// validates (≈20 header reads instead of walking every IFD). The last
    /// page's next-IFD pointer must be 0 — a nonzero one means the chain
    /// continues off-stride, so the count can't be trusted.
    pub fn page_count(&mut self) -> Result<usize, String> {
        // Pages 0 and 1 are known valid (measured); anything whose IFD would
        // start past EOF can't be.
        let mut lo = 1usize;
        let mut hi = ((self.file_len.saturating_sub(self.ifd0)) / self.stride + 2) as usize;
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            if self.validate(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        if self.next_of(self.predicted(lo)) != Some(0) {
            return Err("irregular sequence tail (page count can't be trusted)".into());
        }
        Ok(lo + 1)
    }

    /// Count the file's pages by walking the IFD chain — the layout-free
    /// counterpart of [`Self::page_count`]'s binary search, for the files whose
    /// page positions can't be predicted (compressed, tiled, mixed-shape). O(pages)
    /// *tiny header reads*, no strip data and no decode, so it works on any TIFF
    /// the header parser can read whatever its pixels are encoded with.
    fn count_pages_by_walk(&mut self) -> Result<usize, String> {
        let mut off = self.ifd0;
        let mut pages = 0usize;
        while off != 0 {
            let p = self.read_ifd(off).ok_or("unreadable page header")?;
            pages += 1;
            if pages > MAX_ANCHOR_WALK {
                return Err("too many pages to walk the file's length".into());
            }
            off = p.next;
        }
        Ok(pages)
    }

    /// Walk the IFD chain to page `idx` and pin where it lives, so a later
    /// reload can go straight back to it. O(idx) *tiny header reads* — no strip
    /// data, no decode — which is what makes it worth doing synchronously where
    /// riding the frontier one probe per update would take `idx` frames.
    ///
    /// Pinning a page is **not** the same as being able to read its pixels here:
    /// the walk only follows headers, so it succeeds on a compressed or tiled
    /// page too. Whether the raw reader can decode it is [`Self::decode_ifd`]'s
    /// question, asked separately — a page that lands but can't be raw-decoded
    /// still fixes the frame's *position*, which is what lets the sequence be
    /// seeked there and the ordinary (codec-aware) decoder fetch it.
    fn walk_to(&mut self, idx: usize) -> Result<PageAnchor, String> {
        if idx > MAX_ANCHOR_WALK {
            return Err("too many pages to walk to the frame".into());
        }
        let mut off = self.ifd0;
        let mut prev = None;
        let mut p = self.read_ifd(off).ok_or("unreadable first page header")?;
        for _ in 0..idx {
            if p.next == 0 {
                return Err("the frame is past the end of the file".into());
            }
            prev = Some(off);
            off = p.next;
            p = self.read_ifd(off).ok_or("unreadable page header")?;
        }
        Ok(PageAnchor {
            path: self.path.clone(),
            idx,
            offset: off,
            prev,
            ifd: p,
            ifd0: self.ifd0,
            file_len: self.file_len,
        })
    }

    /// Pin page `idx` of this file: `last` when it is for that page and still
    /// validates against the file as it is now (two header reads — the in-place
    /// overwrite case), else a fresh walk of the chain to it.
    fn anchor(&mut self, idx: usize, last: Option<&PageAnchor>) -> Result<PageAnchor, String> {
        match last.filter(|a| a.pins(&self.path, idx)) {
            Some(a) if self.still_anchored(a) => Ok(a.clone()),
            _ => self.walk_to(idx),
        }
    }

    /// Whether `a` still describes the same page of this (re-opened, possibly
    /// rewritten) file — see [`PageAnchor`] for what that guarantee rests on.
    fn still_anchored(&mut self, a: &PageAnchor) -> bool {
        if self.ifd0 != a.ifd0 || self.file_len != a.file_len {
            return false; // the file's overall shape changed: indices may have moved
        }
        if self.read_ifd(a.offset).as_ref() != Some(&a.ifd) {
            return false; // no identical page header where it used to be
        }
        match a.prev {
            // The real page chain must still enter this position, so a page
            // spliced in or out ahead of it is caught.
            Some(prev) => self.read_ifd(prev).map(|p| p.next) == Some(a.offset),
            None => a.offset == self.ifd0,
        }
    }

    /// The next-IFD pointer of the IFD at `off` (with an entry-count sanity
    /// check against the template). `None` when unreadable.
    fn next_of(&mut self, off: u64) -> Option<u64> {
        let (cw, fw) = (self.count_width(), self.field_width());
        let es = 4 + 2 * fw; // entry size
        let mut cb = [0u8; 8];
        read_at(&self.file, off, &mut cb[..cw as usize])?;
        let n = self.read_count(&cb);
        if n != self.template.entries {
            return None;
        }
        let mut next = [0u8; 8];
        read_at(&self.file, off + cw + n * es as u64, &mut next[..fw])?;
        Some(self.read_field(&next))
    }

    /// Whether `off` holds a plausible page header: in the file, a sane entry
    /// count, entries and next-IFD pointer inside the file, a next pointer that
    /// is 0 or inside the file, and a nonzero width and height. Looser than
    /// [`Self::read_ifd`] (which needs strips): a tiled or compressed page
    /// passes. Used to check an offset given from outside (`check_ifd`).
    fn plausible_ifd(&mut self, off: u64) -> bool {
        let (cw, fw) = (self.count_width(), self.field_width());
        let es = 4 + 2 * fw as u64;
        if off < 8 || off + cw > self.file_len {
            return false;
        }
        let mut cb = [0u8; 8];
        if read_at(&self.file, off, &mut cb[..cw as usize]).is_none() {
            return false;
        }
        let n = self.read_count(&cb);
        if n == 0 || n > 4096 || off + cw + n * es + fw as u64 > self.file_len {
            return false;
        }
        let mut buf = vec![0u8; (n * es) as usize + fw];
        if read_at(&self.file, off + cw, &mut buf).is_none() {
            return false;
        }
        let next = self.read_field(&buf[(n * es) as usize..]);
        if next != 0 && (next < 8 || next >= self.file_len) {
            return false;
        }
        let (mut width, mut height) = (0, 0);
        for e in buf[..(n * es) as usize].chunks_exact(es as usize) {
            let be = self.big_endian;
            let (tag, ty) = (get_u16(&e[0..2], be), get_u16(&e[2..4], be));
            let count = self.read_field(&e[4..4 + fw]);
            match tag {
                T_WIDTH => width = self.value(ty, count, &e[4 + fw..]).unwrap_or(0),
                T_HEIGHT => height = self.value(ty, count, &e[4 + fw..]).unwrap_or(0),
                _ => {}
            }
        }
        width > 0 && height > 0
    }

    /// Parse the IFD at `off` into the fields prediction cares about. `None`
    /// when it can't be a plausible IFD (truncated, absurd entry count, or a
    /// required tag missing / of an unexpected type). Handles both classic and
    /// BigTIFF entry widths via `count_width`/`field_width`.
    fn read_ifd(&mut self, off: u64) -> Option<PageIfd> {
        let (cw, fw) = (self.count_width(), self.field_width());
        let es = 4 + 2 * fw; // entry size (12 classic, 20 BigTIFF)
        if off == 0 || off + cw > self.file_len {
            return None;
        }
        let mut cb = [0u8; 8];
        read_at(&self.file, off, &mut cb[..cw as usize])?;
        let n = self.read_count(&cb);
        if n == 0 || n > 4096 {
            return None;
        }
        let mut buf = vec![0u8; n as usize * es + fw]; // entries + next-IFD pointer
        read_at(&self.file, off + cw, &mut buf)?;

        let mut p = PageIfd {
            entries: n,
            ..PageIfd::default()
        };
        p.next = self.read_field(&buf[n as usize * es..]);
        for e in buf[..n as usize * es].chunks_exact(es) {
            let be = self.big_endian;
            let (tag, ty) = (get_u16(&e[0..2], be), get_u16(&e[2..4], be));
            let count = self.read_field(&e[4..4 + fw]);
            let val = &e[4 + fw..]; // the value/offset field
                                    // Only the tags prediction needs are parsed; a value too large for
                                    // scalar use below simply fails the read (`values` handles arrays).
            match tag {
                T_WIDTH => p.width = self.value(ty, count, val)? as u32,
                T_HEIGHT => p.height = self.value(ty, count, val)? as u32,
                T_BITS => {
                    p.bits = self
                        .values(ty, count, val)?
                        .into_iter()
                        .map(|v| v as u16)
                        .collect()
                }
                T_COMPRESSION => p.compression = self.value(ty, count, val)? as u16,
                T_PHOTOMETRIC => p.photometric = self.value(ty, count, val)? as u16,
                T_STRIP_OFFSETS => p.strip_offsets = self.values(ty, count, val)?,
                T_SPP => p.spp = self.value(ty, count, val)? as u16,
                T_STRIP_COUNTS => p.strip_counts = self.values(ty, count, val)?,
                T_PLANAR => p.planar = self.value(ty, count, val)? as u16,
                T_PREDICTOR => p.predictor = self.value(ty, count, val)? as u16,
                T_SAMPLE_FORMAT => {
                    p.sample_format = self.values(ty, count, val)?.first().copied()? as u16
                }
                T_TILE_WIDTH => p.tiled = true,
                _ => {}
            }
        }
        if p.width == 0 || p.height == 0 || p.bits.is_empty() || p.strip_offsets.is_empty() {
            return None;
        }
        if p.strip_offsets.len() != p.strip_counts.len() {
            return None;
        }
        Some(p)
    }

    /// A single scalar tag value.
    fn value(&mut self, ty: u16, count: u64, val: &[u8]) -> Option<u64> {
        if count != 1 {
            return None;
        }
        self.values(ty, count, val).map(|v| v[0])
    }

    /// A tag's values (SHORT / LONG / BigTIFF LONG8), inline in the value/offset
    /// field when they fit (≤ 4 bytes classic, ≤ 8 BigTIFF), else read from the
    /// offset it holds.
    fn values(&mut self, ty: u16, count: u64, val: &[u8]) -> Option<Vec<u64>> {
        let each = match ty {
            3 => 2,  // SHORT
            4 => 4,  // LONG
            16 => 8, // LONG8 (BigTIFF)
            _ => return None,
        };
        let total = each * count as usize;
        let inline;
        let bytes: &[u8] = if total <= self.field_width() {
            &val[..total]
        } else {
            let off = self.read_field(val);
            let mut buf = vec![0u8; total];
            read_at(&self.file, off, &mut buf)?;
            inline = buf;
            &inline
        };
        Some(
            bytes
                .chunks_exact(each)
                .map(|c| match each {
                    2 => get_u16(c, self.big_endian) as u64,
                    4 => get_u32(c, self.big_endian) as u64,
                    _ => get_u64(c, self.big_endian),
                })
                .collect(),
        )
    }
}

/// Whether a page's pixels can be read straight from its strips — the layout
/// requirements shared by stride prediction and the offset-anchored jump
/// (uncompressed, untiled, chunky, a bit depth/format `decode_strips` handles,
/// and strip bytes adding up to exactly the page's pixels). The `Err` strings
/// are user-facing (they ride the *Load offsets* hover text).
fn raw_decodable(p: &PageIfd) -> Result<(), String> {
    if p.tiled {
        return Err("pages are tiled".into());
    }
    if p.compression != 1 || p.predictor != 1 {
        return Err("pages are compressed (no fixed byte stride)".into());
    }
    if p.planar != 1 {
        return Err("pages use planar (non-interleaved) storage".into());
    }
    if !matches!(p.photometric, 1 | 2) {
        return Err("unsupported photometric interpretation".into());
    }
    if !matches!(p.spp, 1 | 3 | 4) {
        return Err("unsupported channel count".into());
    }
    let bits = p.bits.first().copied().unwrap_or(0);
    if p.bits.iter().any(|&b| b != bits) {
        return Err("channels differ in bit depth".into());
    }
    match (bits, p.sample_format) {
        (8 | 16, 1) | (32, 1) | (32, 3) => {}
        _ => return Err("unsupported bit depth or sample format".into()),
    }
    // Uncompressed strips must add up to exactly width × height × bytes; a
    // mismatch means padding or a layout the raw reader would misread.
    let expect = p.width as u64 * p.height as u64 * p.spp as u64 * (bits as u64 / 8);
    if p.strip_counts.iter().sum::<u64>() != expect {
        return Err("strip data doesn't match the page dimensions".into());
    }
    Ok(())
}

impl PageIfd {
    /// Whether another page has the same shape as this one — everything that
    /// must be equal between pages for stride prediction (positions may differ;
    /// those are checked against the stride separately).
    fn same_shape(&self, o: &PageIfd) -> bool {
        self.entries == o.entries
            && self.width == o.width
            && self.height == o.height
            && self.bits == o.bits
            && self.spp == o.spp
            && self.compression == o.compression
            && self.photometric == o.photometric
            && self.sample_format == o.sample_format
            && self.planar == o.planar
            && self.predictor == o.predictor
            && !self.tiled
            && !o.tiled
            && self.strip_counts == o.strip_counts
    }
}

impl Default for PageIfd {
    fn default() -> Self {
        PageIfd {
            entries: 0,
            width: 0,
            height: 0,
            bits: Vec::new(),
            spp: 1,
            compression: 1,
            photometric: 1,
            sample_format: 1,
            planar: 1,
            predictor: 1,
            tiled: false,
            strip_offsets: Vec::new(),
            strip_counts: Vec::new(),
            next: 0,
        }
    }
}

/// Every strip of a page must sit exactly `shift` bytes after the template's.
fn offsets_at_stride(offs: &[u64], base: &[u64], shift: u64) -> bool {
    offs.len() == base.len() && offs.iter().zip(base).all(|(o, b)| *o == b + shift)
}

/// Read exactly `buf.len()` bytes at absolute `off`. `None` on any short read
/// or I/O error — validation treats both as "not a valid page there".
///
/// A **positional** read: it carries the offset with the request instead of
/// seeking first, so it is one syscall rather than two and leaves no file
/// cursor. Taking `&File` (not `&mut File`) is the load-bearing part — it means
/// one handle can serve several readers at once, which is what lets the
/// per-file offset scans run in parallel (§4) without opening a handle each.
fn read_at(file: &File, off: u64, buf: &mut [u8]) -> Option<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buf, off).ok()
    }
    #[cfg(windows)]
    {
        // `seek_read` is positional but may return short, so loop to fill.
        use std::os::windows::fs::FileExt;
        let mut done = 0usize;
        while done < buf.len() {
            match file.seek_read(&mut buf[done..], off + done as u64) {
                Ok(0) => return None, // EOF before the buffer was filled
                Ok(n) => done += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
        Some(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = file;
        file.seek(SeekFrom::Start(off)).ok()?;
        file.read_exact(buf).ok()
    }
}

fn get_u16(b: &[u8], big_endian: bool) -> u16 {
    let b: [u8; 2] = b[..2].try_into().unwrap();
    if big_endian {
        u16::from_be_bytes(b)
    } else {
        u16::from_le_bytes(b)
    }
}

fn get_u32(b: &[u8], big_endian: bool) -> u32 {
    let b: [u8; 4] = b[..4].try_into().unwrap();
    if big_endian {
        u32::from_be_bytes(b)
    } else {
        u32::from_le_bytes(b)
    }
}

fn get_u64(b: &[u8], big_endian: bool) -> u64 {
    let b: [u8; 8] = b[..8].try_into().unwrap();
    if big_endian {
        u64::from_be_bytes(b)
    } else {
        u64::from_le_bytes(b)
    }
}

// ---- the Fast-jump feature entry points ------------------------------------

/// Check that byte `offset` of the TIFF at `path` holds a plausible page
/// header (IFD) before an offset given from outside — an `OFFSET` token on the
/// command line, typically from a database — is trusted as a page: inside the
/// file, a sane entry count, a next-IFD pointer inside the file, and a width
/// and height. Decoding the page (done by the caller at open) is the rest of
/// the check. `Err` is user-facing.
pub fn check_ifd(path: &Path, offset: u64) -> Result<(), String> {
    let mut scan = FastScan::open_header(path)?;
    if scan.plausible_ifd(offset) {
        Ok(())
    } else {
        Err("no plausible page header there".into())
    }
}

/// Whether a fast path (jump / offset discovery) can work on this media at all,
/// measured from its (first) file. `Err(reason)` is user-facing — it's shown in
/// the frame bar's **Load offsets** hover text, and gates whether the **Load
/// offsets fast** button appears. Cheap — a few small header reads — but file
/// I/O, so callers cache it per pane.
pub fn availability(media: &Media) -> Result<(), String> {
    match media {
        Media::TiffSeq(t) => FastScan::open_from(&t.path, t.entry.origin).map(drop),
        Media::ConcatSeq(c) => match c.files.first() {
            Some(f) => FastScan::open(f).map(drop),
            None => Err("empty sequence".into()),
        },
        Media::FileSeq(_) => {
            Err("a still run's length is already known — seek via the frame readout".into())
        }
        Media::Video(_) => Err("a video's length is already known — seek freely".into()),
        Media::Plugin(_) => Err("this format's length is already known — seek freely".into()),
        Media::Still(_) => Err("not a multi-page sequence".into()),
        Media::Computed(_) => Err("a computed sequence has no file to scan".into()),
    }
}

/// The file(s) an offset scan would measure — one path for a lone TIFF, every
/// file for a concatenation — or `None` for media with no lazily-discovered
/// length to complete (a still, or a numbered run whose length is already known).
/// A cheap variant match, no I/O, so the UI thread can decide whether to queue a
/// background scan without touching the disk.
pub fn offset_paths(media: &Media) -> Option<Vec<PathBuf>> {
    match media {
        // The background scan counts a file from its own first page, so a
        // sequence that starts mid-file (`@OFFSET`) is left to lazy discovery.
        Media::TiffSeq(t) if t.entry.origin.is_some() => None,
        Media::TiffSeq(t) => Some(vec![t.path.clone()]),
        Media::ConcatSeq(c) => Some(c.files.clone()),
        _ => None,
    }
}

/// Measure each file's exact page count by binary search (§4) — the I/O-bound
/// half of a fast offset discovery, split out so it can run **off the UI thread**
/// (`crate::offsets`), taking only paths (never the pane's `Media`).
///
/// The counts are those of the **leading files that measured**, stopping at the
/// first that didn't — so one unscannable file (a PNG among TIFFs, a compressed
/// page) costs lazy discovery only from that file on, rather than throwing away
/// the counts of every file before it. `Err` when not even the first file is
/// fast-scannable; the caller then leaves the sequence to discover its length
/// lazily.
pub fn scan_offset_counts(paths: &[PathBuf]) -> Result<Vec<usize>, String> {
    if paths.is_empty() {
        return Err("empty sequence".into());
    }
    let mut counts = Vec::with_capacity(paths.len());
    for r in scan_counts_batch(paths, Measure::Predict) {
        match r {
            Ok(n) => counts.push(n),
            Err(e) if counts.is_empty() => return Err(e),
            Err(_) => break,
        }
    }
    Ok(counts)
}

/// How many files a scan measures at once.
///
/// Unlike the frame path, this is **header** I/O: `page_count` binary-searches a
/// file's pages, so it is ~20 validations of a few hundred bytes each — latency,
/// not bandwidth. That distinction is what makes overlapping it safe on a
/// **shared** mount (§15): it costs the server a burst of cheap metadata ops
/// rather than a share of the link, so it can't crowd out other users the way
/// widening the frame reads would. Sequentially a long concatenation spent tens
/// of seconds with its timeline still undiscovered.
const SCAN_FANOUT: usize = 8;

/// How hard [`scan_counts_batch`] tries to count a file whose page positions
/// can't be predicted.
#[derive(Clone, Copy, PartialEq)]
enum Measure {
    /// Binary-search a regular layout, and give up on anything else. What the
    /// **background scan on open** does: an unscannable sequence is left to lazy
    /// discovery rather than spending a walk on a file the user may never seek in.
    Predict,
    /// Fall back to walking the IFD chain (headers only) when prediction is
    /// refused. What **reload** does: it is landing on a frame the user is
    /// already watching, and a walk of the files before it is far cheaper than
    /// the alternative of rediscovering them a probe per update.
    Walk,
}

/// Measure every file's page count, up to [`SCAN_FANOUT`] files at a time.
///
/// Results stay **per file and in order**: each worker writes only its own slice
/// of the output. Keeping the failures separate matters as much as the order —
/// a caller that only needs a prefix (`fast_jump`, which stops at the file
/// holding its target) must not be failed by some later file it never reaches.
fn scan_counts_batch(paths: &[PathBuf], how: Measure) -> Vec<Result<usize, String>> {
    let measure = |p: &PathBuf| match FastScan::open(p).and_then(|mut scan| scan.page_count()) {
        Ok(n) => Ok(n),
        Err(e) if how == Measure::Predict => Err(e),
        Err(_) => FastScan::open_header(p)?.count_pages_by_walk(),
    };

    let mut out: Vec<Result<usize, String>> =
        paths.iter().map(|_| Err("not measured".into())).collect();
    if paths.len() < 2 {
        for (slot, path) in out.iter_mut().zip(paths) {
            *slot = measure(path);
        }
        return out;
    }

    let chunk = paths.len().div_ceil(SCAN_FANOUT.min(paths.len()));
    std::thread::scope(|s| {
        for (slots, group) in out.chunks_mut(chunk).zip(paths.chunks(chunk)) {
            s.spawn(move || {
                for (slot, path) in slots.iter_mut().zip(group) {
                    *slot = measure(path);
                }
            });
        }
    });
    out
}

/// Apply page counts measured by [`scan_offset_counts`] to `media`: grow its
/// known length to the total and mark the end, so the whole timeline is instantly
/// seekable. The mutating half, run on the UI thread. A `ConcatSeq` verifies the
/// counts against whatever prefix ordinary discovery already built (`Err`,
/// nothing changed, on disagreement — see `set_full_layout`). Counts for only
/// its **leading** files extend the timeline through them and leave the rest to
/// ordinary discovery, from the first file that wasn't measured.
pub fn apply_offset_counts(media: &mut Media, counts: &[usize]) -> Result<(), String> {
    match media {
        Media::TiffSeq(t) => {
            let count = *counts
                .first()
                .ok_or("no page count measured for the sequence")?;
            t.frames.note_len_to(count);
            t.at_end = true;
            Ok(())
        }
        Media::ConcatSeq(c) if counts.len() >= c.files.len() => c.set_full_layout(counts),
        Media::ConcatSeq(c) => {
            // Through the last page of the last measured file that has one;
            // the frontier then probes on from there.
            let Some(last) = counts.iter().rposition(|&n| n > 0) else {
                return Ok(());
            };
            c.extend_known(&counts[..last], last, counts[last] - 1)
        }
        _ => Err("fast offset discovery only applies to multi-page TIFF sequences".into()),
    }
}

/// Jump straight to global frame `target`: validate + decode it at its
/// predicted position and grow the known length through it in one step, without
/// walking (or decoding) anything in between. On `Err` **nothing changes** —
/// the caller cancels the jump (no fallback discovery is started).
///
/// A `ConcatSeq` works too: each file before the target is opened and its exact
/// page count found by binary search (O(log pages) header reads per file), the
/// global map is extended through the target — verified against whatever prefix
/// ordinary discovery had already built — and the target page decodes from its
/// own file. Runs synchronously on the caller's thread: a handful of tiny reads
/// per file, not a decode sweep.
pub fn fast_jump(media: &mut Media, target: usize) -> Result<(), String> {
    match media {
        Media::TiffSeq(t) => {
            let mut scan = FastScan::open_from(&t.path, t.entry.origin)?;
            let frame = scan
                .read_page(target)
                .ok_or("no page at the predicted position (past the end, or irregular)")?;
            t.frames.note_len_to(target + 1);
            t.frames.insert(target, Arc::new(frame));
            Ok(())
        }
        Media::ConcatSeq(c) => {
            let files = c.files.clone();
            let mut counts = Vec::new();
            let mut before = 0usize; // frames in fully counted files
            let mut at = 0usize;
            while at < files.len() {
                // Measure a bounded batch at a time rather than the whole run:
                // every count up to the file holding `target` is needed, so only
                // the tail of the last batch can be surplus — and that surplus is
                // a few header reads, not pixels.
                let end = (at + SCAN_FANOUT).min(files.len());
                for (k, measured) in scan_counts_batch(&files[at..end], Measure::Predict)
                    .into_iter()
                    .enumerate()
                {
                    // `?` here only ever fires for a file at or before the
                    // target: a later one in the same batch is never inspected,
                    // so an unscannable tail can't cancel a jump that lands
                    // before it.
                    let n = measured?;
                    if before + n > target {
                        let i = at + k;
                        let page = target - before;
                        let frame = FastScan::open(&files[i])?
                            .read_page(page)
                            .ok_or("no page at the predicted position")?;
                        c.extend_known(&counts, i, page)?;
                        c.frames.insert(target, Arc::new(frame));
                        return Ok(());
                    }
                    counts.push(n);
                    before += n;
                }
                at = end;
            }
            Err("the target frame is past the end of the run".into())
        }
        _ => Err("fast jump only applies to multi-page TIFF sequences".into()),
    }
}

/// Jump straight to `page` of `file` within a concatenation, returning the
/// **global frame index** it landed on. The file-addressed sibling of
/// [`fast_jump`], for the reload of a folder / concatenated run: the user was
/// watching a page of a particular file, and after a reload that page may sit at
/// a different global index — files can have been added to or removed from the
/// folder, or an earlier file can have grown or shrunk (§9). Asking for the frame
/// by *file and page* lands on the frame they were actually watching; asking for
/// the old index would land wherever that index now falls.
///
/// Costs the same as `fast_jump`: each file **before** the named one is
/// page-counted by binary search (header reads, no pixels), the global map is
/// extended through the target — verified against whatever prefix ordinary
/// discovery already built — and only the target page is decoded. On `Err`
/// **nothing changes** and the caller falls back to the global index.
pub fn fast_jump_to_file(
    media: &mut Media,
    file: &Path,
    page: usize,
    last: Option<&PageAnchor>,
) -> Result<(usize, Option<PageAnchor>), String> {
    let Media::ConcatSeq(c) = media else {
        // A `FileSeq` needs no I/O to locate a file (`Media::locate_file`); the
        // single-file kinds have no file to name.
        return Err("a file-anchored jump only applies to a concatenated TIFF run".into());
    };
    let files = c.files.clone();
    let at = files
        .iter()
        .position(|p| p == file)
        .ok_or("the file is no longer part of the run")?;
    // Every file before it is needed (its pages are what `page` sits after on the
    // global timeline), so unlike `fast_jump` there is no surplus to bound: the
    // whole prefix is measured in one fanned-out batch. `Measure::Walk` because
    // this is the reload path — a file that can't be *predicted* is counted by
    // walking its headers rather than failing the jump, which is what keeps a
    // compressed run landing back on its file instead of on frame 0.
    let counts: Vec<usize> = scan_counts_batch(&files[..at], Measure::Walk)
        .into_iter()
        .collect::<Result<_, _>>()?;
    let target = counts.iter().sum::<usize>() + page;

    // The target page itself: predicted and read in one step when the file's
    // layout allows it, else pinned by its byte offset (re-validating the anchor
    // this pane left last time, so a file rewritten in place costs two header
    // reads). Decoding is best-effort either way — see `offset_jump`: what has to
    // hold is the frame's *position*, and a page the raw reader can't reproduce
    // is left for the ordinary decoder to fetch.
    let mut anchor = None;
    let frame = match FastScan::open(&files[at]).map(|mut s| s.read_page(page)) {
        Ok(Some(frame)) => Some(frame),
        _ => {
            let mut scan = FastScan::open_header(&files[at])?;
            let a = scan.anchor(page, last)?;
            let frame = scan.decode_ifd(&a.ifd);
            anchor = Some(a);
            frame
        }
    };

    c.extend_known(&counts, at, page)?;
    if let Some(frame) = frame {
        c.frames.insert(target, Arc::new(frame));
    }
    Ok((target, anchor))
}

/// Jump to frame `target` by **byte offset**: decode the page straight from
/// where it sits and grow the known length through it in one step, without
/// discovering (or decoding) anything before it. Returns the anchor to remember
/// for next time; on `Err` nothing changes and the caller falls back to ordinary
/// discovery.
///
/// This is the reload path's second string, after `fast_jump`: it needs no
/// regular layout, so it covers every file stride prediction rejects — the walk
/// only reads headers, so **compressed, tiled or mixed-shape** pages are found
/// just as well as uncompressed ones. `last` is the anchor from the previous
/// time this pane landed on this frame: when it still validates against the
/// reloaded file (the in-place overwrite case) the jump costs **two header
/// reads**; otherwise the chain is walked once to rebuild it, which still beats
/// riding the frontier one probe per update — and makes the *next* reload O(1).
///
/// **Landing the frame and decoding it are separate.** What the jump must
/// establish is the frame's *position*: the known length grows through `target`,
/// so the sequence can be seeked there at once. Its pixels are read here only
/// when the raw reader can reproduce them bit-exactly; for anything else (an LZW
/// page, say) the slot is simply left non-resident and the ordinary codec-aware
/// decoder fills it on the next stage, exactly as it does for any frame that was
/// evicted. Being unable to *decode* a page is therefore no reason to fall back
/// to rediscovering the pages before it, which is what it used to cost.
pub fn offset_jump(
    media: &mut Media,
    target: usize,
    last: Option<&PageAnchor>,
) -> Result<PageAnchor, String> {
    let Media::TiffSeq(t) = media else {
        // A ConcatSeq spans files — `fast_jump_to_file` is its equivalent; a
        // still / file run / video has nothing to walk.
        return Err("offset jump only applies to a single multi-page TIFF".into());
    };
    let mut scan = FastScan::open_header_from(&t.path, t.entry.origin)?;
    let anchor = scan.anchor(target, last)?;
    t.frames.note_len_to(target + 1);
    if let Some(frame) = scan.decode_ifd(&anchor.ifd) {
        t.frames.insert(target, Arc::new(frame));
    }
    Ok(anchor)
}

/// The IFD byte offset of page `page` of the TIFF at `path`, counting from
/// `origin` (page 0's IFD) when given — what an offset token (`FILE,PAGE@OFFSET`,
/// `FILE@OFFSET`) names. Found by walking the page chain: headers only, so it
/// works on compressed and mixed-shape files alike.
pub fn page_offset(path: &Path, origin: Option<u64>, page: usize) -> Result<u64, String> {
    let mut scan = FastScan::open_header_from(path, origin)?;
    Ok(scan.walk_to(page)?.offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{load, load_sequence, SeqReader};
    use crate::testutil::{
        fixture_dir, write_bilevel_tiff, write_multipage_bigtiff_u16, write_multipage_tiff_u16,
    };

    fn u16s(f: &FrameData) -> &[u16] {
        match &f.samples {
            Samples::U16(v) => v,
            _ => panic!("expected u16 samples"),
        }
    }

    /// Measure + apply a fast offset discovery in one call — the split that the
    /// app runs across threads (`scan_offset_counts` off-thread, `apply_offset_counts`
    /// on the UI thread), composed here so the tests read the end-to-end result.
    fn load_offsets(media: &mut Media) -> Result<(), String> {
        let paths = offset_paths(media).ok_or("not a fast-scannable sequence")?;
        let counts = scan_offset_counts(&paths)?;
        apply_offset_counts(media, &counts)
    }

    #[test]
    fn stride_layout_measures_reads_and_counts() {
        let dir = fixture_dir("fastscan");
        let path = dir.join("run.tif");
        write_multipage_tiff_u16(&path, &[[9, 7]; 5]);

        let mut scan = FastScan::open(&path).expect("uniform pages measure");
        assert_eq!(scan.page_count().unwrap(), 5);
        assert!(scan.validate(4));
        assert!(!scan.validate(5)); // past the end
        assert!(scan.read_page(7).is_none());

        // Bit-exact with the ordinary chain-walking decode.
        let mut reader = SeqReader::open(&path).unwrap();
        for k in [0usize, 3, 4] {
            let fast = scan.read_page(k).expect("page reads at prediction");
            let slow = reader.decode(k).unwrap().expect("page exists");
            assert_eq!(fast.size, slow.size);
            assert_eq!(u16s(&fast), u16s(&slow), "page {k} must match");
        }
    }

    #[test]
    fn bigtiff_measures_reads_and_jumps() {
        let dir = fixture_dir("fastscan_big");
        let path = dir.join("big.tif");
        write_multipage_bigtiff_u16(&path, &[[9, 7]; 6]);

        // The 64-bit-offset layout measures and counts just like a classic one.
        let mut scan = FastScan::open(&path).expect("BigTIFF measures");
        assert!(scan.big, "should be detected as BigTIFF");
        assert_eq!(scan.page_count().unwrap(), 6);

        // Raw decode is bit-exact with the tiff-crate chain walk.
        let mut reader = SeqReader::open(&path).unwrap();
        for k in [0usize, 2, 5] {
            let fast = scan.read_page(k).expect("page reads at prediction");
            let slow = reader.decode(k).unwrap().expect("page exists");
            assert_eq!(u16s(&fast), u16s(&slow), "BigTIFF page {k} must match");
        }

        // The whole feature works end to end on a BigTIFF.
        let mut media = load(&path).unwrap();
        load_offsets(&mut media).expect("regular BigTIFF");
        assert_eq!(media.frame_count(), 6);
        assert!(media.at_end());
    }

    #[test]
    fn measure_rejects_unpredictable_layouts() {
        let dir = fixture_dir("fastscan_rej");

        // Pages differing in size: no uniform stride.
        let mixed = dir.join("mixed.tif");
        write_multipage_tiff_u16(&mixed, &[[9, 7], [5, 4], [9, 7]]);
        assert!(FastScan::open(&mixed).is_err());

        // Single page: nothing to measure a stride from.
        let single = dir.join("single.tif");
        write_multipage_tiff_u16(&single, &[[9, 7]]);
        assert!(FastScan::open(&single).is_err());

        // 1-bit bilevel mask: unsupported bit depth (and single-page anyway).
        let mask = dir.join("mask.tif");
        write_bilevel_tiff(&mask, 8, 4, &[1u8; 32], false);
        assert!(FastScan::open(&mask).is_err());
    }

    /// A stride-predicted jump grows the known length through its target with
    /// no discovery walk — and holds up far into a long sequence, where a
    /// stride error would have compounded.
    #[test]
    fn fast_jump_grows_a_tiff_seq_without_discovery() {
        let dir = fixture_dir("fastjump");
        let path = dir.join("run.tif");
        write_multipage_tiff_u16(&path, &[[4, 3]; 300]);
        let mut slow = SeqReader::open(&path).unwrap();

        let mut media = load(&path).unwrap();
        assert_eq!(media.frame_count(), 1); // only page 0 known

        fast_jump(&mut media, 4).expect("jump inside the file");
        assert_eq!(media.frame_count(), 5); // known through the target
        assert!(!media.at_end()); // nothing said page 5 doesn't exist
        let jumped = media.resident(4).expect("target decoded by the jump");
        assert_eq!(u16s(&jumped), u16s(&slow.decode(4).unwrap().unwrap()));

        fast_jump(&mut media, 271).expect("far jump");
        assert_eq!(media.frame_count(), 272);
        let jumped = media.resident(271).unwrap();
        assert_eq!(u16s(&jumped), u16s(&slow.decode(271).unwrap().unwrap()));

        // Past the real end: the jump cancels and nothing changes.
        assert!(fast_jump(&mut media, 300).is_err());
        assert_eq!(media.frame_count(), 272);
    }

    /// The offset-anchored jump covers what stride prediction can't: a run of
    /// **mixed-shape** pages. It lands on the target alone (nothing before it is
    /// discovered or decoded), bit-exact with the chain-walking decode.
    #[test]
    fn offset_jump_lands_on_an_irregular_page() {
        let dir = fixture_dir("offset_jump");
        let path = dir.join("mixed.tif");
        write_multipage_tiff_u16(&path, &[[9, 7], [8, 6], [9, 7], [7, 5], [10, 4]]);
        assert!(
            FastScan::open(&path).is_err(),
            "mixed shapes must not be stride-predictable"
        );

        let mut media = load(&path).unwrap();
        assert_eq!(media.frame_count(), 1); // only page 0 known
        offset_jump(&mut media, 3, None).expect("the walk finds page 3");
        assert_eq!(media.frame_count(), 4); // known through the target
        assert!(
            media.resident(1).is_none(),
            "pages in between stay untouched"
        );

        let jumped = media.resident(3).expect("target decoded by the jump");
        let slow = SeqReader::open(&path).unwrap().decode(3).unwrap().unwrap();
        assert_eq!(jumped.size, slow.size);
        assert_eq!(u16s(&jumped), u16s(&slow));

        // Past the end: nothing changes and the caller falls back.
        assert!(offset_jump(&mut media, 99, None).is_err());
        assert_eq!(media.frame_count(), 4);
    }

    /// An anchor survives the case it exists for — the file overwritten **in
    /// place** with the same layout — and is refused when the file's shape
    /// changes, where the walk transparently rebuilds it. Either way the frame
    /// that lands is the right one, read fresh from disk.
    #[test]
    fn anchor_survives_in_place_rewrite_and_refuses_a_reshaped_file() {
        use std::io::{Seek, SeekFrom, Write};

        let dir = fixture_dir("offset_anchor");
        let path = dir.join("mixed.tif");
        let sizes = [[9, 7], [8, 6], [9, 7], [7, 5], [10, 4]];
        write_multipage_tiff_u16(&path, &sizes);

        let mut media = load(&path).unwrap();
        let anchor = offset_jump(&mut media, 3, None).expect("walk builds an anchor");

        // Overwrite page 3's pixels where they sit, exactly as an `mmap` writer
        // refreshing a file in place does: same length, same headers, new bytes.
        let (off, len) = (anchor.ifd.strip_offsets[0], anchor.ifd.strip_counts[0]);
        {
            let mut f = File::options().write(true).open(&path).unwrap();
            f.seek(SeekFrom::Start(off)).unwrap();
            f.write_all(&vec![0xABu8; len as usize]).unwrap();
        }
        let mut scan = FastScan::open_header(&path).unwrap();
        assert!(
            scan.still_anchored(&anchor),
            "an in-place rewrite must keep the anchor valid"
        );
        let mut reloaded = load(&path).unwrap();
        offset_jump(&mut reloaded, 3, Some(&anchor)).expect("anchored jump");
        let slow = SeqReader::open(&path).unwrap().decode(3).unwrap().unwrap();
        assert_eq!(
            u16s(&reloaded.resident(3).unwrap()),
            u16s(&slow),
            "the anchored jump must read the rewritten pixels"
        );

        // A file rewritten with a different page count is a different shape: the
        // anchor is refused, and the jump falls back to walking the fresh chain.
        write_multipage_tiff_u16(&path, &sizes[..4]);
        let mut scan = FastScan::open_header(&path).unwrap();
        assert!(
            !scan.still_anchored(&anchor),
            "a reshaped file must be refused"
        );
        let mut reshaped = load(&path).unwrap();
        offset_jump(&mut reshaped, 3, Some(&anchor)).expect("stale anchor still lands");
        let slow = SeqReader::open(&path).unwrap().decode(3).unwrap().unwrap();
        assert_eq!(u16s(&reshaped.resident(3).unwrap()), u16s(&slow));
    }

    /// One unscannable file in a concatenation (here a PNG after two regular
    /// TIFFs) costs lazy discovery only from that file on: the files before it
    /// are measured and applied, and the frontier carries on from it.
    #[test]
    fn an_unscannable_file_keeps_the_files_before_it() {
        let dir = fixture_dir("scan_prefix");
        let (a, b, png) = (dir.join("a.tif"), dir.join("b.tif"), dir.join("c.png"));
        write_multipage_tiff_u16(&a, &[[6, 5]; 3]);
        write_multipage_tiff_u16(&b, &[[6, 5]; 4]);
        std::fs::write(&png, b"not a tiff").unwrap();
        let files = vec![a, b, png];
        assert_eq!(scan_offset_counts(&files).unwrap(), vec![3, 4]);
        let mut media = crate::media::load_sequence(&files, "run".into()).unwrap();
        apply_offset_counts(&mut media, &[3, 4]).expect("apply the prefix");
        assert_eq!(media.frame_count(), 7);
        assert!(
            !media.at_end(),
            "the file after the prefix is still to discover"
        );
        // The frontier is now page 4 of `b`: its end rolls on to the PNG, whose
        // unreadable page 0 then ends the run (`pump_decoder` → frontier_ended).
        media.frontier_ended(7);
        media.frontier_ended(7);
        assert!(media.at_end());
        assert_eq!(media.frame_count(), 7);
    }

    /// The offset scan completes a sequence's length in one step, split the way
    /// the app runs it: `scan_offset_counts` measures off-thread, and
    /// `apply_offset_counts` applies on the UI thread.
    #[test]
    fn fast_load_offsets_completes_length_in_one_step() {
        let dir = fixture_dir("fastoffsets");

        // Lone TIFF: the measurement returns the file's count without touching
        // the media; applying it discovers the whole length and marks the end,
        // with no frame decoded (offsets only).
        let path = dir.join("run.tif");
        write_multipage_tiff_u16(&path, &[[6, 5]; 9]);
        let mut media = load(&path).unwrap();
        let paths = offset_paths(&media).expect("a TIFF seq exposes its file");
        let counts = scan_offset_counts(&paths).expect("regular layout measures");
        assert_eq!(counts, vec![9]);
        assert_eq!(media.frame_count(), 1);
        assert!(!media.at_end());
        apply_offset_counts(&mut media, &counts).expect("apply");
        assert_eq!(media.frame_count(), 9);
        assert!(media.at_end());
        assert_eq!(media.resident_count(), 0); // offsets only — no page decoded

        // An irregular (mixed-size) run isn't fast-scannable: the measurement
        // errs, so the auto-scan leaves the sequence to discover lazily.
        let mixed = dir.join("mixed.tif");
        write_multipage_tiff_u16(&mixed, &[[9, 7], [5, 4], [9, 7]]);
        let mixed_paths = offset_paths(&load(&mixed).unwrap()).unwrap();
        assert!(scan_offset_counts(&mixed_paths).is_err());

        // Concatenation: every file counted, one seamless map, end marked.
        let a = dir.join("c_000.tif");
        let b = dir.join("c_001.tif");
        write_multipage_tiff_u16(&a, &[[6, 5]; 2]);
        write_multipage_tiff_u16(&b, &[[6, 5]; 3]);
        let mut concat = load_sequence(&[a, b], "c".into()).unwrap();
        load_offsets(&mut concat).expect("regular concat");
        assert_eq!(concat.frame_count(), 5);
        assert!(concat.at_end());
        let (_, map) = concat.concat_layout().unwrap();
        assert_eq!(map, vec![(0, 0), (0, 1), (1, 0), (1, 1), (1, 2)]);
    }

    #[test]
    fn fast_jump_spans_concatenated_files() {
        let dir = fixture_dir("fastjump_concat");
        let a = dir.join("run_000.tif");
        let b = dir.join("run_001.tif");
        write_multipage_tiff_u16(&a, &[[9, 7]; 3]);
        write_multipage_tiff_u16(&b, &[[9, 7]; 4]);

        let mut media = load_sequence(&[a, b.clone()], "run".into()).unwrap();
        // Global frame 5 = file 1, page 2 — counted across the file boundary.
        fast_jump(&mut media, 5).expect("jump across files");
        assert_eq!(media.frame_count(), 6);
        let jumped = media.resident(5).expect("target decoded");
        let slow = SeqReader::open(&b).unwrap().decode(2).unwrap().unwrap();
        assert_eq!(u16s(&jumped), u16s(&slow));

        // The discovered map must agree with the measured counts.
        let (_, map) = media.concat_layout().unwrap();
        assert_eq!(map, vec![(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)]);

        // Past the total page count: cancelled, nothing changes.
        assert!(fast_jump(&mut media, 10).is_err());
        assert_eq!(media.frame_count(), 6);
    }

    /// The reload case: the folder behind a concatenation gained a file *before*
    /// the one being watched, so every global index after it shifted. Asking for
    /// the frame by (file, page) lands on the frame the user was watching; asking
    /// for the old global index would land on a different one.
    #[test]
    fn file_anchored_jump_follows_a_page_across_a_re_listed_folder() {
        let dir = fixture_dir("fastjump_file");
        let a = dir.join("run_000.tif");
        let b = dir.join("run_001.tif");
        let inserted = dir.join("run_000a.tif"); // sorts between a and b
        write_multipage_tiff_u16(&a, &[[9, 7]; 3]);
        write_multipage_tiff_u16(&b, &[[9, 7]; 4]);
        write_multipage_tiff_u16(&inserted, &[[9, 7]; 2]);

        // Before: global 5 is file b, page 2.
        let mut before = load_sequence(&[a.clone(), b.clone()], "run".into()).unwrap();
        fast_jump(&mut before, 5).expect("jump across files");
        let (file, page) = before
            .local_file(5)
            .expect("a concatenation names its file");
        assert_eq!((file, page), (b.as_path(), 2));
        let (file, page) = (file.to_path_buf(), page);

        // After the re-listing, the same page sits at global 7 (3 + 2 before it).
        let mut after =
            load_sequence(&[a.clone(), inserted.clone(), b.clone()], "run".into()).unwrap();
        assert_eq!(
            after.locate_file(&file, page),
            None,
            "a freshly opened concatenation knows only its first page"
        );
        let (landed, _) =
            fast_jump_to_file(&mut after, &file, page, None).expect("file-anchored jump");
        assert_eq!(landed, 7);
        assert_eq!(after.frame_count(), 8); // known through the target, no further
        assert_eq!(after.local_file(landed), Some((b.as_path(), 2)));
        assert!(
            after.resident(6).is_none(),
            "the pages in between must not be decoded"
        );

        // And it is that file's page that was decoded, read fresh from disk.
        let slow = SeqReader::open(&b).unwrap().decode(2).unwrap().unwrap();
        assert_eq!(u16s(&after.resident(landed).unwrap()), u16s(&slow));

        // Once the map is discovered that far, the same lookup needs no I/O.
        assert_eq!(after.locate_file(&file, page), Some(7));

        // A file dropped from the folder, or a page it no longer has: refused,
        // nothing mutated, and the caller falls back to the global index.
        let mut shrunk = load_sequence(&[a.clone(), inserted.clone()], "run".into()).unwrap();
        assert!(fast_jump_to_file(&mut shrunk, &file, page, None).is_err());
        assert_eq!(shrunk.frame_count(), 1);
        assert!(fast_jump_to_file(&mut after, &b, 99, None).is_err());
        assert_eq!(after.frame_count(), 8);
    }

    /// The reload of a **compressed** sequence — the case none of the raw paths
    /// can decode. Landing the frame and decoding it are separate: the walk pins
    /// the page from its headers, the known length grows through it so it is
    /// seekable at once, and the pixels are left to the ordinary codec-aware
    /// decoder instead of the whole thing falling back to rediscovery.
    #[test]
    fn a_compressed_sequence_still_lands_on_its_frame() {
        use crate::testutil::{gray16_page, write_multipage_tiff_u16_lzw};

        let dir = fixture_dir("offset_lzw");
        let path = dir.join("lzw.tif");
        write_multipage_tiff_u16_lzw(&path, &[[9, 7]; 6]);

        // Neither stride prediction nor the raw reader can touch this file.
        assert!(
            FastScan::open(&path).is_err(),
            "LZW must not be predictable"
        );

        let mut media = load(&path).unwrap();
        assert_eq!(media.frame_count(), 1);
        assert!(fast_jump(&mut media, 4).is_err(), "no layout to predict");

        // ...but the frame still lands: the length grows through it, and it is
        // the *position* that is established — the page stays non-resident.
        let anchor = offset_jump(&mut media, 4, None).expect("the walk pins a compressed page");
        assert_eq!(media.frame_count(), 5);
        assert!(
            media.resident(4).is_none(),
            "a compressed page must not be raw-read"
        );
        assert!(media.resident(1).is_none(), "nor anything in between");

        // The ordinary decoder is what reads it, and it is the right page.
        let decoded = SeqReader::open(&path).unwrap().decode(4).unwrap().unwrap();
        assert_eq!(u16s(&decoded), &gray16_page(9, 7, 4000)[..]);

        // The anchor round-trips: the same page of the same file re-validates
        // (two header reads, no walk), and it is refused for anything else.
        let mut again = load(&path).unwrap();
        offset_jump(&mut again, 4, Some(&anchor)).expect("anchored jump");
        assert_eq!(again.frame_count(), 5);
        assert!(!anchor.pins(&path, 3), "an anchor is per page");
        assert!(!anchor.pins(&dir.join("other.tif"), 4), "and per file");
    }

    /// The same, across a **compressed concatenation**: the files before the one
    /// being watched are counted by walking their headers (prediction is refused
    /// for every one of them), so the reload lands on the current file instead of
    /// starting the run over from its first page.
    #[test]
    fn a_compressed_concatenation_lands_on_the_watched_file() {
        use crate::testutil::{gray16_page, write_multipage_tiff_u16_lzw};

        let dir = fixture_dir("concat_lzw");
        let a = dir.join("run_000.tif");
        let b = dir.join("run_001.tif");
        let c = dir.join("run_002.tif");
        write_multipage_tiff_u16_lzw(&a, &[[9, 7]; 3]);
        write_multipage_tiff_u16_lzw(&b, &[[9, 7]; 2]);
        write_multipage_tiff_u16_lzw(&c, &[[9, 7]; 4]);

        let mut media = load_sequence(&[a.clone(), b.clone(), c.clone()], "run".into()).unwrap();
        assert!(
            fast_jump(&mut media, 6).is_err(),
            "an LZW run is not fast-scannable"
        );

        // Page 1 of the third file is global 6 (3 + 2 before it).
        let (landed, anchor) =
            fast_jump_to_file(&mut media, &c, 1, None).expect("walked file-anchored jump");
        assert_eq!(landed, 6);
        assert_eq!(media.frame_count(), 7);
        assert_eq!(media.local_file(6), Some((c.as_path(), 1)));
        let (_, map) = media.concat_layout().unwrap();
        assert_eq!(
            map,
            vec![(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (2, 0), (2, 1)]
        );
        assert_eq!(media.resident_count(), 1, "only page 0, loaded on open");

        // The frame the pane will show is that file's page, via the ordinary
        // decoder — the concatenation maps global 6 to (file 2, page 1).
        let decoded = SeqReader::open(&c).unwrap().decode(1).unwrap().unwrap();
        assert_eq!(u16s(&decoded), &gray16_page(9, 7, 1000)[..]);

        // The anchor it left pins that page of that file, and re-validates on the
        // next reload instead of walking again.
        let anchor = anchor.expect("a walked jump leaves an anchor");
        assert!(anchor.pins(&c, 1));
        let mut again = load_sequence(&[a, b, c.clone()], "run".into()).unwrap();
        let (landed, _) = fast_jump_to_file(&mut again, &c, 1, Some(&anchor)).expect("anchored");
        assert_eq!(landed, 6);

        // A page the file doesn't have is refused, and nothing is mutated.
        assert!(fast_jump_to_file(&mut again, &c, 99, None).is_err());
        assert_eq!(again.frame_count(), 7);
    }

    /// A numbered **still** run resolves a file to its frame with no I/O at all —
    /// one file per frame, and the whole list is known when it opens.
    #[test]
    fn a_still_run_locates_its_files_directly() {
        let dir = fixture_dir("locate_fileseq");
        let files = crate::testutil::write_png_run(&dir, 4, 5, 3);

        let media = load_sequence(&files, "run".into()).unwrap();
        assert_eq!(media.frame_count(), 4);
        for (k, f) in files.iter().enumerate() {
            assert_eq!(media.locate_file(f, 0), Some(k));
        }
        // Only page 0 exists per file, and an unrelated path is not in the run.
        assert_eq!(media.locate_file(&files[2], 1), None);
        assert_eq!(media.locate_file(&dir.join("nope.png"), 0), None);

        // Dropping the first file shifts the rest down by one — which is exactly
        // what makes the global index the wrong thing to restore a reload with.
        let shifted = load_sequence(&files[1..], "run".into()).unwrap();
        assert_eq!(shifted.locate_file(&files[2], 0), Some(1));
    }

    #[test]
    fn multistrip_pages_match_the_tiff_crate() {
        // 1024² u16 is past the encoder's ~1 MB strip target, so each page is
        // written as several strips — the layout `decode_strips` coalesces.
        // Ground truth is the `tiff` crate decoding the same page, which shares
        // no code with the raw reader.
        let dir = fixture_dir("fastscan_strips");
        let path = dir.join("strips.tif");
        write_multipage_tiff_u16(&path, &[[1024, 1024]; 3]);

        let mut scan = FastScan::open(&path).expect("uniform pages measure");
        assert!(
            scan.template.strip_offsets.len() > 1,
            "fixture must be multi-strip to exercise run coalescing"
        );

        let file = std::fs::File::open(&path).unwrap();
        let mut dec = tiff::decoder::Decoder::new(std::io::BufReader::new(file)).unwrap();
        for k in [0usize, 1, 2] {
            let fast = scan.read_page(k).expect("page reads at prediction");
            dec.seek_to_image(k).unwrap();
            let want = match dec.read_image().unwrap() {
                tiff::decoder::DecodingResult::U16(v) => v,
                other => panic!(
                    "unexpected sample type: {:?}",
                    std::mem::discriminant(&other)
                ),
            };
            assert_eq!(u16s(&fast), &want[..], "page {k} must match the tiff crate");
        }
    }

    #[test]
    fn strip_runs_read_the_same_bytes_however_they_split() {
        // `decode_strips` merges file-contiguous strips into one read. Whatever
        // way a page's strips happen to split into runs, the bytes it assembles
        // must equal a naive strip-by-strip read — that equivalence is the whole
        // correctness claim, so exercise every shape of split.
        let dir = fixture_dir("fastscan_runs");
        let path = dir.join("src.tif");
        write_multipage_tiff_u16(&path, &[[64, 64]; 2]); // just a byte source
        let mut scan = FastScan::open(&path).unwrap();

        let cases: [(&str, Vec<u64>, Vec<u64>); 5] = [
            ("one run", vec![64, 74, 84], vec![10, 10, 10]),
            ("all disjoint", vec![300, 100, 700], vec![10, 10, 10]),
            ("joined then split", vec![64, 74, 500], vec![10, 10, 10]),
            ("split then joined", vec![500, 64, 74], vec![10, 10, 10]),
            ("single strip", vec![128], vec![30]),
        ];
        for (name, offsets, counts) in cases {
            let p = PageIfd {
                width: 30,
                height: 1,
                bits: vec![8],
                strip_offsets: offsets.clone(),
                strip_counts: counts.clone(),
                ..PageIfd::default()
            };

            // Reference: one read per strip, concatenated in strip order.
            let mut want = Vec::new();
            let f = std::fs::File::open(&path).unwrap();
            for (o, n) in offsets.iter().zip(&counts) {
                let mut b = vec![0u8; *n as usize];
                read_at(&f, *o, &mut b).expect("reference read");
                want.extend_from_slice(&b);
            }

            let got = scan.decode_strips(&p, &offsets).expect("decodes");
            match &got.samples {
                Samples::U8(v) => assert_eq!(v, &want, "{name}"),
                _ => panic!("expected u8 samples for {name}"),
            }
        }
    }

    #[test]
    fn parallel_scanning_keeps_file_order_and_prefix_safety() {
        // Page counts are measured up to SCAN_FANOUT files at once, so the two
        // things that could break are order (which file each count belongs to)
        // and blast radius (a bad file failing a jump that never reaches it).
        let dir = fixture_dir("fastscan_parallel");

        // Distinct per-file page counts across more files than one batch holds,
        // so a scan that lost order would be caught rather than coincidentally
        // right. File k has k + 1 pages.
        let files: Vec<PathBuf> = (0..SCAN_FANOUT * 2 + 3)
            .map(|k| {
                let p = dir.join(format!("run_{k:03}.tif"));
                // >= 2 pages each: a single-page file has no stride to measure.
                write_multipage_tiff_u16(&p, &vec![[6, 5]; k + 2]);
                p
            })
            .collect();
        let want: Vec<usize> = (0..files.len()).map(|k| k + 2).collect();
        assert_eq!(scan_offset_counts(&files).unwrap(), want);

        // Whole-run discovery agrees with the per-file counts.
        let mut media = load_sequence(&files, "run".into()).unwrap();
        load_offsets(&mut media).expect("regular concat");
        assert_eq!(media.frame_count(), want.iter().sum::<usize>());

        // A file the jump never reaches must not cancel it, even though it sits
        // in the same batch: batching measures ahead, but only counts up to the
        // target are ever inspected.
        let mut mixed = files[..3].to_vec();
        let bad = dir.join("run_bad.tif");
        std::fs::write(&bad, b"not a tiff at all").unwrap();
        mixed.insert(2, bad); // after the target's file, inside the first batch

        // Target = frame 2, which is file 1's first page (file 0 has 2 pages).
        let mut media = load_sequence(&mixed, "mixed".into()).unwrap();
        fast_jump(&mut media, 2).expect("a later unscannable file must not cancel");
        let jumped = media.resident(2).expect("target decoded");
        let slow = SeqReader::open(&mixed[1])
            .unwrap()
            .decode(0)
            .unwrap()
            .unwrap();
        assert_eq!(u16s(&jumped), u16s(&slow));

        // But a jump that *does* need the bad file still fails, unchanged.
        let mut media = load_sequence(&mixed, "mixed".into()).unwrap();
        assert!(fast_jump(&mut media, 40).is_err());
    }

    /// A sequence entered at `FILE@OFFSET` keeps its numbering in every fast
    /// path: stride prediction and counting measure from the origin, a typed
    /// index jumps relative to it, the reload anchor walks from it, and the
    /// background scan (which counts files from their own start) stays off.
    #[test]
    fn fast_paths_count_from_an_origin() {
        use crate::media::{load_entry, TiffEntry};
        use crate::testutil::write_multipage_tiff_u16_lzw;
        let dir = fixture_dir("fastscan_origin");
        let raw = dir.join("raw.tif");
        write_multipage_tiff_u16(&raw, &[[9, 7]; 20]);
        let origin = FastScan::open_header(&raw)
            .unwrap()
            .walk_to(5)
            .unwrap()
            .offset;
        let entry = TiffEntry {
            origin: Some(origin),
            known: None,
        };
        let mut plain = SeqReader::open(&raw).unwrap();

        let mut scan = FastScan::open_from(&raw, Some(origin)).unwrap();
        assert_eq!(scan.page_count().unwrap(), 15, "pages from the origin on");

        let mut m = load_entry(&raw, entry).unwrap();
        assert!(availability(&m).is_ok());
        assert!(offset_paths(&m).is_none(), "no file-wide background scan");
        fast_jump(&mut m, 3).unwrap();
        assert_eq!(m.frame_count(), 4);
        let want = plain.decode(8).unwrap().unwrap();
        assert_eq!(u16s(&m.resident(3).unwrap()), u16s(&want));
        assert!(fast_jump(&mut m, 15).is_err(), "past the file's end");

        let lzw = dir.join("lzw.tif");
        write_multipage_tiff_u16_lzw(&lzw, &[[9, 7]; 20]);
        let origin = FastScan::open_header(&lzw)
            .unwrap()
            .walk_to(5)
            .unwrap()
            .offset;
        let entry = TiffEntry {
            origin: Some(origin),
            known: None,
        };
        let mut m = load_entry(&lzw, entry).unwrap();
        let anchor = offset_jump(&mut m, 4, None).unwrap();
        assert_eq!(m.frame_count(), 5);
        let page9 = FastScan::open_header(&lzw)
            .unwrap()
            .walk_to(9)
            .unwrap()
            .offset;
        assert_eq!(
            anchor.offset, page9,
            "frame 4 from the origin is file page 9"
        );
    }
}
