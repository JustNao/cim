# cim — Core data model & lazy length discovery (§3–§4)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

---

## 3. Core data model (`media/`)

### `Samples` / `FrameData`
- `Samples` = `U8 | U16 | F32` — **native** interleaved samples, kept at native bit
  depth so the UI reports true values/histograms; 8-bit RGBA is derived on demand.
- `FrameData { size, channels:1|3|4, samples, bounds_full, bounds_clip }`.
  `new()`; `byte_len()` (cache budget); `render_lut` (§7; `render_rgba`/`render_into` are test-only references);
  `display_bounds(clip)` memoized in the two `OnceLock` cells; `pixel_string`,
  `level_histogram` (→ `histo::LevelHist`, §9), `zone_stats` / `zone_hist` (§9 Statistics region).
- **Parallel analytic scans.** The whole-image passes — `value_extent`,
  `level_histogram`, both `percentile_rect_*` (via the shared `scan_rows`), and the
  Compute ops `reduce_frames` / `combine_frames` — split across cores past
  `media::PAR_MIN_SCAN_PX` (256k px; ~3–3.8× on 4 cores). Each is a map-reduce, so unlike
  the render (`render::PAR_MIN_PX`, disjoint output slices, no merge) it pays a per-job
  accumulator merge — hence the lower threshold, and `scan_band` pinning a *binning* scan
  to one job per thread (a 16-bit histogram is 65536 bins to merge, so rayon's default
  splitting would cost more than the scan).
  **Results are identical to the serial ones, not merely close:** histogram counts merge
  by exact integer addition (`merge_hist`), extents by associative min/max (NaN fails both
  comparisons, so it is skipped either way), and `reduce_frames` splits by **sample index**
  rather than by frame — each output sample still sums its stack in the original order, so
  the non-associative `f64` accumulation reproduces bit for bit. The `*_is_independent_of_
  the_split` tests assert equality across 1/2/3/4/8-thread pools.
- **Boolean masks:** a frame from a **1-bit bilevel TIFF** is flagged `mask`
  (`new_mask`/`is_mask`). `render_into` paints false→black/true→white (bypassing
  tone), and `render_mask_rgba(rgb, alpha)` builds a tinted overlay buffer; any
  non-mask single-channel frame instead tints by intensity (`render_intensity_rgba`),
  and a **colour (RGB)** frame paints its own colours with pure `(0, 0, 0)` keyed out
  (`render_color_rgba(alpha)`), when used as an overlay (§9). Only TIFFs are masks;
  any single-channel **or** colour media can be an overlay source.
  Mask truth is the **stored sample bit** (what the author set — e.g. `numpy`
  `True`), *not* the pixel's black/white look: `mask_bits` reads
  `PhotometricInterpretation` and un-inverts WhiteIsZero pages (the TIFF default,
  and what `tifffile` writes for a bool array — the `tiff` decoder normalises
  those to intensity, flipping the bit), so a mask isn't shown inverted.

### `Media` = `Still | TiffSeq | FileSeq | ConcatSeq | Video | Plugin | Computed`
Unified interface: `name`, `size`, `frame_count`, `hi_depth`; `resident(idx)` /
`insert(idx, frame)`; `decode_job(idx) -> Option<DecodeReq>` (how the pool decodes:
`Tiff { file, page, path }` seeks in a persistent reader keyed by `(pane id,
file)`, `File(path)` decodes a standalone still); lazy length `at_end()` /
`frontier_ended()`; cache budget `resident_bytes()` / `touch` / `evict` /
`resident_frames()`. `Media::still(name, frame)` wraps an in-memory frame (a Mean/Median/Std
Compute result); `Media::computed(name, size, len)` is an empty **generated sequence**
(an Add/Sub Compute result, §9).

- `Plugin` (`PluginSeq`, `media/plugin.rs`) — a file a plugin reads (§20.3), its length
  known at opening.
- `Computed` (`ComputedSeq`) — frames that exist only in memory: never decoded
  (`decode_job` → `None`, always `at_end`), `insert`ed by the app as it computes them.
  They live in an ordinary `SeqCache`, so they **count against the cache budget and
  evict by the same LRU** as decoded frames (§6). A parallel `done` flag per frame
  records "computed since the sequence was built", which the background fill honours
  so an evicted frame isn't recomputed only to be evicted again; a Scale change
  (`set_scale_to`) clears it along with the frames. `grow_computed` extends the length
  as the inputs discover theirs.

- `Still` — one always-resident frame.
- The three sequence kinds share a private **`SeqCache`** (`cache:
  Vec<Option<Arc<FrameData>>>`, `last_used`, `resident_bytes`): `cache.len()` = the
  **known length** (independent of residency; eviction sets slots to `None` without
  changing it); `insert(idx==len)` grows length by one (a frontier probe).
- `TiffSeq` — one multi-page TIFF; length discovered lazily (§4).
- `FileSeq` — a numbered **still** run (one file per frame) from a compact CLI
  token; length known up front → always `at_end`. Frames decode via
  `media::decode_file`.
- `ConcatSeq` — a numbered run of **multi-page TIFFs** as **one timeline** (rolls
  into the next file when a file's pages run out). `map[global] = (file, page)`;
  the frontier probe walks `(disc_file, disc_page)`; `frontier_ended` rolls to the
  next file or, past the last, sets `at_end`. `concat_layout()` exposes it to export.
- `Video` (`VideoSeq`, `media/video.rs`) — one **mp4/avi** file, decoded through
  the **ffmpeg CLI** (like export encodes; no decode crate). `open_video` reads
  length/size/fps with **ffprobe** up front (`probe_video` — `nb_frames`, else a
  `-count_packets` pass, else duration×fps) and eagerly decodes frame 0, so like
  a `FileSeq` it is always `at_end` and only ever decoded, never probed (no
  offset scan, no fastscan). Frames come from a persistent **`VideoReader`**: a
  long-lived `ffmpeg … -f rawvideo pipe:1` child; sequential decodes read the
  next frame off the pipe, and only a real jump respawns the child with an
  accurate input-side `-ss` (`seek_seconds` — midpoint of the preceding frame
  interval). A respawn is a process start plus a decode from the previous keyframe
  (up to a GOP of frames — ~0.6–2.6 s each on a 4K clip), so small reorderings are
  absorbed: a frame up to `READ_FORWARD` (16) ahead is reached by reading on, and the
  last `RECENT` (8) frames read are kept (`Arc`-shared with the cache) to answer a
  request that arrives just behind the stream. `decode` returns `Arc<FrameData>`;
  `spawns` counts respawns for the tests. Always **8-bit** (`rgb24`, or `gray` for grayscale sources — mono
  keeps the Colormap tone usable; `hi_depth` false, never a mask); frame↔time
  assumes **CFR** (avg rate), so a VFR file may land ±1 frame on seeks. Missing
  ffmpeg/ffprobe → a clear open error / per-pane frame error, never a crash.
  `DecodeReq::Video { path, frame }` decodes via the pool's per-pane reader.

**JPEG 2000 (`.jp2`, `.j2k`/`.j2c`/`.jpc`, `media/jp2.rs`)** is a **still**, not a
source kind of its own: `load`/`decode_file` dispatch on the extension
(`media::Format`) and everything downstream (a `Still` pane, a `FileSeq` numbered
run, a folder concatenation, export's `Files` source) is unchanged. Only the
*decoder* differs — the `image` crate has no JPEG 2000 — and unlike video it is
**in-process** (`hayro-jpeg2000`), deliberately: the machines cim runs on don't all
have ffmpeg, so the format would otherwise open on some of them and not others.
The crate is pure Rust with **no transitive dependencies**, so it costs the build
nothing but a Cargo entry; the openjpeg-backed crates would have needed a C
toolchain, and the pure-Rust *port* of OpenJPEG (`openjp2`) decodes correctly and
then aborts the process in its own cleanup path.

**A large image is decoded at a reduced resolution level.** JPEG 2000 is a wavelet
codec, so the codestream *is* a pyramid: asking for half or quarter resolution decodes
fewer subbands rather than decoding everything and throwing it away. Measured on an
8192² file at ~1.1 bit/px: **2.2 s / 972 MB** whole, **294 ms / 72 MB** at 1/4, **21 ms /
12 MB** at 1/32 — and that floor is flat (a 50% larger, higher-entropy codestream decoded
*faster* at 1/32), so the deep levels are setup-bound, not stream-bound. A 25000²
satellite tile is ~9× the 8192² one: some 25 s and ~9 GB whole, against about a second
and tens of MB reduced.

So a file whose full size exceeds `jp2::budget_px()` (`Config::jp2_max_mp`, default
**32 MP**, `0` = always whole) is decoded at the **finest level that fits**, and **the
pane is then that smaller image** — `media.size()`, the cursor readout, the histogram and
the export all describe what was loaded, and the name carries the reduction
(`tile.jp2 (1/8)`) so it is never a silent substitution. That honesty is the point: the
samples are the wavelet's lowpass — *averages*, not a decimation of true samples — so
this is the one place in cim where a displayed pixel isn't a source sample, and it says
so. It is opt-out (`whole`), and it applies to **every** decode path — the pane, a
numbered run's frames, the export reader — because the budget is one process-global
`AtomicUsize` rather than a value threaded through three call sites, which is precisely
the drift §10's parity rule exists to prevent.

**The codestream is kept, not the gigabytes** (`Jp2Cache`): the compressed bytes sit
beside the decoded frame, so changing the detail budget re-levels every open pane
(`Media::jp2_relevel` ← `CimApp::relevel_jp2_panes`, live-applied in `update` like
`cpu_budget`) with **no file read** — a decode, not I/O. They are counted in
`resident_bytes` (§6): stills never evict, so this only ever *reports*, but a budget
that ignored 91 MB per pane would make the frame-cache slider's frame count a lie. Note
the balance inverts for a heavily compressed tile: ~20 MB of frame against ~91 MB of
codestream — still an order of magnitude under the 1.25 GB the whole image costs.
Re-levelling changes the image's pixel size, so it drops the pane's texture and re-fits,
exactly as a reload does.

The decoder hands back one `f32` plane per component plus that component's
precision, which is what keeps the native-depth invariant: a 12-bit image stays
12-bit values in a `u16` and the readout shows the file's own numbers (no
rescaling). Lossless files decode **bit-exactly** — pinned by the tests against
fixtures written by an independent implementation (§16). A lossy (9/7)
reconstruction is real-valued and can land just outside the nominal range, so
samples are rounded and clamped to each component's own depth. `shape_for` maps
the colour space to a `FrameData`: grey + alpha drops the alpha exactly as the
`image` path drops `La8`'s, RGB keeps it; **CMYK and any other shape cim can't
draw are refused** rather than guessed at, since passing four CMYK planes off as
RGBA would show a wrong image. The decoder resolves sub-sampling itself, but the
component lengths are still checked against `width × height` — a frame whose
sample count disagrees with its size would put every later index (readout, stats,
export) out by a row.

### `SeqReader` — persistent per-sequence decoder
`open(path)` holds one `tiff::Decoder`; `decode(idx)` returns `Ok(None)` past the
last page. The tiff crate caches IFD offsets only *within a Decoder*, so a fresh
decoder per call makes `seek_to_image(k)` O(k) and a sweep O(N²); keeping one
reader warm avoids that. `load(path)` dispatches by extension (TIFF page-0 vs the
`image` crate).

`open_shared(path, pages)` additionally shares a **`PageTable`** (page → IFD byte
offset) with the file's other readers: every successful seek records its page's
offset, and a page found there but outside this decoder's own cache (behind it, or
more than `WALK_RATHER_THAN_REBASE` = 16 pages past it) is reached by **re-basing** —
a fresh `Decoder` over a clone of the same handle whose header first-IFD pointer is
patched in flight (`TimedFile::patch`, classic and BigTIFF, either byte order), so
that page is its image 0 (`base`). The crate has no public way to seed its offset
cache; this is the workaround. It is what lets the probe thread (§5) own a separate
handle without the decode reader having to re-walk the chain it discovered.

---

## 4. Lazy sequence-length discovery

Opening a TIFF **never walks all IFDs** (long sequences would stall; pages may
differ in resolution). A fresh `TiffSeq` starts at length 1, `at_end = false`;
decoding past the end returns `Decoded::End` → `frontier_ended()`, and `insert(idx ==
len)` grows length by one.

- `ensure_lookahead` keeps **one page beyond the shown frame** discovered while
  browsing; playback **holds at the frontier** rather than wrapping until `at_end`.
- **The frontier is walked ahead by headers on the probe thread** (`CimApp::walk_ahead` →
  `BackgroundDecoder::walk`), not probed a page per UI update. Discovery must stay serial
  — `note_len` grows only at `idx == len`, so page N+1 isn't confirmed until N is — but it
  need not cost a **UI round trip** per page, which one-probe-per-update did (request →
  worker → `request_repaint` → drain → `note_len` → next update), and which a run of
  `FRONTIER_PROBES` per update only divided. That loop latency, *not* decode speed, capped
  playback and "Load all" of an undiscovered sequence. One `Walk` message now tells the probe
  thread to probe page after page up to a target (`decoder::run_walk`, at most `WALK_CHUNK`
  = 256 a message, run in `WALK_SLICE` = 30 ms slices with the waiting probes served between,
  waking the UI once a slice), following the frontier's own rule — the next page of the file, else
  page 0 of a concatenation's next file, on a miss or an unreadable page — and answering each
  page as a probe would (`Exists` / `End` / `Err`), in order, so the UI applies them as they
  land. It starts from `Media::walk_start` (the frontier's `(file, page, frame)`) and
  resumes where the pane's last walk stopped (same `render_gen`); the decoder asks again
  only for a further target (`walks`, cleared by `cancel_pending` and `forget`). Used while
  **playing** (about a second of playback ahead — `walk_lookahead`, at least the prefetch's
  reach — re-asked once down to half), for a pane **catching up**, by **Load offsets**,
  **Load all**'s frontier and an Add/Sub input's discovery. Browsing still decodes the next
  page, but not while a walk is answering (`walking`). Answers carry the `(file, page)`
  they are about (`Done::at`) and a concatenation takes one only at its frontier
  (`note_frontier_at` / `frontier_ended_at`), so a walk's miss and a decode's miss for the
  same page can't each roll it past a file (`a_walk_discovers_a_concatenation_in_order`).
  Over-answering is otherwise safe by construction: `note_frontier` ignores `idx != len`,
  and `frontier_ended` follows the same rule (without it a miss past the real end could
  land while earlier pages were still in flight and fix the length short of pages that
  exist). The frontier is extended by **probing, never decoding** — a decode landing past
  the frontier is dropped by `insert`, throwing away a whole frame read.
- Headers show `N+` while more frames may exist.
- **Seeking past the frontier** (`--frame N` at launch — so exported view commands
  restore instantly — or **typing an index** in the frame bar's readout — a `TextEdit`
  committing on Enter or a click away via `seek_to`, Escape abandoning it — `util::commit_field`, the rule every typed field follows: zoom, rotation, UI scale too): `pending_seek` holds the target; `drive_seek`
  rides the frontier one page/update until the length passes `N` (or the real end),
  then snaps. **The intervening pages are discovered by a metadata-only probe, not
  decoded:** `drive_seek` calls `probe` (not `request`), which issues a `DecodeReq::Tiff
  { probe: true }`; the worker runs `SeqReader::probe` = `seek_to_image` (walk the IFD
  chain, cheap once offsets are cached) + report existence, **without `read_image`** —
  so a far seek walks headers instead of decompressing every frame it passes. A probe
  hit (`Decoded::Exists`) grows the known length by one **empty** (non-resident) slot
  via `note_frontier`/`SeqCache::note_len`; a miss (`Decoded::End`) ends the frontier.
  Only the landed target frame is actually decoded (by `refresh_textures` once the seek
  clears). `ensure_lookahead` is **suppressed while `pending_seek` is set** so it can't
  fire a full decode of the same frontier page and defeat the probe. `refresh_textures`
  also **freezes every pane** (keeps the last committed texture) so the intervening
  frames are never rendered. A within-length target is instant (`seek_to` jumps
  directly). Any manual navigation clears it.
- **A synced pane behind an already-advanced timeline** (loading a second sequence after
  moving ahead in the first — `shared_frame` is past what the new pane has discovered)
  uses the **same probe fast-path** without `pending_seek`, per-pane: `catching_up(i)` is
  true (still-discovering, target ≥ its frontier), so `ensure_lookahead` **probes**
  that pane forward (metadata only, no full decode of the pages in between) and
  `refresh_textures` **skips staging it** — it holds its last committed frame (blank if
  new) instead of flipping through 0…N — until its own length passes the target, then it
  stages just that frame. The `update` clamp pins `shared_frame` to the **loop-driving**
  pane's (`loop_control`) length, so that pane is never "catching up" (that's `pending_seek`'s job); this
  covers the *other*, shorter/newer synced panes. It applies **while playing** too — for
  the pane a `playback_limit` hold (§8) is waiting on, so the pages it must cross are
  crossed by header rather than decoded one per frame. Both this and `pending_seek` **repaint
  immediately** while riding the frontier, so discovery runs as fast as probes land rather
  than one per 30 fps decode-poll tick.
- **Per-frame resolution:** `disp_size(i)` uses the resident frame's own size
  (page-0 fallback) so drawing/readout don't stretch or go out of bounds.
- **`ConcatSeq`** reuses all of this: a frontier miss rolls to the next file's
  page 0, so the run discovers as one seamless length (∑ page counts) with no
  concat-specific code in `drive_seek`/lookahead/playback.
- **An unreadable page at the frontier ends discovery there** (`pump_decoder`'s `Err`
  arm calls `frontier_ended`, which ignores anything off the frontier): a TIFF ends, a
  concatenation rolls on to its next file — a non-TIFF or broken file contributes no
  frames. Before, the frontier never moved, so every discovery loop re-probed the same
  file forever: *Load offsets*, lookahead, and a windowless export waiting on the length
  never finished.
- **Fast scan (`media/fastscan.rs`)** — an O(1) shortcut past all of the above for
  **regularly laid out** TIFFs (uniform, uncompressed pages at a fixed byte
  stride — the `tifffile`/ImageJ capture case), classic **or BigTIFF** (64-bit
  offsets / wider IFDs, branched on `FastScan::big` — the ≥4 GiB case where the
  shortcut matters most). `FastScan::open` measures the
  stride from the first two IFDs (with a long list of rejections: compression,
  tiling, planar, differing pages, irregular placement…); page N is then
  *predicted* at `ifd0 + N×stride` and **validated before trust** (template
  match tag-for-tag, strip data on the same stride, predecessor's next-IFD
  pointer landing on it), so a wrong frame can never be shown — a failed
  validation just falls back to the ordinary chain walk.

  Reads go through `read_at`, a **positional** read (`read_exact_at`/`seek_read`):
  one syscall, no file cursor, and `&File` rather than `&mut File`. A page's pixels
  are fetched in **runs** — `decode_strips` merges strips already contiguous in the
  file into a single read, so a 4096²×u16 page costs ~1 read instead of ~68 (§15).
  `raw` fills in strip order, so a contiguous source run lands in a contiguous
  destination slice: same bytes, no extra copy. **Contiguous runs only** — bridging a
  gap would fetch bytes we discard, which on a shared mount spends someone else's
  bandwidth to save our round trip.

  Used three ways:
  - every `SeqReader` consults a measured layout so far probes/decodes skip the
    chain walk (falling back when a prediction fails);
  - **Load offsets fast** (frame-bar button, right of *Load offsets*, shown only
    when the layout is measurable) finds each file's exact page count by
    binary-searching the largest validating page (~log₂(pages) header reads/file
    — `FastScan::page_count`), then marks the whole timeline known and ended
    (`SeqCache::note_len_to` + `ConcatSeq::set_full_layout`) so any index is
    instantly seekable — `media::fast_load_offsets`, run synchronously; a pane
    it can't handle falls back to the ordinary `Eager::Offsets` discovery;
  - **automatically on open (and reload)**, off the UI thread. `add_pane` /
    `reload` call `request_offset_scan`, which — for a still-discovering TIFF
    sequence (`media::offset_paths` is `Some`) — hands the file paths to a
    dedicated single worker thread (`crate::offsets::OffsetScanner`, mirroring the
    decode/render pools: `ctx.request_repaint` on completion, drained by
    `pump_offset_scans`). The counts are those of the **leading files that measured**
    (`scan_offset_counts` stops at the first that doesn't, and `apply_offset_counts`
    extends a concatenation through them via `extend_known`), so one unscannable file
    costs lazy discovery from that file on only — it used to discard all 3000 counts
    before it, leaving the whole run to a probe per update. The scan is split from the mutation on purpose:
    `media::scan_offset_counts(paths)` (the I/O-bound binary search) runs on the
    worker and returns only a `Vec<usize>` of per-file page counts — never the
    pane's `Media`, which stays UI-thread-owned — and `media::apply_offset_counts`
    applies them on drain. The files themselves are measured **up to `SCAN_FANOUT`
    (8) at a time** (`scan_counts_batch`, scoped threads): unlike the frame path
    this is *header* I/O, latency-bound rather than bandwidth-bound, so overlapping
    it costs a shared server cheap metadata ops rather than a share of the link
    (§15). Each worker writes only its own slice of the output, so **file order is
    structural** rather than something the join restores; results stay **per file**
    (`Vec<Result<usize, _>>`, not one `Result`) because `fast_jump` stops at the
    file holding its target and must not be cancelled by an unscannable file
    further along that it never reaches — it measures in bounded batches, so only
    the tail of the last batch can be surplus. A **dedicated thread, not the decode pool**: `FastScan`
    uses its own file handle (nothing to gain from the pool's persistent
    `SeqReader` cache) and a whole-sequence count vector doesn't fit the pool's
    per-frame `Decoded` result, and this way an open's scan never occupies a
    worker that should be decoding the first visible frame. The scanner is a
    `worker::KeyedWorker`, which answers only a pane's **latest** request: pane ids
    are stable across reload, so a scan returning after a reload is recognised as
    stale and dropped. A layout that isn't fast-scannable just
    `Err`s on the worker and is left to lazy discovery — **no** classic
    `Eager::Offsets` probe storm is auto-started;
  - the **frame readout** (typed index) tries `media::fast_jump` first — validate
    + raw-decode that one frame at its predicted position and grow the known
    length through it in one step, no intervening discovery — then falls back to
    riding the frontier (`seek_to`/`pending_seek`) when the prediction can't be
    made. A `ConcatSeq` works throughout: files before the target are page-counted
    by binary search and the global map extended (`ConcatSeq::extend_known` /
    `set_full_layout`), always **verified against whatever prefix ordinary
    discovery already built** (a disagreement refuses the fast path, nothing
    mutated). The *Load offsets* hover carries the rejection reason when the fast
    path isn't available; availability is cached per pane (`Pane.fast_jump`, reset
    on reload).

**File-anchored jump (`media::fast_jump_to_file`)** — `fast_jump` addressed by *file and
page* instead of by global index, returning the index it landed on. Same validation; the
difference is only what identifies the frame, which matters when the timeline itself moved
under it (a re-listed folder, a file that changed length — §9's reload). Its no-I/O
counterpart is `Media::locate_file`, the inverse of `local_file`, which answers from the
file list and the discovered part of the map alone.

**Landing a frame ≠ decoding it.** Everything above is stride prediction, which requires
*uncompressed* pages — so on its own it left the common LZW/Deflate sequence with no fast
path at all. But what a jump has to establish is the frame's **position**: once the known
length (and, for a concatenation, the map) reaches it, the frame is seekable, and its
pixels are fetched by the ordinary codec-aware decoder exactly as they are for any evicted
frame. So the layout-free paths read *headers* and treat the raw decode as a bonus:

- `FastScan::walk_to` pins a page from the IFD chain alone — it does **not** require
  `raw_decodable`, since following next-IFD pointers works whatever the strips hold.
- `FastScan::count_pages_by_walk` is `page_count`'s layout-free counterpart: count the
  chain instead of binary-searching a stride. `scan_counts_batch` picks between them with
  `Measure` — `Predict` for the **background scan on open** (an unscannable sequence is
  left to lazy discovery rather than spending a walk the user may never need), `Walk` for
  **reload** (it is landing on a frame already being watched, so walking the files before
  it beats rediscovering them a probe per update).
- `FastScan::decode_ifd` returns `None` — rather than the caller failing — when the raw
  reader can't reproduce the page bit-exactly. `offset_jump` / `fast_jump_to_file` then
  grow the length through the target and leave the slot non-resident.

The invariant is unchanged: a page is only landed on once its position has been
*validated* (chain walk, or an anchor that still matches in full), so the index can't
drift onto a wrong frame — being unable to decode a page is simply not a reason to
rediscover the pages before it.

**Offset-anchored jump (`media::offset_jump` / `PageAnchor`)** — the layout-free
sibling of all of the above, used by **reload** (§9). It pins *one* page's byte offset
(plus its header, its predecessor, and the file's length/first-IFD offset) instead of
deriving every page's position from a stride, so it also works on the files fast scan
rejects. A remembered anchor that still validates makes a reload two header reads; when
it doesn't, the chain is walked once (headers only, `MAX_ANCHOR_WALK`) to rebuild it.
Same invariant as everything else here: nothing is trusted unvalidated, and a failed
check falls back rather than showing a wrong frame.

**Entering a file at a known IFD offset (`TiffEntry`, offset tokens §11).** An external
index (a database of `(path, page, IFD offset)` rows) can open a TIFF straight at a
page. `TiffEntry { origin, known }` rides on `TiffSeq.entry`, every
`DecodeReq::Tiff`, `ExportSource::Seq` and `Source::File`, and every `SeqReader` is
opened with it (`open_entry`):
- **`known = (page, offset)`** (`FILE,PAGE@OFFSET`) — seeded into the reader's
  `PageTable` on each open, so the page is reached by **re-basing** (§3), not walking.
  Numbering is the file's own; `load_entry` decodes that page, grows the known length
  through it, and `add_pane` lands the pane (and an unmoved shared timeline) on it.
  Discovery past it is ordinary; pages before it walk from page 0 when visited.
- **`origin = offset`** (`FILE@OFFSET`) — the page at `offset` *is* page 0: the
  reader's page-0 decoder is opened with the header's first-IFD pointer patched to it
  (`SeqReader.start`, also used when it restarts behind a re-base), and `FastScan`
  measures everything from it (`open_from` / `open_header_from` set `ifd0 = origin`),
  so stride prediction, `page_count`, `walk_to`, anchors, `fast_jump` and
  `offset_jump` all count from the origin. Pages before it in the file are out of the
  sequence; looping wraps back to it. The pane is named `file @offset`. The
  **background offset scan is off** for it (`offset_paths` → `None`: that scan counts
  files from their own start), so its length is discovered lazily; a DAI csv still
  binds rows from the file's page 0, so rows don't follow an origin.
- **Validation.** The offset comes from outside cim, so `load_entry` checks it
  (`check_ifd` → `FastScan::plausible_ifd`: in bounds, sane entry count, next pointer
  in the file, width and height present — looser than `read_ifd`, so tiled and
  compressed pages pass) and then decodes the page through the patched decoder; either
  failing is an open **error**, never a guess. Reload re-runs `load_entry`, so a
  rewritten file is re-checked. A `known` page index can't be cross-checked against
  the chain without walking it, so it is taken as given.
